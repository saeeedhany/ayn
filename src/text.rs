use cosmic_text::{
    Attrs, Buffer, Color, Cursor, Family, FontSystem, Hinting, Metrics, Shaping, Stretch, Style,
    SwashCache, Weight, fontdb,
};

use crate::config::FontSpec;
use crate::style::font_file;
use crate::{Frame, Rect};

const MAX_FONTS: usize = 16;
const HEAVY: u8 = 1;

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

struct Face {
    id: fontdb::ID,
    family: String,
    weight: Weight,
    style: Style,
    stretch: Stretch,
    scale: f32,
    embolden: bool,
}

impl Face {
    fn attrs(&self, size: f32, line: f32) -> Attrs<'_> {
        Attrs::new()
            .family(Family::Name(&self.family))
            .weight(self.weight)
            .style(self.style)
            .stretch(self.stretch)
            .metrics(Metrics::new(size * self.scale, line))
            .color(Color::rgb(if self.embolden { HEAVY } else { 0 }, 0, 0))
    }
}

pub struct TextRenderer {
    fonts: FontSystem,
    cache: SwashCache,
    faces: Vec<Face>,
    points: f32,
}

impl TextRenderer {
    pub fn new(specs: &[FontSpec]) -> Self {
        let points = specs.first().and_then(|s| s.points).unwrap_or(10.0);
        let db = fontdb::Database::new();
        let mut renderer = Self {
            fonts: FontSystem::new_with_locale_and_db("en-US".into(), db),
            cache: SwashCache::new(),
            faces: Vec::new(),
            points,
        };
        for spec in specs {
            let scale = spec.points.unwrap_or(points) / points;
            renderer.load(&spec.pattern, scale, spec.embolden);
        }
        if renderer.faces.is_empty() {
            renderer.load("monospace", 1.0, false);
        }
        renderer
    }

    pub fn has_fonts(&self) -> bool {
        !self.faces.is_empty()
    }

    pub fn points(&self) -> f32 {
        self.points
    }

    fn load(&mut self, pattern: &str, scale: f32, embolden: bool) -> Option<usize> {
        let (file, index) = font_file(pattern)?;
        let source = fontdb::Source::File(file.into());
        let ids = self.fonts.db_mut().load_font_source(source);
        let db = self.fonts.db();
        let info = ids
            .iter()
            .filter_map(|id| db.face(*id))
            .find(|f| f.index == index)
            .or_else(|| db.face(*ids.first()?))?;
        let face = Face {
            id: info.id,
            family: info.families.first()?.0.clone(),
            weight: info.weight,
            style: info.style,
            stretch: info.stretch,
            scale,
            embolden,
        };
        self.faces.push(face);
        Some(self.faces.len() - 1)
    }

    fn covers(&mut self, face: usize, c: char) -> bool {
        let Face { id, weight, .. } = self.faces[face];
        let font = self.fonts.get_font(id, weight);
        font.is_some_and(|f| f.as_swash().charmap().map(c) != 0)
    }

    fn face_for(&mut self, c: char, last: usize) -> usize {
        if !c.is_alphanumeric() && self.covers(last, c) {
            return last;
        }
        if let Some(face) = (0..self.faces.len()).find(|f| self.covers(*f, c)) {
            return face;
        }
        if self.faces.len() < MAX_FONTS && !c.is_whitespace() {
            let found = self.load(&format!("monospace:charset={:x}", c as u32), 1.0, false);
            if let Some(face) = found
                && self.covers(face, c)
            {
                return face;
            }
        }
        last
    }

    fn layout(&mut self, text: &str, size: f32, line: f32) -> Buffer {
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, line));
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut last = 0;
        for (i, c) in text.char_indices() {
            last = self.face_for(c, last);
            if spans.last().is_none_or(|s| s.1 != last) {
                spans.push((i, last));
            }
        }
        if spans.iter().all(|s| s.1 == 0) {
            buffer.set_hinting(Hinting::Enabled);
        }
        buffer.set_size(None, None);
        let ends = spans.iter().skip(1).map(|s| s.0).chain([text.len()]);
        let runs: Vec<_> = spans
            .iter()
            .zip(ends)
            .map(|((from, face), to)| (&text[*from..to], self.faces[*face].attrs(size, line)))
            .collect();
        let plain = self.faces[0].attrs(size, line);
        buffer.set_rich_text(runs, &plain, Shaping::Advanced, None);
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
        let mut heavy = Vec::new();
        buffer.draw(&mut self.fonts, &mut self.cache, Color::rgb(0, 0, 0), |x, y, w, h, c| {
            let into = if c.r() == HEAVY {
                heavy.resize(alpha.len(), 0);
                &mut heavy
            } else {
                &mut alpha
            };
            for py in y.max(0)..(y + h as i32).min(height) {
                for px in x.max(0)..(x + w as i32).min(width) {
                    let a = &mut into[(py * width + px) as usize];
                    *a = (*a).max(c.a());
                }
            }
        });
        if !heavy.is_empty() {
            thicken(&heavy, &mut alpha, width as usize, size / 24.0);
        }
        Raster { width, height, caret: caret.round() as i32, alpha }
    }
}

fn thicken(from: &[u8], into: &mut [u8], width: usize, by: f32) {
    let by = by.min(1.0);
    for i in 0..from.len() {
        let left = if i % width > 0 { from[i - 1] } else { 0 };
        let below = from.get(i + width).copied().unwrap_or(0);
        let a = from[i] as f32 + (left.max(below) as f32) * by;
        into[i] = into[i].max(a.min(255.0) as u8);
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
        if area.is_empty() {
            return;
        }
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
