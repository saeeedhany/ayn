use std::f32::consts::PI;
use std::sync::Arc;
use std::time::{Duration, Instant};

use zeroize::Zeroize;

use crate::text::{Raster, TextRenderer};
use crate::{Frame, Match, Rect};

const FADE: Duration = Duration::from_millis(120);
const SHAKE: Duration = Duration::from_millis(200);
const SETTLE: Duration = Duration::from_millis(300);
const DIM: f32 = 0.45;
const ACCENT: [f32; 3] = [255.0, 196.0, 84.0];
const PANEL: [f32; 3] = [24.0, 24.0, 32.0];
const TEXT: [u8; 3] = [238, 238, 244];
const FAINT: [u8; 3] = [140, 140, 156];
const GLOW: i32 = 14;
const BOX_W: i32 = 440;
const BOX_H: i32 = 56;
const BOX_MARGIN: i32 = 56;
const PAD: i32 = 20;
const FONT: f32 = 20.0;
const NOTICE_ROOM: i32 = 24;

struct Highlight {
    rect: Rect,
    near: bool,
    born: Instant,
}

pub struct Scene {
    frame: Arc<Frame>,
    canvas: Frame,
    start: Instant,
    dimmed: bool,
    highlights: Vec<Highlight>,
    query: String,
    notices: Vec<String>,
    notice: Option<Raster>,
    at_top: bool,
    shake: Option<Instant>,
    progress: f32,
    shown_progress: f32,
    finished: Option<Instant>,
    settled: bool,
    text: Option<TextRenderer>,
    label: Option<Raster>,
    count: Option<Raster>,
    damage: Vec<Rect>,
    last: Instant,
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn age(from: Instant, now: Instant, span: Duration) -> f32 {
    (now.saturating_duration_since(from).as_secs_f32() / span.as_secs_f32()).min(1.0)
}

fn distance(x: i32, y: i32, r: &Rect, radius: f32) -> f32 {
    let (hw, hh) = (r.w as f32 / 2.0, r.h as f32 / 2.0);
    let radius = radius.min(hw).min(hh);
    let dx = (x as f32 + 0.5 - r.x as f32 - hw).abs() - hw + radius;
    let dy = (y as f32 + 0.5 - r.y as f32 - hh).abs() - hh + radius;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

fn mix(dst: &mut [u8], rgb: [f32; 3], a: f32) {
    for (d, s) in dst.iter_mut().zip([rgb[2], rgb[1], rgb[0]]) {
        *d = (*d as f32 + (s - *d as f32) * a + 0.5) as u8;
    }
}

fn is_rtl(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| ('\u{0590}'..='\u{08FF}').contains(&c))
}

impl Scene {
    pub fn new(frame: Arc<Frame>, now: Instant) -> Self {
        let canvas = Frame {
            width: frame.width,
            height: frame.height,
            bgrx: frame.bgrx.clone(),
        };
        Self {
            damage: vec![frame.bounds()],
            frame,
            canvas,
            start: now,
            dimmed: false,
            highlights: Vec::new(),
            query: String::new(),
            notices: Vec::new(),
            notice: None,
            at_top: false,
            shake: None,
            progress: 0.0,
            shown_progress: 0.0,
            finished: None,
            settled: false,
            text: None,
            label: None,
            count: None,
            last: now,
        }
    }

    pub fn pixels(&self) -> &Frame {
        &self.canvas
    }

    pub fn box_rect(&self) -> Rect {
        let (w, h) = (self.frame.width as i32, self.frame.height as i32);
        let width = BOX_W.min(w - 2 * PAD).max(1);
        let y = if self.at_top { BOX_MARGIN } else { h - BOX_MARGIN - BOX_H };
        Rect::new((w - width) / 2, y, width, BOX_H)
    }

    fn touch_box(&mut self) {
        self.damage.push(self.box_area());
    }

    fn box_area(&self) -> Rect {
        let area = self.box_rect().grow(GLOW);
        Rect::new(area.x, area.y, area.w, area.h + NOTICE_ROOM)
    }

