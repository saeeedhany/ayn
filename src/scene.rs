mod list;

use std::sync::Arc;

use crate::config::{Config, Mark, Side};
use crate::input::Input;
use crate::style::Style;
use crate::text::{TextRenderer, mix};
use crate::{Frame, Match, Rect};

pub use list::List;

const CONTRAST: f32 = 60.0;
pub struct Scene {
    frame: Arc<Frame>,
    canvas: Frame,
    transparent: bool,
    text: TextRenderer,
    config: Config,
    style: Style,
    size: f32,
    font_height: i32,
    home: Rect,
    away: Rect,
    bar: Rect,
    matches: Vec<Match>,
    chosen: Option<Match>,
    notices: Vec<String>,
    finished: bool,
    pattern: Option<bool>,
    monitor: Rect,
    list: Option<List>,
    panel: Rect,
    damage: Vec<Rect>,
}

fn outline(r: &Rect) -> Rect {
    Rect::new(r.x - 2, r.y - 1, r.w + 4, r.h + 2)
}

fn reading_order(matches: &[Match]) -> Vec<Match> {
    let mut sorted = matches.to_vec();
    sorted.sort_by_key(|m| (m.near, m.rect.y + m.rect.h / 2, m.rect.x));
    let same_row = |a: &Match, b: &Match| {
        let apart = (b.rect.y + b.rect.h / 2) - (a.rect.y + a.rect.h / 2);
        a.near == b.near && 3 * apart < a.rect.h.min(b.rect.h)
    };
    for row in sorted.chunk_by_mut(same_row) {
        row.sort_by_key(|m| m.rect.x);
    }
    sorted
}

fn luma(px: &[u8]) -> f32 {
    px[0] as f32 * 0.114 + px[1] as f32 * 0.587 + px[2] as f32 * 0.299
}

fn rgb_luma(rgb: [u8; 3]) -> f32 {
    luma(&[rgb[2], rgb[1], rgb[0]])
}

fn place(config: &Config, monitor: &Rect, height: i32, bottom: bool) -> Rect {
    let border = config.border;
    let room = (monitor.w - 2 * config.gap).max(1);
    let outer = match config.side {
        Side::Full => room,
        _ => (config.width + 2 * border).min(room),
    };
    let x = match config.side {
        Side::Full | Side::Left => monitor.x + config.gap,
        Side::Center => monitor.x + (monitor.w - outer) / 2,
        Side::Right => monitor.right() - config.gap - outer,
    };
    let tall = height + 2 * border;
    let offset = config.offset.min((monitor.h - tall).max(0));
    let y = if bottom { monitor.bottom() - offset - tall } else { monitor.y + offset };
    Rect::new(x + border, y + border, (outer - 2 * border).max(1), height)
}

impl Scene {
    pub fn new(
        frame: Arc<Frame>,
        monitor: Rect,
        text: TextRenderer,
        config: Config,
        style: Style,
        dpi: f32,
    ) -> Self {
        Self::build(frame, monitor, text, config, style, dpi, false)
    }

    pub fn new_transparent(
        frame: Arc<Frame>,
        monitor: Rect,
        text: TextRenderer,
        config: Config,
        style: Style,
        dpi: f32,
    ) -> Self {
        Self::build(frame, monitor, text, config, style, dpi, true)
    }

    fn build(
        frame: Arc<Frame>,
        monitor: Rect,
        mut text: TextRenderer,
        config: Config,
        style: Style,
        dpi: f32,
        transparent: bool,
    ) -> Self {
        let size = text.points() * dpi / 72.0;
        let font_height = text.font_height(size);
        let home = place(&config, &monitor, font_height + 2, config.bottom);
        let canvas = Frame {
            width: frame.width,
            height: frame.height,
            bgrx: if transparent {
                vec![0u8; frame.bgrx.len()]
            } else {
                frame.bgrx.clone()
            },
        };
        let mut scene = Self {
            home,
            away: place(&config, &monitor, font_height + 2, !config.bottom),
            bar: home,
            damage: if transparent {
                Vec::new()
            } else {
                vec![frame.bounds()]
            },
            notices: config.problems.clone(),
            frame,
            canvas,
            transparent,
            text,
            config,
            style,
            size,
            font_height,
            matches: Vec::new(),
            chosen: None,
            finished: false,
            pattern: None,
            monitor,
            list: None,
            panel: Rect::default(),
        };
        scene.pattern = scene.config.regex.then_some(true);
        scene.draw_bar(&Input::default());
        scene
    }

