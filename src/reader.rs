use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};
use zeroize::Zeroizing;

use crate::tess::{Engine, default_data_dir, has_language};
use crate::{Frame, Line, Rect};

const OVERLAP: i32 = 40;
const TOLERANCE: i32 = 4;
const TALL: i32 = 36;
const FLAT: u8 = 16;

#[derive(Clone, Debug)]
pub struct ReaderConfig {
    pub workers: usize,
    pub strips: usize,
    pub scale: f32,
    pub data_dir: Option<PathBuf>,
    pub langs: Vec<String>,
}

impl Default for ReaderConfig {
    fn default() -> Self {
        Self {
            workers: 12,
            strips: 12,
            scale: 2.0,
            data_dir: None,
            langs: vec!["eng".into(), "ara".into()],
        }
    }
}

#[derive(Debug)]
pub enum ReadEvent {
    MissingLanguage(String),
    Lines(Vec<Line>),
    Progress { done: usize, total: usize },
    Done,
}

#[derive(Clone, Copy, Debug)]
struct Job {
    area: Rect,
    core: (i32, i32),
    scale: f32,
    tall_only: bool,
}

fn plan(width: i32, height: i32, pointer_y: i32, cfg: &ReaderConfig) -> Vec<Job> {
    let strips = (cfg.strips.max(1) as i32).min(height.max(1));
    let mut jobs: Vec<Job> = (0..strips)
        .map(|i| {
            let top = height * i / strips;
            let bottom = height * (i + 1) / strips;
            let from = (top - OVERLAP).max(0);
            let to = (bottom + OVERLAP).min(height);
            Job {
                area: Rect::new(0, from, width, to - from),
                core: (top, bottom),
                scale: cfg.scale,
                tall_only: false,
            }
        })
        .collect();
    jobs.sort_by_key(|j| ((j.core.0 + j.core.1) / 2 - pointer_y).abs());
    jobs.push(Job {
        area: Rect::new(0, 0, width, height),
        core: (0, height),
        scale: 0.5,
        tall_only: true,
    });
    jobs
}

fn is_flat(frame: &Frame, area: Rect) -> bool {
    let stride = frame.width as usize * 4;
    let rows = &frame.bgrx[area.y as usize * stride..area.bottom() as usize * stride];
    let (mut low, mut high) = ([255u8; 3], [0u8; 3]);
    for px in rows.as_chunks::<4>().0 {
        for c in 0..3 {
            low[c] = low[c].min(px[c]);
            high[c] = high[c].max(px[c]);
        }
    }
    (0..3).all(|c| high[c].saturating_sub(low[c]) < FLAT)
}

fn luma(px: &[u8]) -> f32 {
    px[0] as f32 * 0.114 + px[1] as f32 * 0.587 + px[2] as f32 * 0.299
}

fn gray(frame: &Frame, area: Rect, scale: f32) -> (Zeroizing<Vec<u8>>, u32, u32) {
    let (w, h) = (area.w as usize, area.h as usize);
    let stride = frame.width as usize * 4;
    let mut plain = Zeroizing::new(Vec::with_capacity(w * h));
    for y in area.y as usize..area.bottom() as usize {
        let row = &frame.bgrx[y * stride + area.x as usize * 4..][..w * 4];
        plain.extend(row.as_chunks::<4>().0.iter().map(|p| luma(p)));
    }
    let ow = ((w as f32 * scale) as usize).max(1);
    let oh = ((h as f32 * scale) as usize).max(1);
    let axis = |out: usize, len: usize| -> Vec<(usize, usize, f32)> {
        (0..out)
            .map(|i| {
                let at = ((i as f32 + 0.5) / scale - 0.5).clamp(0.0, (len - 1) as f32);
                let low = at as usize;
                (low, (low + 1).min(len - 1), at - low as f32)
            })
            .collect()
    };
    let columns = axis(ow, w);
    let mut out = Zeroizing::new(Vec::with_capacity(ow * oh));
    for (y0, y1, fy) in axis(oh, h) {
        let (a, b) = (&plain[y0 * w..][..w], &plain[y1 * w..][..w]);
        out.extend(columns.iter().map(|&(x0, x1, fx)| {
            let top = a[x0] + (a[x1] - a[x0]) * fx;
            let bottom = b[x0] + (b[x1] - b[x0]) * fx;
            (top + (bottom - top) * fy + 0.5) as u8
        }));
    }
    (out, ow as u32, oh as u32)
}

