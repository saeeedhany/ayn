use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::Path;

use crate::overlay::OverlayError;

const MAX_ABSTRACT_LEN: usize = 107;

pub fn socket_path(runtime_dir: Option<&str>, display: &str) -> String {
    if Path::new(display).is_absolute() {
        display.to_string()
    } else if let Some(dir) = runtime_dir.filter(|d| !d.is_empty()) {
        format!("{}/{display}", dir.trim_end_matches('/'))
    } else {
        display.to_string()
    }
}

pub fn lock_name(runtime_dir: Option<&str>, display: &str) -> String {
    let full = socket_path(runtime_dir, display);
    let direct = format!("ayn-{full}");
    if direct.len() <= MAX_ABSTRACT_LEN {
        direct
    } else {
        // Deterministic 64-bit FNV-1a hash keeps long paths within sun_path limit.
        let mut hash: u64 = 0xcbf29ce484222325;
        for b in full.as_bytes() {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        format!("ayn-{hash:016x}")
    }
}

pub struct InstanceLock {
    _listener: UnixListener,
}

impl InstanceLock {
    pub fn acquire(runtime_dir: Option<&str>, display: &str) -> Result<Self, OverlayError> {
        let name = lock_name(runtime_dir, display);
        let addr = SocketAddr::from_abstract_name(name.as_bytes())
            .map_err(|e| OverlayError::Wayland(e.to_string()))?;
        match UnixListener::bind_addr(&addr) {
            Ok(listener) => Ok(Self { _listener: listener }),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Err(OverlayError::AlreadyOpen),
            Err(e) => Err(OverlayError::Wayland(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn instance_lock_rejects_second_and_releases_on_drop() {
        let dir = format!("/run/user/ayn-test-{}-{}", std::process::id(), Instant::now().elapsed().as_nanos());
        let first = InstanceLock::acquire(Some(&dir), "wayland-1").unwrap();
        assert!(matches!(InstanceLock::acquire(Some(&dir), "wayland-1"), Err(OverlayError::AlreadyOpen)));
        drop(first);
        assert!(InstanceLock::acquire(Some(&dir), "wayland-1").is_ok());
    }

    #[test]
    fn different_runtime_dirs_with_same_display_do_not_conflict() {
        let id = format!("{}-{}", std::process::id(), Instant::now().elapsed().as_nanos());
        let a = format!("/tmp/ayn-rt-a-{id}");
        let b = format!("/tmp/ayn-rt-b-{id}");
        let first = InstanceLock::acquire(Some(&a), "wayland-1").unwrap();
        let second = InstanceLock::acquire(Some(&b), "wayland-1").unwrap();
        assert_ne!(lock_name(Some(&a), "wayland-1"), lock_name(Some(&b), "wayland-1"));
        drop((first, second));
    }

    #[test]
    fn long_runtime_dir_hashes_within_sun_path_limit() {
        let long_a = format!("/tmp/{}-a", "x".repeat(120));
        let long_b = format!("/tmp/{}-b", "x".repeat(120));
        let name_a = lock_name(Some(&long_a), "wayland-1");
        let name_b = lock_name(Some(&long_b), "wayland-1");
        assert!(name_a.len() <= MAX_ABSTRACT_LEN);
        assert_ne!(name_a, name_b);
        let _lock = InstanceLock::acquire(Some(&long_a), "wayland-1").unwrap();
        assert!(matches!(InstanceLock::acquire(Some(&long_a), "wayland-1"), Err(OverlayError::AlreadyOpen)));
    }
}
