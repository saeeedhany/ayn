use std::sync::Arc;

use crate::input::Input;
use crate::style::Style;
use crate::text::{TextRenderer, mix};
use crate::{Frame, Match, Rect};

const WIDTH: i32 = 500;
const BORDER: i32 = 1;
const GAP: i32 = 12;
const POINTS: f32 = 10.0;
const CONTRAST: f32 = 60.0;

pub struct Scene {
    frame: Arc<Frame>,
    canvas: Frame,
    text: TextRenderer,
    style: Style,
    size: f32,
    font_height: i32,
    bar: Rect,
    matches: Vec<Match>,
    notices: Vec<String>,
    finished: bool,
    damage: Vec<Rect>,
}

fn outline(r: &Rect) -> Rect {
    Rect::new(r.x - 2, r.y - 1, r.w + 4, r.h + 2)
}

fn luma(px: &[u8]) -> f32 {
    px[0] as f32 * 0.114 + px[1] as f32 * 0.587 + px[2] as f32 * 0.299
}

impl Scene {
    pub fn new(frame: Arc<Frame>, mut text: TextRenderer, style: Style, dpi: f32) -> Self {
        let size = POINTS * dpi / 72.0;
        let font_height = text.font_height(size);
        let height = font_height + 2;
        let screen = frame.bounds();
        let width = WIDTH.min(screen.w - 2 * (GAP + BORDER)).max(1);
        let x = screen.w - width - BORDER - GAP;
        let canvas = Frame {
            width: frame.width,
            height: frame.height,
            bgrx: frame.bgrx.clone(),
        };
        let mut scene = Self {
            bar: Rect::new(x, height + GAP + BORDER, width, height),
            damage: vec![screen],
            frame,
            canvas,
            text,
            style,
            size,
            font_height,
            matches: Vec::new(),
            notices: Vec::new(),
            finished: false,
        };
        scene.draw_bar(&Input::default());
        scene
    }

    pub fn pixels(&self) -> &Frame {
        &self.canvas
    }

    pub fn bar(&self) -> Rect {
        self.bar
    }

    pub fn add_notice(&mut self, notice: String) {
        if !self.notices.contains(&notice) {
            self.notices.push(notice);
        }
    }

    pub fn finish(&mut self) {
        self.finished = true;
    }