    pub fn bar_outer(&self) -> Rect {
        self.bar.grow(self.config.border).intersect(&self.frame.bounds())
    }

    pub fn reset_frame(&mut self, frame: Arc<Frame>, monitor: Rect, dpi: f32) {
        self.frame = frame;
        self.monitor = monitor;
        self.size = self.text.points() * dpi / 72.0;
        self.font_height = self.text.font_height(self.size);
        self.home = place(&self.config, &monitor, self.font_height + 2, self.config.bottom);
        self.away = place(&self.config, &monitor, self.font_height + 2, !self.config.bottom);
        self.bar = self.home;
        self.canvas.width = self.frame.width;
        self.canvas.height = self.frame.height;
        if self.canvas.bgrx.len() != self.frame.bgrx.len() {
            self.canvas.bgrx.resize(self.frame.bgrx.len(), 0);
        }
        if self.transparent {
            self.canvas.bgrx.fill(0);
        } else {
            self.canvas.bgrx.copy_from_slice(&self.frame.bgrx);
        }
        self.matches.clear();
        self.chosen = None;
        self.panel = Rect::default();
        self.damage.clear();
        self.draw_bar(&Input::default());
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

    pub fn set_pattern(&mut self, pattern: Option<bool>) {
        self.pattern = pattern;
    }

    pub fn take_damage(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.damage)
    }

    fn covered(&self, bar: &Rect) -> usize {
        let bar = bar.grow(self.config.border);
        self.matches.iter().filter(|m| !m.rect.intersect(&bar).is_empty()).count()
    }

    pub fn update(&mut self, input: &Input, mut found: Vec<Match>) {
        if self.config.near.is_none() {
            found.retain(|m| !m.near);
        }
        let old = std::mem::replace(&mut self.matches, found);
        let kept = self.chosen.filter(|c| self.matches.contains(c));
        let changed = kept != self.chosen;
        self.chosen = kept;
        self.redraw(input, &old, changed);
    }

    pub fn has_matches(&self) -> bool {
        !self.matches.is_empty()
    }

    pub fn choice(&self) -> Option<Match> {
        self.chosen
    }

    pub fn set_choice(&mut self, input: &Input, choice: Option<Match>) {
        self.chosen = choice.filter(|c| self.matches.contains(c));
        let old = self.matches.clone();
        self.redraw(input, &old, true);
    }

    pub fn chosen(&self) -> Option<Rect> {
        self.chosen.map(|m| m.rect)
    }

    pub fn choose(&mut self, input: &Input, back: bool) {
        let order = reading_order(&self.matches);
        if order.is_empty() {
            return;
        }
        let last = order.len() - 1;
        let now = self.chosen.and_then(|c| order.iter().position(|m| *m == c));
        let next = match (now, back) {
            (None, false) => 0,
            (None, true) => last,
            (Some(i), false) => (i + 1) % order.len(),
            (Some(i), true) => i.checked_sub(1).unwrap_or(last),
        };
        self.chosen = Some(order[next]);
        let old = self.matches.clone();
        self.redraw(input, &old, true);
    }

