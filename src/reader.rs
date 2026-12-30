use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};
use zeroize::Zeroizing;

use crate::fit::fit;
use crate::level::level;
use crate::tess::{Engine, Reading, find_language};
use crate::{Frame, Line, Rect};

const OVERLAP: i32 = 26;
const TOLERANCE: i32 = 4;
const TALL: i32 = 44;
const TALL_SCALE: f32 = 0.33;
const DARK: u64 = 110;
const MIN_DOUBT: i32 = 8;
const FLAT: u8 = 16;
const MARGIN: i32 = 12;
const MIN_BLOCK: i32 = 200;
const SECOND_SCALE: f32 = 1.0;
const FAINT_SCALE: f32 = 1.5;
const AROUND_KNOWN: i32 = 2;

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
            workers: 8,
            strips: 8,
            scale: 1.0,
            data_dir: None,
            langs: vec!["eng".into()],
        }
    }
}

#[derive(Debug)]
pub enum ReadEvent {
    MissingLanguage(String),
    Failed,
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
    let tall = Job {
        area: Rect::new(0, 0, width, height),
        core: (0, height),
        scale: TALL_SCALE,
        tall_only: true,
    };
    jobs.insert(jobs.len().min(cfg.workers.max(2) - 1), tall);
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

fn brightness(frame: &Frame, area: Rect) -> Zeroizing<Vec<f32>> {
    let w = area.w as usize;
    let stride = frame.width as usize * 4;
    let mut plain = Zeroizing::new(Vec::with_capacity(w * area.h as usize));
    for y in area.y as usize..area.bottom() as usize {
        let row = &frame.bgrx[y * stride + area.x as usize * 4..][..w * 4];
        plain.extend(row.as_chunks::<4>().0.iter().map(|p| luma(p)));
    }
    plain
}

fn faint(frame: &Frame, area: Rect, known: &[Rect]) -> Zeroizing<Vec<f32>> {
    let mut plain = level(frame, area);
    for word in known {
        let part = word.grow(AROUND_KNOWN).intersect(&area);
        if part.area() == 0 {
            continue;
        }
        for y in part.y - area.y..part.bottom() - area.y {
            let start = (y * area.w + part.x - area.x) as usize;
            plain[start..][..part.w as usize].fill(255.0);
        }
    }
    plain
}

fn gray(frame: &Frame, area: Rect, scale: f32, known: Option<&[Rect]>) -> (Zeroizing<Vec<u8>>, u32, u32) {
    let (w, h) = (area.w as usize, area.h as usize);
    let plain = match known {
        Some(known) => faint(frame, area, known),
        None => brightness(frame, area),
    };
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
    let sum: u64 = out.iter().map(|v| *v as u64).sum();
    if sum / (out.len() as u64) < DARK {
        out.iter_mut().for_each(|v| *v = 255 - *v);
    }
    (out, ow as u32, oh as u32)
}

fn to_screen(r: Rect, area: Rect, scale: f32) -> Rect {
    let at = |v: i32| (v as f32 / scale).round() as i32;
    let (x, y) = (at(r.x), at(r.y));
    Rect::new(
        x + area.x,
        y + area.y,
        (at(r.right()) - x).max(1),
        (at(r.bottom()) - y).max(1),
    )
}

fn read_area(
    engine: &mut Engine,
    shared: &Shared,
    area: Rect,
    scale: f32,
    known: Option<&[Rect]>,
    out: &Sender<ReadEvent>,
) -> Reading {
    let (pixels, w, h) = gray(shared.frame, area, scale, known);
    let mut reading = engine.read(&pixels, w, h, shared.stop).unwrap_or_else(|_| {
        let _ = out.send(ReadEvent::Failed);
        Reading::default()
    });
    for line in &mut reading.lines {
        line.rect = to_screen(line.rect, area, scale);
        for glyph in &mut line.glyphs {
            glyph.rect = to_screen(glyph.rect, area, scale);
        }
        fit(shared.frame, line);
    }
    reading.text_width = (reading.text_width as f32 / scale) as i32;
    for rect in reading.doubtful.iter_mut().chain(&mut reading.certain) {
        *rect = to_screen(*rect, area, scale);
    }
    reading
}

fn owns(job: &Job, rect: &Rect) -> bool {
    let middle = rect.y + rect.h / 2;
    (!job.tall_only || rect.h > TALL)
        && middle >= job.core.0 - TOLERANCE
        && middle < job.core.1 + TOLERANCE
}

fn is_text(line: &Line) -> bool {
    line.glyphs.iter().flat_map(|g| g.text.chars()).filter(|c| c.is_alphabetic()).count() > 1
}

fn second_pass(job: &Job, doubtful: &[Rect], text_width: i32) -> Vec<Rect> {
    let width: i32 = doubtful.iter().map(|r| r.w).sum();
    if width > MIN_BLOCK && width * 5 > text_width * 2 {
        let all = doubtful.iter().fold(Rect::default(), |r, d| r.union(d));
        return vec![all.grow(MARGIN)];
    }
    doubtful
        .iter()
        .filter(|r| owns(job, r) && r.w >= MIN_DOUBT && r.h >= MIN_DOUBT)
        .map(|r| r.grow(MARGIN))
        .collect()
}

#[derive(Default)]
struct Seen {
    words: Vec<Rect>,
    tried: Vec<Rect>,
}

impl Seen {
    fn has_tried(&self, area: &Rect) -> bool {
        let shared: i64 = self.tried.iter().map(|t| t.intersect(area).area()).sum();
        2 * shared > area.area()
    }
}

struct Shared<'a> {
    frame: &'a Frame,
    jobs: Vec<Job>,
    next: AtomicUsize,
    again: Mutex<Vec<(Job, Seen)>>,
    finished: AtomicUsize,
    stop: &'a AtomicBool,
    dir: Option<&'a Path>,
    langs: &'a [String],
}

