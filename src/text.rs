use cosmic_text::{
    Attrs, Buffer, Color, Cursor, Family, FontSystem, Hinting, Metrics, Shaping, SwashCache, fontdb,
};

use crate::style::font_file;
use crate::{Frame, Rect};

const ARABIC_SCALE: f32 = 0.92;

pub struct Raster {
    pub width: i32,
    pub height: i32,
    pub caret: i32,
    pub alpha: Vec<u8>,
}

impl Drop for Raster {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.alpha);
    }
}

pub struct TextRenderer {
    fonts: FontSystem,
    cache: SwashCache,
    main: String,
    arabic: String,
    arabic_scale: f32,
}

fn is_arabic(c: char) -> bool {
    matches!(c, '\u{0600}'..='\u{08FF}' | '\u{FB50}'..='\u{FEFF}')
}

impl TextRenderer {
    pub fn new(main: &str, arabic: &str) -> Self {
        let mut db = fontdb::Database::new();
        let mut load = |name: &str| {
            let before = db.len();
            if let Some(file) = font_file(name) {
                let _ = db.load_font_file(file);
            }
            let face = db.faces().nth(before);
            face.map_or(String::new(), |f| f.families[0].0.clone())
        };
        let (main, arabic) = (load(main), load(arabic));
        load("monospace");
        if db.is_empty() {
            db.load_system_fonts();
        }
        Self {
            fonts: FontSystem::new_with_locale_and_db("en-US".into(), db),
            cache: SwashCache::new(),
            main,
            arabic,
            arabic_scale: 1.0,
        }
    }

    pub fn like_dmenu() -> Self {
        let renderer = Self::new("0xProto Nerd Font", "Kawkab Mono");
        Self { arabic_scale: ARABIC_SCALE, ..renderer }
    }

    fn layout(&mut self, text: &str, size: f32, line: f32) -> Buffer {
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, line));
        if !text.contains(is_arabic) {
            buffer.set_hinting(Hinting::Enabled);
        }
        buffer.set_size(None, None);
        let plain = Attrs::new().family(Family::Name(&self.main));
        let small = Metrics::new(size * self.arabic_scale, line);
        let arabic = Attrs::new().family(Family::Name(&self.arabic)).metrics(small);
        let mut spans: Vec<(&str, bool)> = Vec::new();
        let mut start = 0;
        for (i, c) in text.char_indices() {
            let same = |last: char| is_arabic(last) == is_arabic(c);
            if text[..i].chars().next_back().is_some_and(|last| !same(last)) {
                spans.push((&text[start..i], !is_arabic(c)));
                start = i;
            }
        }
        spans.push((&text[start..], text.chars().next_back().is_some_and(is_arabic)));
        let spans = spans.into_iter().map(|(s, a)| (s, if a { &arabic } else { &plain }.clone()));
        buffer.set_rich_text(spans, &plain, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
    }

    pub fn font_height(&mut self, size: f32) -> i32 {
        let mut buffer = self.layout("x", size, size * 1.4);
        let line = buffer.line_layout(&mut self.fonts, 0).and_then(|l| l.first());
        line.map_or(size as i32, |l| l.max_ascent.ceil() as i32 + l.max_descent.ceil() as i32)
    }

    pub fn raster(&mut self, text: &str, size: f32) -> Raster {
        self.raster_line(text, 0, size, (size * 1.4).ceil() as i32)
    }

    pub fn raster_line(&mut self, text: &str, cursor: usize, size: f32, height: i32) -> Raster {
        let mut buffer = self.layout(text, size, height as f32);
        let width = buffer.layout_runs().fold(0.0f32, |w, r| w.max(r.line_w)).ceil() as i32;
        let caret = buffer.cursor_position(&Cursor::new(0, cursor)).map_or(0.0, |c| c.0);
        let mut alpha = vec![0u8; (width * height) as usize];
        let white = Color::rgb(255, 255, 255);
        buffer.draw(&mut self.fonts, &mut self.cache, white, |x, y, w, h, c| {
            for py in y.max(0)..(y + h as i32).min(height) {
                for px in x.max(0)..(x + w as i32).min(width) {
                    let a = &mut alpha[(py * width + px) as usize];
                    *a = (*a).max(c.a());
                }
            }
        });
        Raster { width, height, caret: caret.round() as i32, alpha }
    }
}

impl Frame {
    pub fn blend(&mut self, raster: &Raster, x: i32, y: i32, rgb: [u8; 3], clip: &Rect) {
        let bgr = [rgb[2], rgb[1], rgb[0]];
        let place = Rect::new(x, y, raster.width, raster.height);
        let area = place.intersect(clip).intersect(&self.bounds());
        for py in area.y..area.bottom() {
            for px in area.x..area.right() {
                let a = raster.alpha[((py - y) * raster.width + px - x) as usize];
                if a > 0 {
                    let i = (py as usize * self.width as usize + px as usize) * 4;
                    mix(&mut self.bgrx[i..i + 3], bgr, a as f32 / 255.0);
                }
            }
        }
    }

    pub fn fill(&mut self, area: &Rect, rgb: [u8; 3]) {
        let area = area.intersect(&self.bounds());
        for y in area.y..area.bottom() {
            let start = y as usize * self.width as usize;
            let row = start + area.x as usize..start + area.right() as usize;
            for px in self.bgrx[row.start * 4..row.end * 4].as_chunks_mut::<4>().0 {
                *px = [rgb[2], rgb[1], rgb[0], 255];
            }
        }
    }
}

pub fn mix(dst: &mut [u8], src: [u8; 3], a: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d = (*d as f32 + (s as f32 - *d as f32) * a + 0.5) as u8;
    }
}