    pub fn set_text_renderer(&mut self, text: TextRenderer) {
        self.text = Some(text);
        self.refresh_labels();
    }

    pub fn set_query(&mut self, query: &str) {
        self.query.zeroize();
        self.query.push_str(query);
        self.refresh_labels();
    }

    pub fn set_notice(&mut self, notice: String) {
        if !self.notices.contains(&notice) {
            self.notices.push(notice);
            self.refresh_labels();
        }
    }

    pub fn set_progress(&mut self, done: usize, total: usize) {
        self.progress = done as f32 / total.max(1) as f32;
        self.touch_box();
    }

    pub fn finish(&mut self, now: Instant) {
        self.progress = 1.0;
        self.finished = Some(now);
        self.shake_if_empty(now);
        self.refresh_labels();
    }

    pub fn set_matches(&mut self, found: &[Match], now: Instant) {
        let old = std::mem::take(&mut self.highlights);
        for h in &old {
            if !found.iter().any(|m| m.rect == h.rect && m.near == h.near) {
                self.damage.push(h.rect.grow(GLOW));
            }
        }
        self.highlights = found
            .iter()
            .map(|m| {
                let known = old.iter().find(|h| h.rect == m.rect && h.near == m.near);
                if known.is_none() {
                    self.damage.push(m.rect.grow(GLOW));
                }
                Highlight {
                    rect: m.rect,
                    near: m.near,
                    born: known.map_or(now, |h| h.born),
                }
            })
            .collect();
        self.place_box();
        self.shake_if_empty(now);
        self.refresh_labels();
    }

    fn covered(&self, at_top: bool) -> usize {
        let mut area = self.box_rect().grow(4);
        if at_top != self.at_top {
            area.y = self.frame.height as i32 - area.y - area.h;
        }
        let hits = self.highlights.iter();
        hits.filter(|h| !h.rect.intersect(&area).is_empty()).count()
    }

    fn place_box(&mut self) {
        if self.covered(!self.at_top) < self.covered(self.at_top) {
            self.touch_box();
            self.at_top = !self.at_top;
            self.touch_box();
        }
    }

    fn shake_if_empty(&mut self, now: Instant) {
        let empty = !self.query.trim().is_empty() && self.highlights.is_empty();
        if self.finished.is_some() && self.notices.is_empty() && empty {
            self.shake = Some(now);
        }
    }

    fn refresh_labels(&mut self) {
        self.touch_box();
        let Some(text) = &mut self.text else {
            return;
        };
        let label = if self.query.is_empty() { "Find on screen" } else { &self.query };
        self.notice = (!self.notices.is_empty())
            .then(|| text.raster(&self.notices.join(". "), FONT * 0.7));
        self.label = Some(text.raster(label, FONT));
        let blank = self.query.trim().is_empty();
        let unsure = self.finished.is_none() || !self.notices.is_empty();
        let waiting = unsure && self.highlights.is_empty();
        self.count = (!blank && !waiting)
            .then(|| text.raster(&self.highlights.len().to_string(), FONT * 0.8));
    }

    pub fn is_animating(&self, now: Instant) -> bool {
        !self.dimmed
            || !self.damage.is_empty()
            || self.shake.is_some()
            || self.shown_progress < self.progress
            || (self.finished.is_some() && !self.settled)
            || self.highlights.iter().any(|h| age(h.born, now, FADE) < 1.0)
    }

