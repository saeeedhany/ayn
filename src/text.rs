use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, fontdb,
};
use std::path::Path;

use crate::{Frame, Rect};

const FONTS: [&str; 2] = [
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
];

pub struct Raster {
    pub width: i32,
    pub height: i32,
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
}

impl Default for TextRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextRenderer {
    pub fn new() -> Self {
        let mut db = fontdb::Database::new();
        if FONTS.iter().all(|f| Path::new(f).exists()) {
            for font in FONTS {
                let _ = db.load_font_file(font);
            }
            db.set_sans_serif_family("Noto Sans");
        } else {
            db.load_system_fonts();
        }
        Self {
            fonts: FontSystem::new_with_locale_and_db("en-US".into(), db),
            cache: SwashCache::new(),
        }
    }

    pub fn raster(&mut self, text: &str, size: f32) -> Raster {
        let line = (size * 1.4).ceil();
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, line));
        buffer.set_size(None, None);
        let attrs = Attrs::new().family(Family::SansSerif);
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let width = buffer.layout_runs().fold(0.0f32, |w, r| w.max(r.line_w)).ceil() as i32;
        let height = line as i32 * buffer.layout_runs().count().max(1) as i32;
        let mut alpha = vec![0u8; (width * height) as usize];
        let white = Color::rgb(255, 255, 255);
        buffer.draw(&mut self.fonts, &mut self.cache, white, |x, y, w, h, c| {
            for py in y..y + h as i32 {
                for px in x..x + w as i32 {
                    if px >= 0 && py >= 0 && px < width && py < height {
                        let a = &mut alpha[(py * width + px) as usize];
                        *a = (*a).max(c.a());
                    }
                }
            }
        });
        Raster { width, height, alpha }
    }
}

impl Frame {
    pub fn blend(&mut self, raster: &Raster, x: i32, y: i32, rgb: [u8; 3], opacity: f32) {
        let clip = self.bounds();
        self.blend_clipped(raster, x, y, rgb, opacity, &clip);
    }

    pub fn blend_clipped(
        &mut self,
        raster: &Raster,
        x: i32,
        y: i32,
        rgb: [u8; 3],
        opacity: f32,
        clip: &Rect,
    ) {
        let clip = clip.intersect(&self.bounds());
        let bgr = [rgb[2], rgb[1], rgb[0]];
        for ry in 0..raster.height {
            let py = y + ry;
            if py < clip.y || py >= clip.bottom() {
                continue;
            }
            for rx in 0..raster.width {
                let px = x + rx;
                let a = raster.alpha[(ry * raster.width + rx) as usize];
                if a == 0 || px < clip.x || px >= clip.right() {
                    continue;
                }
                let a = a as f32 / 255.0 * opacity;
                let i = (py as usize * self.width as usize + px as usize) * 4;
                for (dst, src) in self.bgrx[i..i + 3].iter_mut().zip(bgr) {
                    *dst = (*dst as f32 + (src as f32 - *dst as f32) * a).round() as u8;
                }
            }
        }
    }
}