    fn redraw(&mut self, input: &Input, old: &[Match], all: bool) {
        let mut gone: Vec<Rect> = old
            .iter()
            .filter(|m| all || !self.matches.contains(m))
            .map(|m| outline(&m.rect))
            .collect();
        let hides_more = self.covered(&self.home) > self.covered(&self.away);
        let bar = if self.config.avoid && hides_more { self.away } else { self.home };
        if bar != self.bar {
            gone.push(self.bar.grow(self.config.border));
            self.bar = bar;
        }
        let panel = self.place_panel();
        if panel != self.panel {
            if !self.panel.is_empty() {
                gone.push(self.panel.grow(self.panel_edge()));
            }
            self.panel = panel;
        }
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
        self.draw_list();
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
            if self.transparent {
                self.canvas.bgrx[span].fill(0);
            } else {
                self.canvas.bgrx[span.clone()].copy_from_slice(&self.frame.bgrx[span]);
            }
        }
    }

    fn draw_match(&mut self, m: &Match) {
        let area = self.mark(&outline(&m.rect));
        if area.is_empty() {
            return;
        }
        let accent = self.style.accent;
        let kind = match self.chosen {
            Some(chosen) if chosen == *m => Some(Mark::Fill),
            _ if m.near => self.config.near,
            Some(_) if self.config.exact == Mark::Fill => Some(Mark::Outline),
            _ => Some(self.config.exact),
        };
        let r = area;
        let base = Rect::new(r.x, r.bottom() - 2, r.w, 2);
        let sides = [
            Rect::new(r.x, r.y, r.w, 1),
            Rect::new(r.x, r.bottom() - 1, r.w, 1),
            Rect::new(r.x, r.y, 1, r.h),
            Rect::new(r.right() - 1, r.y, 1, r.h),
        ];
        match kind {
            None => {}
            Some(Mark::Outline) => sides.iter().for_each(|s| self.canvas.fill(s, accent)),
            Some(Mark::Underline) => self.canvas.fill(&base.intersect(&r), accent),
            Some(Mark::Fill) => self.fill_match(area),
        }
    }

    fn ink_on_accent(&self) -> [u8; 3] {
        let Style { background, foreground, accent, .. } = self.style;
        let far = |c: &[u8; 3]| (rgb_luma(*c) - rgb_luma(accent)).abs();
        if far(&background) >= far(&foreground) { background } else { foreground }
    }

    fn fill_match(&mut self, area: Rect) {
        let accent = self.style.accent;
        if self.transparent {
            let a = 0x5cu16;
            let px = [
                ((accent[2] as u16 * a) / 255) as u8,
                ((accent[1] as u16 * a) / 255) as u8,
                ((accent[0] as u16 * a) / 255) as u8,
                a as u8,
            ];
            for y in area.y..area.bottom() {
                let span = self.span(y, &area);
                for dst in self.canvas.bgrx[span].as_chunks_mut::<4>().0 {
                    *dst = px;
                }
            }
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
        let [r, g, b] = self.ink_on_accent();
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
        self.mark(&bar.grow(self.config.border));
        self.canvas.fill(&bar.grow(self.config.border), border);
        self.canvas.fill(&bar, background);
        let pad = self.font_height / 2;
        let blank = input.text().trim().is_empty();
        let known = !self.matches.is_empty() || (self.finished && self.notices.is_empty());
        let mut right = self.notices.clone();
        right.extend(self.pattern.map(|_| ".*".to_string()));
        if self.config.count && !blank && known && self.pattern != Some(false) {
            let total = self.matches.len();
            let at = self.chosen.and_then(|c| {
                reading_order(&self.matches).iter().position(|m| *m == c)
            });
            right.push(at.map_or(total.to_string(), |i| format!("{}/{total}", i + 1)));
        }
        let mut room = Rect::new(bar.x + pad, bar.y, bar.w - 2 * pad, bar.h).intersect(&bar);
        if !right.is_empty() {
            let raster = self.text.raster_line(&right.join("  "), 0, self.size, bar.h);
            let width = raster.width.min(room.w * 2 / 3);
            let side = Rect::new(room.right() - width, room.y, width, room.h);
            self.canvas.blend(&raster, side.x, bar.y, foreground, &side);
            room.w = (room.w - width - self.font_height).max(0);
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

    fn with(change: &[(&str, &str)]) -> Scene {
        let mut config = Config::default();
        for (key, value) in [("position", "top-right"), ("border", "1"), ("gap", "12")]
            .iter()
            .chain(change)
        {
            config.set(key, value).unwrap();
        }
        let frame = Arc::new(Frame::filled(800, 600, [200; 3]));
        let text = TextRenderer::new(&config.fonts);
        let monitor = frame.bounds();
        Scene::new(frame, monitor, text, config, Style::default(), 96.0)
    }

    fn scene() -> Scene {
        with(&[])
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
    fn the_bar_shows_when_patterns_are_on() {
        let mut s = scene();
        let bar = s.bar();
        let mut look = |pattern| {
            s.set_pattern(pattern);
            s.update(&typed("ab"), vec![hit(100, 100, false)]);
            let row = |y| s.span(y, &bar);
            (bar.y..bar.bottom()).flat_map(|y| s.canvas.bgrx[row(y)].to_vec()).collect::<Vec<u8>>()
        };
        let [off, on, unfinished] = [None, Some(true), Some(false)].map(&mut look);
        assert!(off != on && on != unfinished && off != unfinished);
        assert!(look(None) == off);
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
    fn every_position_stays_on_its_monitor() {
        let monitor = Rect::new(1000, 200, 900, 700);
        for edge in ["top", "bottom"] {
            for side in ["", "-left", "-center", "-right"] {
                let mut c = Config { border: 2, gap: 10, offset: 5, ..Config::default() };
                c.set("position", &format!("{edge}{side}")).unwrap();
                let bar = place(&c, &monitor, 20, c.bottom).grow(2);
                assert_eq!(bar.intersect(&monitor), bar, "{edge}{side}");
                let y = if c.bottom { 900 - 5 - 24 } else { 205 };
                assert_eq!((bar.y, bar.h), (y, 24));
                assert_eq!(bar.w, if side.is_empty() { 880 } else { 504 });
            }
        }
    }

    #[test]
    fn bar_steps_aside_only_when_it_hides_a_match() {
        let mut s = scene();
        let home = s.bar;
        let under = hit(home.x + 40, home.y, false);
        s.update(&typed("ab"), vec![under]);
        assert!(s.bar.y > 500);
        assert_eq!(pixel(&s, under.rect.x + 30, under.rect.y + 10), Style::default().accent);
        s.update(&typed("abc"), vec![hit(100, 300, false)]);
        assert_eq!(s.bar, home);
        assert_eq!(pixel(&s, home.x + 40, 580), [200; 3]);
        let mut s = with(&[("avoid", "no")]);
        s.update(&typed("ab"), vec![under]);
        assert_eq!(s.bar, home);
    }

    #[test]
    fn choosing_walks_in_reading_order_and_wraps() {
        let mut s = scene();
        let found = [
            hit(300, 303, false),
            hit(100, 200, true),
            hit(400, 100, false),
            hit(100, 300, false),
        ];
        let input = typed("ab");
        s.update(&input, found.to_vec());
        assert_eq!(s.chosen(), None);
        let mut walk = |back| {
            s.choose(&input, back);
            s.chosen().unwrap()
        };
        let order = [found[2], found[3], found[0], found[1], found[2]].map(|m| m.rect);
        assert_eq!([false; 5].map(&mut walk), order);
        assert_eq!(walk(true), found[1].rect);
    }

    #[test]
    fn only_the_chosen_match_is_filled() {
        let accent = Style::default().accent;
        let (a, b) = (hit(100, 100, false), hit(300, 100, false));
        let mut s = scene();
        let input = typed("ab");
        s.update(&input, vec![a, b]);
        s.choose(&input, false);
        assert_eq!(pixel(&s, 130, 110), accent);
        assert_eq!(pixel(&s, 330, 110), [200; 3]);
        assert_eq!(pixel(&s, 298, 110), accent);
        s.update(&input, vec![a, b, hit(500, 100, false)]);
        assert_eq!(s.chosen(), Some(a.rect));
        s.update(&typed("abc"), vec![b]);
        assert_eq!(s.chosen(), None);
        assert_eq!(pixel(&s, 330, 110), accent);
        assert_eq!(pixel(&s, 130, 110), [200; 3]);
    }

    #[test]
    fn choosing_without_matches_does_nothing() {
        let mut s = scene();
        s.choose(&typed("ab"), false);
        assert_eq!(s.chosen(), None);
    }

    #[test]
    fn marks_can_be_chosen() {
        let mut s = with(&[("match", "underline"), ("near", "off")]);
        s.update(&typed("ab"), vec![hit(100, 100, false), hit(300, 100, true)]);
        assert_eq!(s.matches.len(), 1);
        assert_eq!(pixel(&s, 130, 120), Style::default().accent);
        assert_eq!(pixel(&s, 130, 110), [200; 3]);
        assert_eq!(pixel(&s, 298, 110), [200; 3]);
    }

    #[test]
    fn other_scripts_find_their_own_font() {
        let mut text = TextRenderer::new(&Config::default().fonts);
        for word in ["Привет", "مرحبا", "你好", "a ب я"] {
            assert!(text.raster(word, 16.0).alpha.iter().any(|a| *a > 100), "{word}");
        }
    }

    #[test]
    fn the_list_opens_next_to_the_bar_and_leaves_nothing_behind() {
        for place in ["top", "bottom-right"] {
            let mut s = with(&[("position", place), ("avoid", "no")]);
            let input = typed("ab");
            let under = hit(s.bar.x + 30, if place == "top" { 30 } else { 530 }, false);
            s.update(&input, vec![under]);
            let before = s.pixels().bgrx.clone();
            let rows = (0..20).map(|i| (format!("window {i}"), i + 1)).collect();
            s.set_list(Some(List { rows, chosen: 15, status: Some("reading".into()) }));
            s.update(&input, vec![under]);
            let panel = s.panel();
            assert_eq!(panel.h, 13 * s.bar.h);
            assert!(panel.intersect(&s.bar).is_empty());
            let last = panel.y + 11 * s.bar.h + 1;
            assert_eq!(pixel(&s, panel.x + 1, last), Style::default().accent);
            assert_eq!(pixel(&s, panel.x + 1, panel.y + 1), Style::default().background);
            s.set_list(None);
            s.update(&input, vec![under]);
            assert!(s.panel().is_empty());
            assert!(s.pixels().bgrx == before);
        }
    }

    #[test]
    fn tiny_screen_does_not_panic() {
        let frame = Arc::new(Frame::filled(30, 20, [0; 3]));
        let config = Config { border: 3, gap: 40, offset: 90, ..Config::default() };
        let text = TextRenderer::new(&config.fonts);
        let mut s = Scene::new(frame, Rect::new(0, 0, 30, 20), text, config, Style::default(), 96.0);
        s.add_notice("problem".into());
        s.update(&typed("abc"), vec![hit(-5, 10, false), hit(500, 500, false)]);
    }

    #[test]
    fn transparent_scene_keeps_outside_pixels_clear_and_bar_opaque() {
        let frame = Arc::new(Frame::filled(800, 600, [200; 3]));
        let mut config = Config::default();
        config.set("position", "top-right").unwrap();
        config.set("border", "1").unwrap();
        let text = TextRenderer::new(&config.fonts);
        let mut s = Scene::new_transparent(frame, Rect::new(0, 0, 800, 600), text, config, Style::default(), 96.0);
        let px = |s: &Scene, x: i32, y: i32| {
            let i = (y as usize * s.pixels().width as usize + x as usize) * 4;
            [s.pixels().bgrx[i], s.pixels().bgrx[i + 1], s.pixels().bgrx[i + 2], s.pixels().bgrx[i + 3]]
        };
        assert_eq!(px(&s, 400, 300), [0, 0, 0, 0]);
        assert_eq!(px(&s, s.bar.x + 2, s.bar.y + 2)[3], 255);
        s.update(&typed("ab"), vec![hit(100, 100, false)]);
        // Match border is opaque accent, interior is translucent premultiplied accent
        assert_eq!(px(&s, 98, 110)[3], 255);
        assert_eq!(px(&s, 130, 110)[3], 0x5c);
        // Removing match clears it back to transparent
        s.update(&typed("abc"), vec![]);
        assert_eq!(px(&s, 98, 110), [0, 0, 0, 0]);
        assert_eq!(px(&s, 130, 110), [0, 0, 0, 0]);
    }

    #[test]
    fn reset_frame_reuses_scene_and_clears_matches() {
        let frame = Arc::new(Frame::filled(800, 600, [200; 3]));
        let mut config = Config::default();
        config.set("position", "top-right").unwrap();
        let text = TextRenderer::new(&config.fonts);
        let mut s = Scene::new_transparent(frame, Rect::new(0, 0, 800, 600), text, config, Style::default(), 96.0);
        s.update(&typed("ab"), vec![hit(100, 100, false)]);
        let next = Arc::new(Frame::filled(800, 600, [40; 3]));
        s.reset_frame(next, Rect::new(0, 0, 800, 600), 96.0);
        assert!(s.chosen().is_none());
        assert!(s.matches.is_empty());
        let i = (110 * 800 + 130) * 4;
        assert_eq!(&s.pixels().bgrx[i..i + 4], &[0, 0, 0, 0]);
    }
}