fn work(shared: &Shared, out: &Sender<ReadEvent>) {
    let start = |lang: &String| {
        let engine = Engine::new(shared.dir, lang).ok();
        if engine.is_none() {
            let _ = out.send(ReadEvent::Failed);
        }
        engine
    };
    let mut langs = shared.langs.iter();
    let Some(mut engine) = langs.find_map(start) else {
        return;
    };
    let mut waiting: Vec<&String> = langs.collect();
    let mut others: Vec<Engine> = Vec::new();
    let stopped = || shared.stop.load(Ordering::Relaxed);
    let send = |lines: Vec<Line>| {
        if !lines.is_empty() {
            let _ = out.send(ReadEvent::Lines(lines));
        }
    };
    let mut read = |job: &Job, seen: Option<&Seen>| -> Seen {
        if is_flat(shared.frame, job.area) {
            return Seen::default();
        }
        let known = seen.map(|s| s.words.as_slice());
        let mut tried = Vec::new();
        let mut reading = read_area(&mut engine, shared, job.area, job.scale, known, out);
        reading.lines.retain(|l| owns(job, &l.rect));
        send(reading.lines);
        for area in second_pass(job, &reading.doubtful, reading.text_width) {
            if stopped() {
                break;
            }
            let area = area.intersect(&job.area);
            if seen.is_some_and(|s| s.has_tried(&area)) {
                continue;
            }
            tried.push(area);
            others.extend(waiting.drain(..).filter_map(start));
            let scale = job.scale.min(SECOND_SCALE);
            for engine in &mut others {
                let mut other = read_area(engine, shared, area, scale, known, out);
                other.lines.retain(|l| is_text(l) && owns(job, &l.rect));
                send(other.lines);
                reading.certain.extend(other.certain);
            }
        }
        Seen { words: reading.certain, tried }
    };
    while !stopped() {
        let next = shared.jobs.get(shared.next.fetch_add(1, Ordering::Relaxed));
        if let Some(job) = next {
            let seen = read(job, None);
            if !job.tall_only {
                let again = Job { scale: job.scale * FAINT_SCALE, ..*job };
                shared.again.lock().unwrap().push((again, seen));
            }
        } else {
            let Some((job, seen)) = shared.again.lock().unwrap().pop() else {
                break;
            };
            read(&job, Some(&seen));
        }
        let done = shared.finished.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = out.send(ReadEvent::Progress { done, total: 2 * shared.jobs.len() - 1 });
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
        let dir = cfg.data_dir.as_deref();
        let (present, missing): (Vec<_>, Vec<_>) =
            cfg.langs.iter().cloned().partition(|l| find_language(dir, l).is_some());
        for lang in missing {
            let _ = out.send(ReadEvent::MissingLanguage(lang));
        }
        if !present.is_empty() {
            let shared = Shared {
                jobs: plan(frame.width as i32, frame.height as i32, pointer_y, &cfg),
                frame: &frame,
                next: AtomicUsize::new(0),
                again: Mutex::new(Vec::new()),
                finished: AtomicUsize::new(0),
                stop: &stop,
                dir,
                langs: &present,
            };
            thread::scope(|scope| {
                for _ in 0..cfg.workers.clamp(1, shared.jobs.len()) {
                    scope.spawn(|| work(&shared, &out));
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
        assert_eq!(jobs.iter().filter(|j| j.tall_only).count(), 1);
        assert!(!jobs[0].tall_only);
    }

    #[test]
    fn tiny_screens_do_not_break_the_plan() {
        let jobs = plan(3, 2, 0, &ReaderConfig::default());
        assert!(jobs.iter().all(|j| j.area.h > 0 && j.area.w > 0));
    }
}
