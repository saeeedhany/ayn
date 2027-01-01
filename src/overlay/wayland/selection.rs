use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use wayland_client::Connection;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1;
use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_offer_v1;
use zeroize::{Zeroize, Zeroizing};

use crate::clipboard;
use crate::{Frame, Rect};

pub const PASTE_TIMEOUT: i32 = 250;

pub enum OfferHandle {
    Ext { offer: ext_data_control_offer_v1::ExtDataControlOfferV1, mimes: Vec<String> },
    Wlr { offer: zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, mimes: Vec<String> },
}

impl OfferHandle {
    pub fn mimes(&self) -> &[String] {
        match self {
            Self::Ext { mimes, .. } | Self::Wlr { mimes, .. } => mimes,
        }
    }

    pub fn receive(&self, mime: String, fd: BorrowedFd<'_>) {
        match self {
            Self::Ext { offer, .. } => offer.receive(mime, fd),
            Self::Wlr { offer, .. } => offer.receive(mime, fd),
        }
    }

    pub fn destroy(self) {
        match self {
            Self::Ext { offer, .. } => offer.destroy(),
            Self::Wlr { offer, .. } => offer.destroy(),
        }
    }
}

pub fn make_pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0i32; 2];
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if rc != 0 {
        return None;
    }
    unsafe { Some((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

pub fn trim_incomplete_utf8(bytes: &[u8]) -> &[u8] {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes,
        Err(e) => {
            if e.error_len().is_none() {
                &bytes[..e.valid_up_to()]
            } else {
                bytes
            }
        }
    }
}

pub fn read_fd_with_timeout(fd: OwnedFd, timeout_ms: i32) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::new());
    let mut buf = [0u8; 1024];
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1) as u64);
    while out.len() < 1024 {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
        if left <= 0 {
            break;
        }
        let mut pfd = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut pfd, 1, left) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if ready == 0 {
            break;
        }
        let n = unsafe {
            libc::read(
                fd.as_raw_fd(),
                buf.as_mut_ptr().cast(),
                buf.len().min(1024 - out.len()),
            )
        };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n as usize]);
    }
    buf.zeroize();
    out
}

pub fn paste_from_offer(conn: &Connection, offer: Option<&OfferHandle>) -> Option<Zeroizing<String>> {
    let offer = offer?;
    let mime = clipboard::wayland::pick_mime(offer.mimes())?;
    let (read_fd, write_fd) = make_pipe()?;
    offer.receive(mime, write_fd.as_fd());
    drop(write_fd);
    let _ = conn.flush();
    let raw = read_fd_with_timeout(read_fd, PASTE_TIMEOUT);
    if raw.is_empty() {
        return None;
    }
    let clean = Zeroizing::new(clipboard::wayland::sanitize_paste(trim_incomplete_utf8(&raw)));
    (!clean.is_empty()).then_some(clean)
}

pub fn mask_rect(frame: &mut Frame, rect: Rect) {
    let area = rect.intersect(&frame.bounds());
    if area.is_empty() {
        return;
    }
    let stride = frame.width as usize * 4;
    for y in area.y as usize..area.bottom() as usize {
        let span = y * stride + area.x as usize * 4..y * stride + area.right() as usize * 4;
        for px in frame.bgrx[span].as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 255];
        }
    }
}

pub fn frame_changed(old: &Frame, new: &Frame, ignore: Rect) -> bool {
    if old.width != new.width || old.height != new.height {
        return true;
    }
    let w = old.width as i32;
    let h = old.height as i32;
    if w <= 0 || h <= 0 {
        return false;
    }
    let step_x = (w / 64).max(1);
    let step_y = (h / 36).max(1);
    let mut diffs = 0usize;
    let mut y = step_y / 2;
    while y < h {
        let mut x = step_x / 2;
        while x < w {
            let inside_bar = x >= ignore.x && x < ignore.right() && y >= ignore.y && y < ignore.bottom();
            if !inside_bar {
                let i = (y as usize * old.width as usize + x as usize) * 4;
                if old.bgrx[i..i + 3] != new.bgrx[i..i + 3] {
                    diffs += 1;
                    if diffs >= 4 {
                        return true;
                    }
                }
            }
            x += step_x;
        }
        y += step_y;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_rect_blanks_only_the_bar() {
        let mut frame = Frame::filled(100, 60, [200, 150, 100]);
        mask_rect(&mut frame, Rect::new(0, 0, 100, 20));
        let px = |x: usize, y: usize| {
            let i = (y * 100 + x) * 4;
            [frame.bgrx[i], frame.bgrx[i + 1], frame.bgrx[i + 2], frame.bgrx[i + 3]]
        };
        assert_eq!(px(10, 5), [0, 0, 0, 255]);
        assert_eq!(px(99, 19), [0, 0, 0, 255]);
        assert_eq!(px(10, 20), [100, 150, 200, 255]);
        assert_eq!(px(50, 40), [100, 150, 200, 255]);
    }

    #[test]
    fn trims_incomplete_trailing_utf8_arabic_char() {
        let full = "مرحبا".as_bytes();
        // Drop the last byte of the final 2-byte Arabic letter
        let cut = &full[..full.len() - 1];
        assert_eq!(std::str::from_utf8(trim_incomplete_utf8(cut)).unwrap(), "مرحب");
    }

    #[test]
    fn frame_changed_ignores_bar_and_detects_real_change() {
        let a = Frame::filled(128, 72, [20, 20, 20]);
        let mut b = Frame::filled(128, 72, [20, 20, 20]);
        b.fill(&Rect::new(0, 0, 128, 20), [255, 255, 255]);
        assert!(!frame_changed(&a, &b, Rect::new(0, 0, 128, 20)));
        b.fill(&Rect::new(20, 30, 60, 30), [200, 100, 50]);
        assert!(frame_changed(&a, &b, Rect::new(0, 0, 128, 20)));
    }
}