    pub fn draw(&mut self, now: Instant) -> Vec<Rect> {
        if !self.is_animating(now) && self.last >= self.start + FADE {
            let fresh = |h: &Highlight| age(h.born, self.last, FADE) < 1.0;
            if !self.highlights.iter().any(fresh) {
                return Vec::new();
            }
        }
        let screen = self.frame.bounds();
        if !self.dimmed {
            self.damage.push(screen);
        }
        self.dimmed = age(self.start, now, FADE) >= 1.0;
        for h in &self.highlights {
            if age(h.born, self.last, FADE) < 1.0 {
                self.damage.push(h.rect.grow(GLOW));
            }
        }
        if self.shown_progress < self.progress {
            let step = now.saturating_duration_since(self.last).as_secs_f32() * 8.0;
            let gap = self.progress - self.shown_progress;
            self.shown_progress += (gap * step.min(1.0)).max(0.004).min(gap);
            self.touch_box();
        }
        if let Some(done) = self.finished
            && !self.settled
        {
            self.settled = age(done, now, SETTLE) >= 1.0;
            self.touch_box();
        }
        if let Some(from) = self.shake {
            if age(from, now, SHAKE) >= 1.0 {
                self.shake = None;
            }
            self.touch_box();
        }
        self.last = now;

        let mut areas: Vec<Rect> = std::mem::take(&mut self.damage)
            .iter()
            .map(|r| r.intersect(&screen))
            .filter(|r| !r.is_empty())
            .collect();
        areas.sort_by_key(|r| (r.y, r.x, r.w, r.h));
        areas.dedup();
        if areas.iter().map(Rect::area).sum::<i64>() > screen.area() / 2 {
            areas = vec![screen];
        }
        for area in &areas {
            self.paint(*area, now);
        }
        areas
    }

    fn row(&mut self, y: i32, from: i32, to: i32) -> &mut [u8] {
        let start = y as usize * self.frame.width as usize;
        &mut self.canvas.bgrx[(start + from as usize) * 4..(start + to as usize) * 4]
    }

    fn paint(&mut self, area: Rect, now: Instant) {
        let level = 1.0 + (DIM - 1.0) * ease_out(age(self.start, now, FADE));
        let factor = (level * 256.0) as u16;
        let frame = self.frame.clone();
        for y in area.y..area.bottom() {
            let start = (y as usize * frame.width as usize + area.x as usize) * 4;
            let source = &frame.bgrx[start..start + area.w as usize * 4];
            for (d, s) in self.row(y, area.x, area.right()).iter_mut().zip(source) {
                *d = ((*s as u16 * factor) >> 8) as u8;
            }
        }
        for i in 0..self.highlights.len() {
            let h = &self.highlights[i];
            let clip = h.rect.grow(GLOW).intersect(&area);
            if clip.is_empty() {
                continue;
            }
            let t = ease_out(age(h.born, now, FADE));
            let strength = if h.near { 0.45 * t } else { t };
            let shape = h.rect.grow(3 + ((1.0 - t) * 6.0) as i32);
            self.paint_highlight(&frame, clip, shape, t, strength);
        }
        if !self.box_area().intersect(&area).is_empty() {
            self.paint_box(area, now);
        }
    }

    fn paint_highlight(&mut self, frame: &Frame, clip: Rect, shape: Rect, t: f32, strength: f32) {
        for y in clip.y..clip.bottom() {
            let start = (y as usize * frame.width as usize + clip.x as usize) * 4;
            let source = &frame.bgrx[start..start + clip.w as usize * 4];
            let row = self.row(y, clip.x, clip.right());
            for (i, (d, s)) in row.chunks_mut(4).zip(source.chunks(4)).enumerate() {
                let gap = distance(clip.x + i as i32, y, &shape, 5.0);
                let inside = (0.5 - gap).clamp(0.0, 1.0);
                if inside > 0.0 {
                    let rgb = [s[2] as f32, s[1] as f32, s[0] as f32];
                    mix(d, rgb, inside * t);
                }
                let line = (1.6 - (gap - 0.8).abs()).clamp(0.0, 1.0);
                let glow = if gap > 0.0 { (1.0 - gap / 10.0).max(0.0).powi(2) * 0.4 } else { 0.0 };
                let a = line.max(glow) * strength;
                if a > 0.0 {
                    mix(d, ACCENT, a);
                }
            }
        }
    }

