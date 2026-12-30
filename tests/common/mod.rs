#![allow(dead_code)]
use glint::Frame;
use glint::config::FontSpec;
use glint::text::TextRenderer;

pub fn screen(items: &[(&str, f32, i32, i32)], dark: bool) -> Frame {
    let (bg, fg) = if dark {
        ([30, 30, 46], [205, 214, 244])
    } else {
        ([255, 255, 255], [20, 20, 20])
    };
    let mut frame = Frame::filled(1920, 1080, bg);
    let fonts = ["Noto Sans", "Noto Sans Arabic"].map(|name| FontSpec {
        pattern: name.into(),
        points: None,
        embolden: false,
    });
    let mut text = TextRenderer::new(&fonts);
    for (string, size, x, y) in items {
        let raster = text.raster(string, *size);
        let all = frame.bounds();
        frame.blend(&raster, *x, *y, fg, &all);
    }
    frame
}
