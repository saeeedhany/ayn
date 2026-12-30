mod common;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use common::screen;
use glint::matcher::find;
use glint::reader::{ReadEvent, ReaderConfig, read_all};
use glint::tess::{Engine, EngineError};
use glint::{Frame, Line};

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
    ReaderConfig { workers: 4, ..Default::default() }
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
    let mut engine = Engine::new(None, "eng").unwrap();
    assert_eq!(engine.read(&[], 0, 0).err(), Some(EngineError::BadImage));
    assert!(engine.read(&vec![255; 90_000], 300, 300).unwrap().lines.is_empty());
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