    pub fn take_damage(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.damage)
    }

    pub fn update(&mut self, input: &Input, found: Vec<Match>) {
        let old = std::mem::replace(&mut self.matches, found);
        let gone: Vec<Rect> = old
            .iter()
            .filter(|m| !self.matches.contains(m))
            .map(|m| outline(&m.rect))
            .collect();
        for area in &gone {
            self.restore(area);
        }
        for i in 0..self.matches.len() {
            let m = self.matches[i];
            let hurt = gone.iter().any(|g| !g.intersect(&outline(&m.rect)).is_empty());
            if hurt || !old.contains(&m) {
                self.draw_match(&m);
            }
        }
        self.draw_bar(input);
    }

    fn mark(&mut self, area: &Rect) -> Rect {
        let area = area.intersect(&self.frame.bounds());
        if !area.is_empty() {
            self.damage.push(area);
        }
        area
    }

    fn span(&self, y: i32, area: &Rect) -> std::ops::Range<usize> {
        let start = y as usize * self.frame.width as usize;
        (start + area.x as usize) * 4..(start + area.right() as usize) * 4
    }

    fn restore(&mut self, area: &Rect) {
        let area = self.mark(area);
        for y in area.y..area.bottom() {
            let span = self.span(y, &area);
            self.canvas.bgrx[span.clone()].copy_from_slice(&self.frame.bgrx[span]);
        }
    }

    fn draw_match(&mut self, m: &Match) {
        let area = self.mark(&outline(&m.rect));
        if area.is_empty() {
            return;
        }
        let accent = self.style.accent;
        if m.near {
            let r = area;
            let sides = [
                Rect::new(r.x, r.y, r.w, 1),
                Rect::new(r.x, r.bottom() - 1, r.w, 1),
                Rect::new(r.x, r.y, 1, r.h),
                Rect::new(r.right() - 1, r.y, 1, r.h),
            ];
            sides.iter().for_each(|s| self.canvas.fill(s, accent));
            return;
        }
        let edges = [area.y, area.bottom() - 1];
        let mut around: Vec<f32> = edges
            .iter()
            .flat_map(|y| self.frame.bgrx[self.span(*y, &area)].chunks(4).map(luma))
            .collect();
        around.sort_by(f32::total_cmp);
        let paper = around[around.len() / 2];
        let away = |px: &[u8]| (luma(px) - paper).abs();
        let ink = (area.y..area.bottom())
            .flat_map(|y| self.frame.bgrx[self.span(y, &area)].chunks(4))
            .fold(CONTRAST, |most, px| most.max(away(px)));
        let [r, g, b] = self.style.background;
        for y in area.y..area.bottom() {
            let span = self.span(y, &area);
            let source = self.frame.bgrx[span.clone()].chunks(4);
            for (d, s) in self.canvas.bgrx[span].chunks_mut(4).zip(source) {
                d[..3].copy_from_slice(&[accent[2], accent[1], accent[0]]);
                mix(&mut d[..3], [b, g, r], away(s) / ink);
            }
        }
    }

    fn draw_bar(&mut self, input: &Input) {
        let bar = self.bar;
        let Style { background, foreground, border, .. } = self.style;
        self.mark(&bar.grow(BORDER));
        self.canvas.fill(&bar.grow(BORDER), border);
        self.canvas.fill(&bar, background);
        let pad = self.font_height / 2;
        let blank = input.text().trim().is_empty();
        let right = if !self.notices.is_empty() {
            self.notices.join(", ")
        } else if !blank && (self.finished || !self.matches.is_empty()) {
            self.matches.len().to_string()
        } else {
            String::new()
        };
        let mut room = Rect::new(bar.x + pad, bar.y, bar.w - 2 * pad, bar.h).intersect(&bar);
        if !right.is_empty() {
            let raster = self.text.raster_line(&right, 0, self.size, bar.h);
            let x = room.right() - raster.width;
            self.canvas.blend(&raster, x, bar.y, foreground, &room);
            room.w = (room.w - raster.width - self.font_height).max(0);
        }
        let raster = self.text.raster_line(input.text(), input.cursor(), self.size, bar.h);
        let shift = (raster.caret + 2 - room.w).max(0);
        self.canvas.blend(&raster, room.x - shift, bar.y, foreground, &room);
        let caret = Rect::new(room.x + raster.caret - shift - 1, bar.y + 2, 2, bar.h - 4);
        self.canvas.fill(&caret.intersect(&bar), foreground);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Edit;

    fn typed(text: &str) -> Input {
        let mut input = Input::default();
        input.apply(Edit::Insert(text.into()));
        input
    }

    fn scene() -> Scene {
        let frame = Arc::new(Frame::filled(800, 600, [200; 3]));
        Scene::new(frame, TextRenderer::like_dmenu(), Style::default(), 96.0)
    }

    fn hit(x: i32, y: i32, near: bool) -> Match {
        Match { rect: Rect::new(x, y, 60, 20), near }
    }

    fn pixel(scene: &Scene, x: i32, y: i32) -> [u8; 3] {
        let i = (y as usize * scene.pixels().width as usize + x as usize) * 4;
        let p = &scene.pixels().bgrx[i..i + 3];
        [p[2], p[1], p[0]]
    }

    #[test]
    fn only_the_match_and_bar_change() {
        let mut s = scene();
        s.update(&typed("ab"), vec![hit(100, 100, false)]);
        assert_eq!(pixel(&s, 130, 110), Style::default().accent);
        assert_eq!(pixel(&s, 97, 110), [200; 3]);
        assert_eq!(pixel(&s, 400, 300), [200; 3]);
        assert_eq!(pixel(&s, s.bar.x - 1, s.bar.y), Style::default().border);
        assert_eq!(pixel(&s, s.bar.x - 2, s.bar.y), [200; 3]);
    }

    #[test]
    fn near_match_is_only_outlined() {
        let mut s = scene();
        s.update(&typed("ab"), vec![hit(100, 100, true)]);
        assert_eq!(pixel(&s, 98, 110), Style::default().accent);
        assert_eq!(pixel(&s, 130, 110), [200; 3]);
    }

    #[test]
    fn removed_match_is_restored() {
        let mut s = scene();
        s.update(&typed("ab"), vec![hit(100, 100, false), hit(130, 100, true)]);
        s.update(&typed("abc"), vec![hit(130, 100, true)]);
        assert_eq!(pixel(&s, 110, 110), [200; 3]);
        assert_eq!(pixel(&s, 128, 110), Style::default().accent);
    }

    #[test]
    fn nothing_is_drawn_without_a_change() {
        let mut s = scene();
        assert!(!s.take_damage().is_empty());
        assert!(s.take_damage().is_empty());
    }

    #[test]
    fn long_text_stays_inside_the_bar() {
        for text in ["w".repeat(300), "مرحبا ".repeat(60)] {
            let mut s = scene();
            s.finish();
            s.update(&typed(&text), Vec::new());
            let b = s.bar;
            for x in [b.x - 1, b.right()] {
                assert_eq!(pixel(&s, x, b.y + b.h / 2), Style::default().border);
            }
        }
    }

    #[test]
    fn tiny_screen_does_not_panic() {
        let frame = Arc::new(Frame::filled(30, 20, [0; 3]));
        let mut s = Scene::new(frame, TextRenderer::like_dmenu(), Style::default(), 96.0);
        s.add_notice("problem".into());
        s.update(&typed("abc"), vec![hit(-5, 10, false), hit(500, 500, false)]);
    }
}
