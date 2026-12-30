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
    let missing = Engine::new(None, "eng+zzz").err();
    assert_eq!(missing, Some(EngineError::MissingLanguage("zzz".into())));
    let mut engine = Engine::new(None, "eng").unwrap();
    assert_eq!(engine.read(&[], 0, 0).err(), Some(EngineError::BadImage));
    assert!(engine.read(&vec![255; 90_000], 300, 300).unwrap().is_empty());
}