fn to_screen(r: Rect, job: &Job) -> Rect {
    let at = |v: i32| (v as f32 / job.scale).round() as i32;
    let (x, y) = (at(r.x), at(r.y));
    Rect::new(
        x + job.area.x,
        y + job.area.y,
        (at(r.right()) - x).max(1),
        (at(r.bottom()) - y).max(1),
    )
}

fn run_job(engine: &mut Engine, frame: &Frame, job: &Job) -> Vec<Line> {
    let (pixels, w, h) = gray(frame, job.area, job.scale);
    let mut lines = engine.read(&pixels, w, h).unwrap_or_default();
    for line in &mut lines {
        line.rect = to_screen(line.rect, job);
        for glyph in &mut line.glyphs {
            glyph.rect = to_screen(glyph.rect, job);
        }
    }
    lines.retain(|line| {
        let middle = line.rect.y + line.rect.h / 2;
        (!job.tall_only || line.rect.h > TALL)
            && middle >= job.core.0 - TOLERANCE
            && middle < job.core.1 + TOLERANCE
    });
    lines
}

fn work(
    frame: &Frame,
    jobs: &[Job],
    next: &AtomicUsize,
    finished: &AtomicUsize,
    stop: &AtomicBool,
    dir: &std::path::Path,
    langs: &str,
    out: &Sender<ReadEvent>,
) {
    let Ok(mut engine) = Engine::new(Some(dir), langs) else {
        return;
    };
    while !stop.load(Ordering::Relaxed) {
        let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) else {
            break;
        };
        if !is_flat(frame, job.area) {
            let lines = run_job(&mut engine, frame, job);
            if !lines.is_empty() {
                let _ = out.send(ReadEvent::Lines(lines));
            }
        }
        let done = finished.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = out.send(ReadEvent::Progress { done, total: jobs.len() });
    }
}

pub fn read_all(
    frame: Arc<Frame>,
    pointer_y: i32,
    cfg: ReaderConfig,
    stop: Arc<AtomicBool>,
) -> Receiver<ReadEvent> {
    let (out, events) = unbounded();
    thread::spawn(move || {
        let dir = cfg.data_dir.clone().unwrap_or_else(default_data_dir);
        let (present, missing): (Vec<_>, Vec<_>) =
            cfg.langs.iter().cloned().partition(|l| has_language(&dir, l));
        for lang in missing {
            let _ = out.send(ReadEvent::MissingLanguage(lang));
        }
        let jobs = plan(frame.width as i32, frame.height as i32, pointer_y, &cfg);
        let langs = present.join("+");
        if !present.is_empty() {
            let (next, finished) = (AtomicUsize::new(0), AtomicUsize::new(0));
            thread::scope(|scope| {
                for _ in 0..cfg.workers.clamp(1, jobs.len()) {
                    scope.spawn(|| {
                        work(&frame, &jobs, &next, &finished, &stop, &dir, &langs, &out)
                    });
                }
            });
        }
        drop(frame);
        let _ = out.send(ReadEvent::Done);
    });
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_strip_first() {
        let cfg = ReaderConfig { strips: 12, ..Default::default() };
        let jobs = plan(1920, 1080, 800, &cfg);
        assert!(jobs[0].core.0 <= 800 && jobs[0].core.1 > 800);
        assert_eq!(jobs.len(), 13);
        assert!(jobs[12].tall_only);
    }

    #[test]
    fn tiny_screens_do_not_break_the_plan() {
        let jobs = plan(3, 2, 0, &ReaderConfig::default());
        assert!(jobs.iter().all(|j| j.area.h > 0 && j.area.w > 0));
    }
}
