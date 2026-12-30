use std::fmt;

use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::{ImageFormat, ImageOrder, Screen};

use crate::Frame;
use crate::shm::Shm;

#[derive(Debug)]
pub enum CaptureError {
    Unsupported,
    X11(ReplyOrIdError),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Unsupported => write!(f, "this display format is not supported"),
            Self::X11(e) => write!(f, "screen capture failed: {e}"),
        }
    }
}

impl std::error::Error for CaptureError {}

impl<E: Into<ReplyOrIdError>> From<E> for CaptureError {
    fn from(e: E) -> Self {
        Self::X11(e.into())
    }
}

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
    let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);
    let len = width as usize * height as usize * 4;
    let mut shm = Shm::new(conn, len)?;
    conn.shm_get_image(
        screen.root,
        0,
        0,
        width,
        height,
        !0,
        ImageFormat::Z_PIXMAP.into(),
        shm.seg,
        0,
    )?
    .reply()?;
    let frame = Frame {
        width: width.into(),
        height: height.into(),
        bgrx: shm.bytes().to_vec(),
    };
    conn.shm_detach(shm.seg)?;
    Ok(frame)
}
