mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use glint::reader::{ReadEvent, ReaderConfig, read_all};

#[test]
fn reading_writes_no_files_and_opens_no_network() {
    let frame = common::screen(&[("harbor", 18.0, 300, 500)], false);
    let stop = Arc::new(AtomicBool::new(false));
    let network = || {
        ["tcp", "tcp6", "udp", "udp6"].map(|n| {
            let table = fs::read_to_string(format!("/proc/self/net/{n}")).unwrap_or_default();
            let inodes = table.lines().skip(1).filter_map(|l| l.split_whitespace().nth(9));
            inodes.map(|i| format!("socket:[{i}]")).collect::<Vec<_>>()
        })
    };
    let mut seen = 0;
    for event in read_all(Arc::new(frame), 0, ReaderConfig::default(), stop) {
        for entry in fs::read_dir("/proc/self/fd").unwrap().flatten() {
            let fd = entry.file_name().into_string().unwrap();
            let Ok(target) = fs::read_link(entry.path()) else { continue };
            let target = target.to_string_lossy().into_owned();
            assert!(!network().concat().contains(&target), "{target}");
            let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap_or_default();
            let flags = info.lines().find_map(|l| l.strip_prefix("flags:"));
            let writable = flags.is_some_and(|f| !f.trim().ends_with('0'));
            let harmless = ["/dev/", "pipe:", "socket:", "anon_inode:", "/proc/"];
            let inherited = fd.parse::<u32>().unwrap() <= 2;
            let ok = inherited || !writable || harmless.iter().any(|h| target.starts_with(h));
            assert!(ok, "{target}");
            seen += 1;
        }
        if matches!(event, ReadEvent::Done) {
            break;
        }
    }
    assert!(seen > 0);
}
