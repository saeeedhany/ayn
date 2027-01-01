#[cfg(feature = "wayland")]
pub mod wayland;

use std::fmt;

#[cfg(feature = "x11")]
use x11rb::connection::Connection;
#[cfg(feature = "x11")]
use x11rb::errors::ReplyOrIdError;
#[cfg(feature = "x11")]
use x11rb::protocol::composite::ConnectionExt as _;
#[cfg(feature = "x11")]
use x11rb::protocol::shm::ConnectionExt as _;
#[cfg(feature = "x11")]
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder, Screen};

#[cfg(feature = "x11")]
use crate::Frame;
#[cfg(feature = "x11")]
use crate::shm::Shm;

#[derive(Debug)]
pub enum CaptureError {
    Unsupported,
    #[cfg(feature = "x11")]
    X11(ReplyOrIdError),
    #[cfg(feature = "wayland")]
    Wayland(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Unsupported => write!(f, "this display format is not supported"),
            #[cfg(feature = "x11")]
            Self::X11(e) => write!(f, "screen capture failed: {e}"),
            #[cfg(feature = "wayland")]
            Self::Wayland(e) => write!(f, "screen capture failed: {e}"),
        }
    }
}

impl std::error::Error for CaptureError {}

#[cfg(feature = "x11")]
impl<E: Into<ReplyOrIdError>> From<E> for CaptureError {
    fn from(e: E) -> Self {
        Self::X11(e.into())
    }
}

#[cfg(feature = "x11")]
fn grab(
    conn: &impl Connection,
    from: u32,
    width: u16,
    height: u16,
) -> Result<Frame, CaptureError> {
    let mut shm = Shm::new(conn, width as usize * height as usize * 4)?;
    let format = ImageFormat::Z_PIXMAP.into();
    let taken = conn.shm_get_image(from, 0, 0, width, height, !0, format, shm.seg, 0)?.reply();
    let frame = taken.map(|_| Frame {
        width: width.into(),
        height: height.into(),
        bgrx: shm.bytes().to_vec(),
    });
    conn.shm_detach(shm.seg)?;
    Ok(frame?)
}

#[cfg(feature = "x11")]
pub fn capture_window(conn: &impl Connection, window: u32) -> Result<Frame, CaptureError> {
    let picture = conn.generate_id()?;
    conn.composite_name_window_pixmap(window, picture)?.check()?;
    let size = conn.get_geometry(picture)?.reply()?;
    let frame = if matches!(size.depth, 24 | 32) {
        grab(conn, picture, size.width, size.height)
    } else {
        Err(CaptureError::Unsupported)
    };
    conn.free_pixmap(picture)?;
    frame
}

#[cfg(feature = "x11")]
pub fn capture(conn: &impl Connection, screen: &Screen) -> Result<Frame, CaptureError> {
    let setup = conn.setup();
    let four_bytes = setup
        .pixmap_formats
        .iter()
        .any(|f| f.depth == screen.root_depth && f.bits_per_pixel == 32);
    let bgr = screen
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .any(|v| v.visual_id == screen.root_visual && v.blue_mask == 0xff);
    if !four_bytes || !bgr || setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err(CaptureError::Unsupported);
    }
    grab(conn, screen.root, screen.width_in_pixels, screen.height_in_pixels)
}
