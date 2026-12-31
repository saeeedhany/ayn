mod common;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use common::{renderer, screen};
use ayn::config::FontSpec;
use ayn::matcher::find;
use ayn::reader::{ReadEvent, ReaderConfig, read_all};
use ayn::tess::{Engine, EngineError};
use ayn::text::TextRenderer;
use ayn::{Frame, Line, Rect};

fn read(frame: Frame, cfg: ReaderConfig) -> (Vec<Line>, Vec<String>) {
    let (mut lines, mut missing) = (Vec::new(), Vec::new());
    for event in read_all(Arc::new(frame), 0, cfg, Arc::new(AtomicBool::new(false))) {
        match event {
            ReadEvent::Lines(l) => lines.extend(l),
            ReadEvent::MissingLanguage(l) => missing.push(l),
            _ => {}
        }
    }
    (lines, missing)
}

fn small() -> ReaderConfig {
    ReaderConfig { workers: 4, langs: vec!["eng".into(), "ara".into()], ..Default::default() }
}

#[test]
fn reads_english_with_close_boxes() {
    let frame = screen(&[("please commit this", 18.0, 300, 500)], false);
    let (lines, _) = read(frame, small());
    let m = find(&lines, "please");
    assert_eq!(m.len(), 1);
    assert!((m[0].rect.x - 300).abs() <= 4, "{m:?}");
    assert!(m[0].rect.y >= 500 && m[0].rect.bottom() <= 526, "{m:?}");
    assert_eq!(find(&lines, "commit").len(), 1);
}

fn ink(word: &str, size: f32) -> (i32, i32) {
    let frame = screen(&[(word, size, 10, 10)], false);
    let dark = frame.bgrx.chunks(4).enumerate().filter(|(_, p)| p[0] < 190);
    let columns: Vec<i32> = dark.map(|(i, _)| i as i32 % 1920 - 10).collect();
    (*columns.iter().min().unwrap(), *columns.iter().max().unwrap() + 1)
}

#[test]
fn marks_cover_whole_words() {
    let sentences = [
        "We reached the harbor just after sunrise. The market was",
        "Coffee near our small corner, then another long walk",
        "never render over their former letter for hours",
    ];
    let mut wrong = Vec::new();
    let mut checked = 0;
    for (row, sentence) in sentences.iter().enumerate() {
        for size in [13.0, 16.0, 19.0] {
            let words: Vec<&str> = sentence.split(' ').collect();
            let y = 300 + row as i32 * 40;
            let mut x = 85;
            let (mut items, mut edges) = (Vec::new(), Vec::new());
            for word in &words {
                let (left, right) = ink(word, size);
                items.push((*word, size, x - left, y));
                edges.push((x, x + right - left));
                x += right - left + (size * 0.3).round() as i32;
            }
            for dark in [false, true] {
                let (lines, _) = read(screen(&items, dark), small());
                for (word, (left, right)) in words.iter().zip(&edges) {
                    let near = |m: &&ayn::Match| (m.rect.right() - right).abs() < 20;
                    let found = find(&lines, word);
                    let Some(m) = found.iter().filter(|m| !m.near).find(near) else { continue };
                    checked += 1;
                    let (start, end) = (m.rect.x - left, m.rect.right() - right);
                    if start.abs() > 1 || end.abs() > 1 || m.rect.h > size as i32 * 3 / 2 {
                        wrong.push(format!("{word} {size} start {start} end {end} h {}", m.rect.h));
                    }
                }
            }
        }
    }
    assert!(checked > 120, "only {checked} words were read");
    assert!(wrong.is_empty(), "{} of {checked}: {wrong:#?}", wrong.len());
}

