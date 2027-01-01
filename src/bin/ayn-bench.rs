use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ayn::config::FontSpec;
use ayn::matcher::find;
use ayn::reader::{ReadEvent, ReaderConfig, read_all};
use ayn::text::TextRenderer;
use ayn::{Frame, Line, Rect};

const ENGLISH: &str = "commit branch window harbor silver garden python kernel \
    return struct import value search folder yellow market simple letter number \
    screen follow winter planet system button change update server client";
const ARABIC: &str = "مرحبا كتاب مدينة شمس قمر طريق سيارة حديقة مكتب صديق جديد كبير صغير \
    مدرسة رسالة";

type Placed = Vec<(String, Rect)>;
type Colors = ([u8; 3], [u8; 3]);

const LIGHT: Colors = ([255; 3], [40; 3]);
const DARK: Colors = ([30, 30, 46], [205, 214, 244]);
const PALE: Colors = ([112, 184, 255], [255; 3]);

fn fill(text: &mut TextRenderer, words: &str, size: f32, (bg, fg): Colors) -> (Frame, Placed) {
    let mut frame = Frame::filled(1920, 1080, bg);
    let mut placed = Vec::new();
    let words: Vec<&str> = words.split_whitespace().collect();
    let (mut x, mut y, mut n) = (40, 20, 0);
    while y < 1040 {
        let word = words[(n * 7 + n / words.len()) % words.len()];
        let raster = text.raster(word, size);
        let all = frame.bounds();
        frame.blend(&raster, x, y, fg, &all);
        placed.push((word.into(), Rect::new(x, y, raster.width, raster.height)));
        n += 1;
        x += raster.width + (size * 0.35) as i32;
        if n % 11 == 0 || x > 1700 {
            x = if x < 900 { 1000 } else { 40 };
            if x == 40 {
                y += (size * 1.9) as i32;
            }
        }
    }
    (frame, placed)
}

fn run(frame: Arc<Frame>, cfg: &ReaderConfig) -> (Duration, Duration, Vec<Line>) {
    let start = Instant::now();
    let (mut first, mut lines) = (None, Vec::new());
    let stop = Arc::new(AtomicBool::new(false));
    for event in read_all(frame, 540, cfg.clone(), stop) {
        if let ReadEvent::Lines(l) = event {
            first.get_or_insert_with(|| start.elapsed());
            lines.extend(l);
        }
    }
    (first.unwrap_or_default(), start.elapsed(), lines)
}

fn found(lines: &[Line], placed: &Placed) -> usize {
    placed
        .iter()
        .filter(|(word, at)| {
            find(lines, word)
                .iter()
                .any(|m| !m.near && 2 * m.rect.intersect(at).area() > m.rect.area())
        })
        .count()
}

fn capture_live() -> Result<Frame, Box<dyn Error>> {
    #[cfg(feature = "wayland")]
    if ayn::overlay::has_wayland_display() {
        return Ok(ayn::capture::wayland::capture_first()?);
    }
    #[cfg(feature = "x11")]
    if ayn::overlay::has_x11_display() {
        use x11rb::connection::Connection as _;
        let (conn, screen) = x11rb::connect(None)?;
        return Ok(ayn::capture::capture(&conn, &conn.setup().roots[screen])?);
    }
    Err("no supported display server found".into())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    let mut cfg = ReaderConfig { langs: vec!["eng".into(), "ara".into()], ..Default::default() };
    if let Some(v) = value("--workers") {
        cfg.workers = v.parse()?;
    }
    if let Some(v) = value("--strips") {
        cfg.strips = v.parse()?;
    }
    if let Some(v) = value("--scale") {
        cfg.scale = v.parse()?;
    }
    if let Some(v) = value("--langs") {
        cfg.langs = v.split('+').map(String::from).collect();
    }
    if let Some(v) = value("--data") {
        cfg.data_dir = Some(v.into());
    }
    if args.iter().any(|a| a == "--live") {
        let start = Instant::now();
        let frame = Arc::new(capture_live()?);
        println!("capture {} ms", start.elapsed().as_millis());
        if let Some(path) = value("--save-frame") {
            let head = format!("P6 {} {} 255\n", frame.width, frame.height).into_bytes();
            let body = frame.bgrx.chunks(4).flat_map(|p| [p[2], p[1], p[0]]);
            std::fs::write(path, head.into_iter().chain(body).collect::<Vec<u8>>())?;
        }
        for _ in 0..3 {
            let (first, total, lines) = run(frame.clone(), &cfg);
            let glyphs: usize = lines.iter().map(|l| l.glyphs.len()).sum();
            println!(
                "live first {} ms, total {} ms, {glyphs} letters",
                first.as_millis(),
                total.as_millis()
            );
        }
        return Ok(());
    }
    let fonts = ["Noto Sans", "Noto Sans Arabic"].map(|name| FontSpec {
        pattern: name.into(),
        points: None,
        embolden: false,
    });
    let mut text = TextRenderer::new(&fonts);
    let mixed = format!("{ENGLISH} {ARABIC}");
    let screens = [
        ("light 11", fill(&mut text, ENGLISH, 11.0, LIGHT)),
        ("light 13", fill(&mut text, ENGLISH, 13.0, LIGHT)),
        ("dark 15", fill(&mut text, ENGLISH, 15.0, DARK)),
        ("pale 15", fill(&mut text, ENGLISH, 15.0, PALE)),
        ("arabic 17", fill(&mut text, ARABIC, 17.0, LIGHT)),
        ("mixed 16", fill(&mut text, &mixed, 16.0, DARK)),
    ];
    for (name, (frame, placed)) in screens {
        let (first, total, lines) = run(Arc::new(frame), &cfg);
        if value("--show").is_some_and(|v| name.starts_with(v.as_str())) {
            for line in lines.iter().take(12) {
                let text: String = line
                    .glyphs
                    .iter()
                    .map(|g| format!("{}{}", if g.space_before { " " } else { "" }, g.text))
                    .collect();
                println!("{:?} {text}", line.rect);
            }
            println!("{:?}", &placed[..12]);
        }
        println!(
            "{name:10} first {:4} ms, total {:4} ms, found {:5.1}% of {}",
            first.as_millis(),
            total.as_millis(),
            100.0 * found(&lines, &placed) as f64 / placed.len() as f64,
            placed.len()
        );
    }
    Ok(())
}
