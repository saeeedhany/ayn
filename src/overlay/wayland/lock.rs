use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};

use crate::overlay::OverlayError;

pub struct InstanceLock {
    _listener: UnixListener,
}

impl InstanceLock {
    pub fn acquire(display: &str) -> Result<Self, OverlayError> {
        let name = format!("ayn-{display}");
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
        let name = format!("test-{}-{}", std::process::id(), Instant::now().elapsed().as_nanos());
        let first = InstanceLock::acquire(&name).unwrap();
        assert!(matches!(InstanceLock::acquire(&name), Err(OverlayError::AlreadyOpen)));
        drop(first);
        assert!(InstanceLock::acquire(&name).is_ok());
    }
}