#[test]
fn marks_reach_the_last_letter() {
    let text = "We reached the harbor just after sunrise. The market was";
    let mut wrong = Vec::new();
    for size in [13.0, 16.0, 19.0] {
        let end = ink("We reached the harbor", size).1;
        for x in 80..88 {
            let (lines, _) = read(screen(&[(text, size, x, 500)], false), small());
            let m = find(&lines, "harbor");
            assert_eq!(m.len(), 1, "{size} at {x}");
            let off = m[0].rect.right() - x - end;
            if !(-1..=2).contains(&off) || m[0].rect.h > size as i32 * 3 / 2 {
                wrong.push((size, x, off, m[0].rect.h));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn reads_arabic() {
    let frame = screen(&[("مرحبا بالعالم", 24.0, 300, 500)], false);
    let (lines, _) = read(frame, small());
    assert_eq!(find(&lines, "مرحبا").len(), 1, "{lines:?}");
}

#[test]
fn finds_words_on_every_strip_once() {
    let items: Vec<_> = (0..35).map(|i| ("window harbor", 16.0, 200, 5 + i * 30)).collect();
    for dark in [false, true] {
        let (lines, _) = read(screen(&items, dark), small());
        assert_eq!(find(&lines, "harbor").len(), 35, "dark {dark}");
    }
}

#[test]
fn finds_large_heading() {
    let (lines, _) = read(screen(&[("Mountain", 150.0, 200, 300)], false), small());
    assert_eq!(find(&lines, "mountain").len(), 1);
}

fn buttons(word: &str) -> (Frame, Vec<Rect>) {
    let colors = [
        ([112, 184, 255], [255; 3]),
        ([245, 196, 124], [255; 3]),
        ([255; 3], [184; 3]),
        ([23, 17, 13], [114, 100, 90]),
        ([225, 241, 246], [184, 196, 201]),
    ];
    let mut frame = Frame::filled(1920, 1080, [255; 3]);
    let raster = renderer().raster(word, 15.0);
    let mut places = Vec::new();
    for (i, (back, ink)) in colors.into_iter().enumerate() {
        let at = Rect::new(120 + 260 * i as i32, 300 + 90 * i as i32, raster.width, raster.height);
        frame.fill(&Rect::new(at.x - 18, at.y - 10, at.w + 36, at.h + 20), back);
        let all = frame.bounds();
        frame.blend(&raster, at.x, at.y, ink, &all);
        places.push(at);
    }
    (frame, places)
}

#[test]
fn reads_pale_text_on_colored_buttons() {
    for word in ["Download", "مدينة"] {
        let (frame, places) = buttons(word);
        let (lines, _) = read(frame, small());
        let found = find(&lines, word);
        let hits = |at: &&Rect| {
            found.iter().filter(|m| !m.near && at.grow(3).intersect(&m.rect) == m.rect).count() == 1
        };
        assert_eq!(places.iter().filter(hits).count(), places.len(), "{word} {found:?}");
        assert_eq!(found.len(), places.len(), "{word}");
    }
}

#[test]
fn reads_light_text_in_tight_badges() {
    let words = ["passing", "Closed", "commit", "license"];
    let colors = [[54, 134, 35], [246, 111, 31], [51, 54, 218], [85, 85, 85]];
    let mut text = TextRenderer::new(&[FontSpec {
        pattern: "Noto Sans".into(),
        points: None,
        embolden: false,
    }]);
    let mut frame = Frame::filled(1000, 300, [23, 17, 13]);
    let mut places = Vec::new();
    for (i, back) in colors.iter().enumerate() {
        for (j, word) in words.iter().enumerate() {
            let raster = text.raster(word, 12.0);
            let at = Rect::new(41 + 230 * j as i32, 30 + 61 * i as i32, raster.width, raster.height);
            frame.fill(&at.grow(1), *back);
            let all = frame.bounds();
            frame.blend(&raster, at.x, at.y, [255; 3], &all);
            places.push((word, at));
        }
    }
    let (lines, _) = read(frame, small());
    for (word, at) in places {
        let hits = find(&lines, word)
            .iter()
            .filter(|m| !m.near && at.grow(3).intersect(&m.rect) == m.rect)
            .count();
        assert_eq!(hits, 1, "{word} {at:?}");
    }
}

#[test]
fn blank_screen_finishes() {
    let (lines, _) = read(Frame::filled(1920, 1080, [9, 9, 9]), small());
    assert!(lines.is_empty());
}

#[test]
fn stop_ends_early() {
    let frame = Arc::new(screen(&[("harbor", 16.0, 200, 500)], false));
    let events: Vec<_> =
        read_all(frame, 0, small(), Arc::new(AtomicBool::new(true))).into_iter().collect();
    assert!(matches!(events[..], [ReadEvent::Done]));
}

#[test]
fn missing_arabic_still_reads_english() {
    let cfg = ReaderConfig { langs: vec!["eng".into(), "zzz".into()], ..small() };
    let (lines, missing) = read(screen(&[("harbor", 18.0, 200, 500)], false), cfg);
    assert_eq!(missing, ["zzz"]);
    assert_eq!(find(&lines, "harbor").len(), 1);
}

#[test]
fn engine_reports_problems_and_recovers() {
    let missing = Engine::new(None, "zzz").err();
    assert_eq!(missing, Some(EngineError::MissingLanguage("zzz".into())));
    let stop = AtomicBool::new(false);
    let mut engine = Engine::new(None, "eng").unwrap();
    assert_eq!(engine.read(&[], 0, 0, &stop).err(), Some(EngineError::BadImage));
    assert!(engine.read(&vec![255; 90_000], 300, 300, &stop).unwrap().lines.is_empty());
}

#[test]
fn arabic_boxes_are_close() {
    let frame = screen(&[("مدينة", 17.0, 900, 500), ("طريق", 17.0, 800, 500)], false);
    let (lines, _) = read(frame, small());
    for (word, x) in [("مدينة", 900), ("طريق", 800)] {
        let m = find(&lines, word);
        assert_eq!(m.len(), 1, "{word}");
        assert!((m[0].rect.x - x).abs() <= 6, "{word} {m:?}");
    }
}

#[test]
fn dense_arabic_boxes_match_their_rows() {
    let items: Vec<_> = (0..32).map(|i| ("طريق مدينة صديق", 17.0, 300, 20 + i * 32)).collect();
    let (lines, _) = read(screen(&items, false), small());
    let found = find(&lines, "مدينة");
    assert_eq!(found.len(), 32);
    for (_, _, _, y) in items {
        let row = found.iter().any(|m| (m.rect.y + m.rect.h / 2 - (y + 12)).abs() <= 6);
        assert!(row, "row {y}");
    }
}

#[test]
fn broken_language_file_is_reported() {
    let dir = std::env::temp_dir().join(format!("ayn-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("eng.traineddata"), b"junk").unwrap();
    let cfg = ReaderConfig { data_dir: Some(dir.clone()), langs: vec!["eng".into()], ..small() };
    let frame = Arc::new(screen(&[("harbor", 18.0, 200, 500)], false));
    let events = read_all(frame, 0, cfg, Arc::new(AtomicBool::new(false)));
    let failed = events.into_iter().any(|e| matches!(e, ReadEvent::Failed));
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(failed);
}

#[test]
fn stopping_a_dense_read_is_quick() {
    let items: Vec<_> = (0..50)
        .flat_map(|i| [("مدرسة طريق مدينة صديق", 15.0, 40, i * 21), ("window harbor", 13.0, 900, i * 21)])
        .collect();
    let stop = Arc::new(AtomicBool::new(false));
    let events = read_all(Arc::new(screen(&items, false)), 0, small(), stop.clone());
    std::thread::sleep(std::time::Duration::from_millis(300));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let start = std::time::Instant::now();
    events.into_iter().for_each(drop);
    assert!(start.elapsed().as_millis() < 1000, "{:?}", start.elapsed());
}
