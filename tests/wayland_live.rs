#![cfg(feature = "wayland")]

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ayn::capture::wayland::capture_first;
use ayn::clipboard::HOLD_WAYLAND;
use ayn::overlay::has_wayland_display;

#[test]
fn captures_live_wayland_output_when_present() {
    if !has_wayland_display() {
        eprintln!("skipping: WAYLAND_DISPLAY is not set");
        return;
    }
    let frame = capture_first().expect("Wayland capture should succeed");
    assert!(frame.width > 0 && frame.height > 0);
    assert_eq!(frame.bgrx.len(), (frame.width as usize) * (frame.height as usize) * 4);
    assert!(frame.bgrx.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
}

#[test]
#[ignore = "temporarily replaces the Wayland clipboard"]
fn wayland_clipboard_helper_serves_and_exits_on_replace() {
    if !has_wayland_display() {
        return;
    }
    let marker = format!("ayn-wl-test-{}", std::process::id());
    let mut child = Command::new(env!("CARGO_BIN_EXE_ayn"))
        .arg(HOLD_WAYLAND)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(marker.as_bytes()).unwrap();
    let mut ready = [0u8; 1];
    child.stdout.take().unwrap().read_exact(&mut ready).unwrap();

    let pasted = Command::new("wl-paste")
        .arg("--no-newline")
        .output()
        .expect("wl-paste should run");
    assert!(pasted.status.success());
    assert_eq!(String::from_utf8_lossy(&pasted.stdout), marker);

    let replaced = Command::new("wl-copy")
        .arg("ayn-wl-replaced")
        .status()
        .expect("wl-copy should run");
    assert!(replaced.success());

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline, "clipboard helper did not exit after replacement");
        std::thread::sleep(Duration::from_millis(20));
    }
}