    fn paint_box(&mut self, area: Rect, now: Instant) {
        let shown = ease_out(age(self.start, now, FADE));
        let mut panel = self.box_rect();
        if let Some(from) = self.shake {
            let t = age(from, now, SHAKE);
            panel.x += ((t * PI * 5.0).sin() * (1.0 - t) * 8.0) as i32;
        }
        let fade = self.finished.map_or(1.0, |d| 1.0 - age(d, now, SETTLE));
        let track = panel.w - 2 * PAD;
        let filled = panel.x + PAD + (track as f32 * self.shown_progress) as i32;
        let clip = panel.grow(GLOW - 8).intersect(&area);
        for y in clip.y..clip.bottom() {
            let on_track = (panel.bottom() - 7..panel.bottom() - 5).contains(&y);
            for (i, d) in self.row(y, clip.x, clip.right()).chunks_mut(4).enumerate() {
                let x = clip.x + i as i32;
                let gap = distance(x, y, &panel, 14.0);
                let inside = (0.5 - gap).clamp(0.0, 1.0);
                let line = (1.0 - (gap + 0.5).abs()).clamp(0.0, 1.0);
                mix(d, PANEL, inside * 0.96 * shown);
                mix(d, ACCENT, line * 0.35 * shown);
                if on_track && x >= panel.x + PAD && x < filled {
                    mix(d, ACCENT, fade * shown);
                }
            }
        }
        if let Some(notice) = &self.notice {
            let x = panel.x + (panel.w - notice.width) / 2;
            let y = panel.bottom() + 8;
            let clip = area.intersect(&self.box_area());
            self.canvas.blend_clipped(notice, x, y, TEXT, shown, &clip);
        }
        let inner = Rect::new(panel.x + PAD, panel.y, panel.w - 2 * PAD, panel.h);
        let mut room = inner;
        if let Some(count) = &self.count {
            let x = inner.right() - count.width;
            let y = panel.y + (panel.h - count.height) / 2;
            self.canvas.blend_clipped(count, x, y, FAINT, shown, &area.intersect(&inner));
            room.w -= count.width + PAD;
        }
        if let Some(label) = &self.label {
            let typed = !self.query.is_empty();
            let rtl = typed && is_rtl(&self.query);
            let overflow = (label.width + 4 - room.w).max(0);
            let x = match rtl {
                true => room.right() - label.width - 4 + overflow,
                false => room.x - overflow,
            };
            let y = panel.y + (panel.h - label.height) / 2;
            let color = if typed { TEXT } else { FAINT };
            let clip = area.intersect(&room);
            self.canvas.blend_clipped(label, x, y, color, shown, &clip);
            let caret = match (typed, rtl) {
                (true, true) => x - 3,
                (true, false) => x + label.width + 2,
                _ => room.x - 5,
            };
            let bar = Rect::new(caret, panel.y + 16, 2, panel.h - 32).intersect(&area);
            for y in bar.y..bar.bottom() {
                for d in self.row(y, bar.x, bar.right()).chunks_mut(4) {
                    mix(d, ACCENT, shown);
                }
            }
        }
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.query.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAY: u8 = 200;

    fn after(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    fn scene() -> (Scene, Instant) {
        let now = Instant::now();
        let frame = Arc::new(Frame::filled(800, 600, [GRAY; 3]));
        let mut scene = Scene::new(frame, now);
        scene.set_text_renderer(TextRenderer::new());
        (scene, now)
    }

    fn hit(x: i32, y: i32, near: bool) -> Match {
        Match { rect: Rect::new(x, y, 60, 20), near }
    }

    fn pixel(scene: &Scene, x: i32, y: i32) -> [u8; 3] {
        let i = (y as usize * 800 + x as usize) * 4;
        scene.pixels().bgrx[i..i + 3].try_into().unwrap()
    }

    fn outline(scene: &Scene, m: Match) -> i32 {
        let p = pixel(scene, m.rect.x + 30, m.rect.y - 4);
        p[2] as i32 - p[0] as i32
    }

    #[test]
    fn match_area_is_bright() {
        let (mut s, t) = scene();
        s.set_matches(&[hit(100, 100, false)], t);
        s.draw(t);
        s.draw(after(t, 130));
        assert_eq!(pixel(&s, 130, 110), [GRAY; 3]);
        let dim = pixel(&s, 400, 300)[0] as f32;
        assert!((dim - GRAY as f32 * DIM).abs() < 3.0, "{dim}");
    }

    #[test]
    fn near_match_is_dimmer() {
        let (mut s, t) = scene();
        let (a, b) = (hit(100, 100, false), hit(300, 100, true));
        s.set_matches(&[a, b], t);
        s.draw(after(t, 130));
        assert!(outline(&s, a) > outline(&s, b) + 20);
        assert!(outline(&s, b) > 10);
    }

    #[test]
    fn removed_match_dims_again() {
        let (mut s, t) = scene();
        s.set_matches(&[hit(100, 100, false)], t);
        s.draw(after(t, 130));
        s.set_matches(&[], after(t, 140));
        s.draw(after(t, 150));
        assert_eq!(pixel(&s, 130, 110), pixel(&s, 400, 300));
    }

    #[test]
    fn late_frame_still_finishes_the_fade() {
        let (mut s, t) = scene();
        s.set_matches(&[hit(100, 100, false)], t);
        s.draw(after(t, 10));
        assert!(!s.draw(after(t, 5000)).is_empty());
        assert_eq!(pixel(&s, 130, 110), [GRAY; 3]);
    }

    #[test]
    fn box_moves_when_covering_match() {
        let (mut s, t) = scene();
        let bottom = s.box_rect();
        s.set_matches(&[hit(bottom.x + 50, bottom.y + 10, false)], t);
        assert!(s.box_rect().y < 100);
    }

    #[test]
    fn idle_scene_draws_nothing() {
        let (mut s, t) = scene();
        s.set_query("ab");
        s.set_matches(&[hit(100, 100, false)], t);
        s.finish(t);
        for ms in [0, 100, 200, 400, 2000, 2010] {
            s.draw(after(t, ms));
        }
        assert!(!s.is_animating(after(t, 2020)));
        assert!(s.draw(after(t, 2020)).is_empty());
    }

    #[test]
    fn shake_only_when_done_and_empty() {
        let (mut s, t) = scene();
        s.set_query("zz");
        s.set_matches(&[], t);
        assert!(s.shake.is_none());
        s.finish(t);
        assert!(s.shake.is_some());
        let (mut s, t) = scene();
        s.set_query("   ");
        s.set_matches(&[], t);
        s.finish(t);
        assert!(s.shake.is_none());
    }

    #[test]
    fn count_is_shown() {
        let (mut s, t) = scene();
        s.set_query("ab");
        assert!(s.count.is_none());
        s.set_matches(&[hit(100, 100, false)], t);
        assert!(s.count.is_some());
        s.set_query("");
        assert!(s.count.is_none());
    }

    #[test]
    fn a_problem_is_shown_instead_of_zero() {
        let (mut s, t) = scene();
        s.set_notice("Part of the screen could not be read".into());
        s.set_notice("Part of the screen could not be read".into());
        s.set_query("ab");
        s.set_matches(&[], t);
        s.finish(t);
        assert_eq!(s.notices.len(), 1);
        assert!(s.notice.is_some() && s.count.is_none() && s.shake.is_none());
    }

    #[test]
    fn long_and_arabic_queries_stay_inside_the_box() {
        for query in ["w".repeat(200), "مرحبا ".repeat(40)] {
            let (mut s, t) = scene();
            s.draw(after(t, 130));
            s.set_query(&query);
            s.draw(after(t, 140));
            let b = s.box_rect();
            assert_eq!(pixel(&s, b.x - 10, b.y + 28), pixel(&s, 400, 300));
            assert_eq!(pixel(&s, b.right() + 10, b.y + 28), pixel(&s, 400, 300));
        }
    }

    #[test]
    fn tiny_screen_does_not_panic() {
        let t = Instant::now();
        let mut s = Scene::new(Arc::new(Frame::filled(30, 20, [0; 3])), t);
        s.set_text_renderer(TextRenderer::new());
        s.set_query("abc");
        s.draw(after(t, 50));
    }
}
