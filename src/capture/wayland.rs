use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1, ext_output_image_capture_source_manager_v1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1, ext_image_copy_capture_manager_v1,
    ext_image_copy_capture_session_v1,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1,
};

use crate::Frame;
use crate::capture::CaptureError;
use crate::shm::memfd::Memfd;

#[derive(Clone, Copy, Debug)]
struct BufferSpec {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

fn wl_err(e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Wayland(e.to_string())
}

fn checked_buf_len(stride: u32, height: u32) -> Result<usize, CaptureError> {
    let len = (stride as usize).checked_mul(height as usize).ok_or(CaptureError::Unsupported)?;
    if len == 0 || len > i32::MAX as usize {
        return Err(CaptureError::Unsupported);
    }
    Ok(len)
}

fn dispatch_with_deadline<S>(
    conn: &Connection,
    queue: &mut EventQueue<S>,
    state: &mut S,
    deadline: Instant,
) -> Result<(), CaptureError> {
    queue.dispatch_pending(state).map_err(wl_err)?;
    conn.flush().map_err(wl_err)?;
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(CaptureError::Wayland("screen capture timed out".into()));
    }
    if let Some(guard) = queue.prepare_read() {
        let mut pfd = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout_ms = left.as_millis().min(i32::MAX as u128) as i32;
        let n = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if n > 0 && (pfd.revents & libc::POLLIN) != 0 {
            guard.read().map_err(wl_err)?;
        } else if n == 0 {
            drop(guard);
            return Err(CaptureError::Wayland("screen capture timed out".into()));
        } else {
            drop(guard);
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(wl_err(err));
            }
        }
    }
    queue.dispatch_pending(state).map_err(wl_err)?;
    Ok(())
}

pub fn apply_transform(frame: Frame, transform: wl_output::Transform) -> Result<Frame, CaptureError> {
    if matches!(transform, wl_output::Transform::Normal) {
        return Ok(frame);
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let (new_w, new_h) = match transform {
        wl_output::Transform::_90
        | wl_output::Transform::_270
        | wl_output::Transform::Flipped90
        | wl_output::Transform::Flipped270 => (h, w),
        wl_output::Transform::_180
        | wl_output::Transform::Flipped
        | wl_output::Transform::Flipped180 => (w, h),
        _ => return Err(CaptureError::Unsupported),
    };
    let mut out = vec![0u8; frame.bgrx.len()];
    for y in 0..h {
        for x in 0..w {
            // Per Wayland wl_output::transform, _90 / _270 are counter-clockwise rotations.
            let (dx, dy) = match transform {
                wl_output::Transform::_90 => (y, w - 1 - x),
                wl_output::Transform::_180 => (w - 1 - x, h - 1 - y),
                wl_output::Transform::_270 => (h - 1 - y, x),
                wl_output::Transform::Flipped => (w - 1 - x, y),
                wl_output::Transform::Flipped90 => (y, x),
                wl_output::Transform::Flipped180 => (x, h - 1 - y),
                wl_output::Transform::Flipped270 => (h - 1 - y, w - 1 - x),
                _ => (x, y),
            };
            let si = (y * w + x) * 4;
            let di = (dy * new_w + dx) * 4;
            out[di..di + 4].copy_from_slice(&frame.bgrx[si..si + 4]);
        }
    }
    Ok(Frame { width: new_w as u32, height: new_h as u32, bgrx: out })
}

pub fn pick_format(formats: &[wl_shm::Format]) -> Option<wl_shm::Format> {
    const PREFERRED: &[wl_shm::Format] = &[
        wl_shm::Format::Xrgb8888,
        wl_shm::Format::Argb8888,
        wl_shm::Format::Xbgr8888,
        wl_shm::Format::Abgr8888,
        wl_shm::Format::Xrgb2101010,
        wl_shm::Format::Argb2101010,
        wl_shm::Format::Xbgr2101010,
        wl_shm::Format::Abgr2101010,
    ];
    PREFERRED.iter().copied().find(|f| formats.contains(f))
}

pub fn convert_to_bgrx(
    src: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: wl_shm::Format,
    y_invert: bool,
) -> Result<Frame, CaptureError> {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w.checked_mul(4).ok_or(CaptureError::Unsupported)?;
    let s = stride as usize;
    if s < row_bytes || src.len() < s.saturating_mul(h) {
        return Err(CaptureError::Unsupported);
    }
    let mut bgrx = vec![0u8; row_bytes.checked_mul(h).ok_or(CaptureError::Unsupported)?];
    for y in 0..h {
        let src_y = if y_invert { h - 1 - y } else { y };
        let src_row = &src[src_y * s..src_y * s + row_bytes];
        let dst_row = &mut bgrx[y * row_bytes..(y + 1) * row_bytes];
        match format {
            wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888 => {
                dst_row.copy_from_slice(src_row);
                for px in dst_row.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
            wl_shm::Format::Xbgr8888 | wl_shm::Format::Abgr8888 => {
                for (dst, sp) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(src_row.as_chunks::<4>().0) {
                    dst[0] = sp[2];
                    dst[1] = sp[1];
                    dst[2] = sp[0];
                    dst[3] = 255;
                }
            }
            wl_shm::Format::Xrgb2101010 | wl_shm::Format::Argb2101010 => {
                for (dst, sp) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(src_row.as_chunks::<4>().0) {
                    let v = u32::from_ne_bytes(*sp);
                    dst[0] = ((v & 0x3ff) >> 2) as u8;
                    dst[1] = (((v >> 10) & 0x3ff) >> 2) as u8;
                    dst[2] = (((v >> 20) & 0x3ff) >> 2) as u8;
                    dst[3] = 255;
                }
            }
            wl_shm::Format::Xbgr2101010 | wl_shm::Format::Abgr2101010 => {
                for (dst, sp) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(src_row.as_chunks::<4>().0) {
                    let v = u32::from_ne_bytes(*sp);
                    dst[2] = ((v & 0x3ff) >> 2) as u8;
                    dst[1] = (((v >> 10) & 0x3ff) >> 2) as u8;
                    dst[0] = (((v >> 20) & 0x3ff) >> 2) as u8;
                    dst[3] = 255;
                }
            }
            _ => return Err(CaptureError::Unsupported),
        }
    }
    Ok(Frame { width, height, bgrx })
}

struct WlrState {
    spec: Option<BufferSpec>,
    y_invert: bool,
    buffer_done: bool,
    ready: bool,
    failed: bool,
}

impl WlrState {
    fn new() -> Self {
        Self { spec: None, y_invert: false, buffer_done: false, ready: false, failed: false }
    }
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for WlrState {
    fn event(
        state: &mut Self,
        _frame: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer { format, width, height, stride } => {
                if let WEnum::Value(format) = format
                    && pick_format(&[format]).is_some()
                    && state.spec.is_none()
                {
                    state.spec = Some(BufferSpec { format, width, height, stride });
                }
            }
            zwlr_screencopy_frame_v1::Event::Flags { flags: WEnum::Value(flags) } => {
                state.y_invert = flags.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => state.buffer_done = true,
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.ready = true,
            zwlr_screencopy_frame_v1::Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for WlrState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for WlrState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

pub fn capture_output_wlr(
    conn: &Connection,
    shm: &wl_shm::WlShm,
    manager: &zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    output: &wl_output::WlOutput,
    transform: wl_output::Transform,
) -> Result<Frame, CaptureError> {
    let mut queue: EventQueue<WlrState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = WlrState::new();
    let sc_frame = manager.capture_output(0, output, &qh, ());
    let mut mem: Option<Memfd> = None;
    let mut pool: Option<wl_shm_pool::WlShmPool> = None;
    let mut buffer: Option<wl_buffer::WlBuffer> = None;
    let mut sent = false;
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    while !state.ready && !state.failed {
        dispatch_with_deadline(conn, &mut queue, &mut state, deadline)?;
        if !sent && (state.buffer_done || (manager.version() < 3 && state.spec.is_some())) {
            let Some(spec) = state.spec else {
                sc_frame.destroy();
                return Err(CaptureError::Unsupported);
            };
            let len = checked_buf_len(spec.stride, spec.height)?;
            let m = Memfd::new(len).map_err(wl_err)?;
            let p = shm.create_pool(m.fd(), len as i32, &qh, ());
            let b = p.create_buffer(
                0,
                spec.width as i32,
                spec.height as i32,
                spec.stride as i32,
                spec.format,
                &qh,
                (),
            );
            sc_frame.copy(&b);
            conn.flush().map_err(wl_err)?;
            mem = Some(m);
            pool = Some(p);
            buffer = Some(b);
            sent = true;
        }
    }
    let result = if state.failed {
        Err(CaptureError::Wayland("compositor refused screen capture".into()))
    } else if let (Some(spec), Some(m)) = (state.spec, mem.as_ref()) {
        convert_to_bgrx(m.bytes(), spec.width, spec.height, spec.stride, spec.format, state.y_invert)
            .and_then(|f| apply_transform(f, transform))
    } else {
        Err(CaptureError::Unsupported)
    };
    if let Some(b) = buffer {
        b.destroy();
    }
    if let Some(p) = pool {
        p.destroy();
    }
    sc_frame.destroy();
    let _ = conn.flush();
    result
}

struct ExtState {
    width: u32,
    height: u32,
    formats: Vec<wl_shm::Format>,
    session_done: bool,
    stopped: bool,
    ready: bool,
    failed: bool,
    transform: wl_output::Transform,
}

impl ExtState {
    fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            formats: Vec::new(),
            session_done: false,
            stopped: false,
            ready: false,
            failed: false,
            transform: wl_output::Transform::Normal,
        }
    }
}

impl Dispatch<ext_image_capture_source_v1::ExtImageCaptureSourceV1, ()> for ExtState {
    fn event(
        _: &mut Self,
        _: &ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        _: ext_image_capture_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1, ()> for ExtState {
    fn event(
        state: &mut Self,
        _: &ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.width = width;
                state.height = height;
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format: WEnum::Value(format) } => {
                state.formats.push(format);
            }
            ext_image_copy_capture_session_v1::Event::Done => state.session_done = true,
            ext_image_copy_capture_session_v1::Event::Stopped => state.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1, ()> for ExtState {
    fn event(
        state: &mut Self,
        _: &ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform { transform: WEnum::Value(t) } => {
                state.transform = t;
            }
            ext_image_copy_capture_frame_v1::Event::Ready => state.ready = true,
            ext_image_copy_capture_frame_v1::Event::Failed { .. } => state.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for ExtState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for ExtState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

pub fn capture_output_ext(
    conn: &Connection,
    shm: &wl_shm::WlShm,
    manager: &ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
    source_mgr: &ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
    output: &wl_output::WlOutput,
) -> Result<Frame, CaptureError> {
    let mut queue: EventQueue<ExtState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = ExtState::new();
    let source = source_mgr.create_source(output, &qh, ());
    let session = manager.create_session(
        &source,
        ext_image_copy_capture_manager_v1::Options::empty(),
        &qh,
        (),
    );
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    while !state.session_done && !state.stopped {
        dispatch_with_deadline(conn, &mut queue, &mut state, deadline)?;
    }
    if state.stopped || state.width == 0 || state.height == 0 {
        session.destroy();
        source.destroy();
        return Err(CaptureError::Unsupported);
    }
    let Some(format) = pick_format(&state.formats) else {
        session.destroy();
        source.destroy();
        return Err(CaptureError::Unsupported);
    };
    let stride = state.width.checked_mul(4).ok_or(CaptureError::Unsupported)?;
    let len = checked_buf_len(stride, state.height)?;
    let mem = Memfd::new(len).map_err(wl_err)?;
    let pool = shm.create_pool(mem.fd(), len as i32, &qh, ());
    let buffer = pool.create_buffer(
        0,
        state.width as i32,
        state.height as i32,
        stride as i32,
        format,
        &qh,
        (),
    );
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, state.width as i32, state.height as i32);
    frame.capture();
    while !state.ready && !state.failed && !state.stopped {
        dispatch_with_deadline(conn, &mut queue, &mut state, deadline)?;
    }
    let result = if state.ready {
        convert_to_bgrx(mem.bytes(), state.width, state.height, stride, format, false)
            .and_then(|f| apply_transform(f, state.transform))
    } else {
        Err(CaptureError::Wayland("ext_image_copy_capture failed".into()))
    };
    frame.destroy();
    buffer.destroy();
    pool.destroy();
    session.destroy();
    source.destroy();
    let _ = conn.flush();
    result
}

struct LiveState {
    shm: Option<wl_shm::WlShm>,
    wlr: Option<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1>,
    ext_mgr: Option<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1>,
    ext_src: Option<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1>,
    outputs: Vec<(wl_output::WlOutput, Option<String>, wl_output::Transform)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for LiveState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_shm" => state.shm = Some(registry.bind(name, version.min(1), qh, ())),
                "zwlr_screencopy_manager_v1" => {
                    state.wlr = Some(registry.bind(name, version.min(3), qh, ()));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.ext_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_output_image_capture_source_manager_v1" => {
                    state.ext_src = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wl_output" => {
                    let out = registry.bind(name, version.min(4), qh, state.outputs.len());
                    state.outputs.push((out, None, wl_output::Transform::Normal));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for LiveState {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, ()> for LiveState {
    fn event(
        _: &mut Self,
        _: &zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
        _: zwlr_screencopy_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1, ()> for LiveState {
    fn event(
        _: &mut Self,
        _: &ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
        _: ext_image_copy_capture_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1, ()> for LiveState {
    fn event(
        _: &mut Self,
        _: &ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        _: ext_output_image_capture_source_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_output::WlOutput, usize> for LiveState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.outputs.get_mut(*idx) else { return };
        match event {
            wl_output::Event::Name { name } => entry.1 = Some(name),
            wl_output::Event::Geometry { transform: WEnum::Value(t), .. } => entry.2 = t,
            _ => {}
        }
    }
}

pub fn capture_first() -> Result<Frame, CaptureError> {
    let conn = Connection::connect_to_env().map_err(wl_err)?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let display = conn.display();
    let mut state = LiveState {
        shm: None,
        wlr: None,
        ext_mgr: None,
        ext_src: None,
        outputs: Vec::new(),
    };
    display.get_registry(&qh, ());
    queue.roundtrip(&mut state).map_err(wl_err)?;
    queue.roundtrip(&mut state).map_err(wl_err)?;
    let shm = state.shm.as_ref().ok_or(CaptureError::Unsupported)?;
    let (output, _, transform) = state.outputs.first().ok_or(CaptureError::Unsupported)?;
    if let Some(wlr) = state.wlr.as_ref() {
        capture_output_wlr(&conn, shm, wlr, output, *transform)
    } else if let (Some(ext_mgr), Some(ext_src)) = (state.ext_mgr.as_ref(), state.ext_src.as_ref()) {
        capture_output_ext(&conn, shm, ext_mgr, ext_src, output)
    } else {
        Err(CaptureError::Wayland(
            "compositor does not support zwlr_screencopy_manager_v1 or ext_image_copy_capture_manager_v1".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_xrgb_and_argb_with_opaque_alpha() {
        let src = [0x10, 0x20, 0x30, 0x00, 0x40, 0x50, 0x60, 0x80];
        let frame = convert_to_bgrx(&src, 2, 1, 8, wl_shm::Format::Argb8888, false).unwrap();
        assert_eq!(frame.bgrx, [0x10, 0x20, 0x30, 0xff, 0x40, 0x50, 0x60, 0xff]);
    }

    #[test]
    fn converts_xbgr_swapping_red_and_blue() {
        let src = [0x11, 0x22, 0x33, 0xff];
        let frame = convert_to_bgrx(&src, 1, 1, 4, wl_shm::Format::Xbgr8888, false).unwrap();
        assert_eq!(frame.bgrx, [0x33, 0x22, 0x11, 0xff]);
    }

    #[test]
    fn converts_10bit_xrgb_and_xbgr() {
        let r = 0x3ffu32;
        let g = 0x200u32;
        let b = 0x100u32;
        let xrgb = (r << 20) | (g << 10) | b;
        let frame =
            convert_to_bgrx(&xrgb.to_ne_bytes(), 1, 1, 4, wl_shm::Format::Xrgb2101010, false)
                .unwrap();
        assert_eq!(frame.bgrx, [0x40, 0x80, 0xff, 0xff]);
        let xbgr = (b << 20) | (g << 10) | r;
        let frame =
            convert_to_bgrx(&xbgr.to_ne_bytes(), 1, 1, 4, wl_shm::Format::Xbgr2101010, false)
                .unwrap();
        assert_eq!(frame.bgrx, [0x40, 0x80, 0xff, 0xff]);
    }

    #[test]
    fn respects_y_invert_and_stride_padding() {
        let src = [
            1, 2, 3, 0, 99, 99, 99, 99,
            4, 5, 6, 0, 88, 88, 88, 88,
        ];
        let frame = convert_to_bgrx(&src, 1, 2, 8, wl_shm::Format::Xrgb8888, true).unwrap();
        assert_eq!(frame.bgrx, [4, 5, 6, 255, 1, 2, 3, 255]);
    }

    #[test]
    fn rejects_short_buffer_or_unknown_format() {
        assert!(convert_to_bgrx(&[0; 4], 2, 1, 8, wl_shm::Format::Xrgb8888, false).is_err());
        assert!(convert_to_bgrx(&[0; 8], 2, 1, 8, wl_shm::Format::Rgb565, false).is_err());
    }

    #[test]
    fn picks_preferred_format() {
        assert_eq!(
            pick_format(&[wl_shm::Format::Xbgr8888, wl_shm::Format::Xrgb8888]),
            Some(wl_shm::Format::Xrgb8888)
        );
        assert_eq!(pick_format(&[wl_shm::Format::Rgb565]), None);
    }

    #[test]
    fn applies_output_transforms() {
        // Non-symmetric 3x2 frame:
        //   [1, 2, 3]
        //   [4, 5, 6]
        let ids = |f: &Frame| -> Vec<u8> { f.bgrx.as_chunks::<4>().0.iter().map(|p| p[0]).collect() };
        let make = || Frame {
            width: 3,
            height: 2,
            bgrx: [1u8, 2, 3, 4, 5, 6].into_iter().flat_map(|v| [v, 0, 0, 255]).collect(),
        };
        // 90 deg CCW:
        //   [3, 6]
        //   [2, 5]
        //   [1, 4]
        let r90 = apply_transform(make(), wl_output::Transform::_90).unwrap();
        assert_eq!((r90.width, r90.height, ids(&r90)), (2, 3, vec![3, 6, 2, 5, 1, 4]));
        // 180 deg:
        //   [6, 5, 4]
        //   [3, 2, 1]
        let r180 = apply_transform(make(), wl_output::Transform::_180).unwrap();
        assert_eq!((r180.width, r180.height, ids(&r180)), (3, 2, vec![6, 5, 4, 3, 2, 1]));
        // 270 deg CCW (90 deg CW):
        //   [4, 1]
        //   [5, 2]
        //   [6, 3]
        let r270 = apply_transform(make(), wl_output::Transform::_270).unwrap();
        assert_eq!((r270.width, r270.height, ids(&r270)), (2, 3, vec![4, 1, 5, 2, 6, 3]));
        // Flipped (horizontal):
        //   [3, 2, 1]
        //   [6, 5, 4]
        let fl = apply_transform(make(), wl_output::Transform::Flipped).unwrap();
        assert_eq!((fl.width, fl.height, ids(&fl)), (3, 2, vec![3, 2, 1, 6, 5, 4]));
        // Flipped90 (flip then 90 CCW):
        //   [1, 4]
        //   [2, 5]
        //   [3, 6]
        let fl90 = apply_transform(make(), wl_output::Transform::Flipped90).unwrap();
        assert_eq!((fl90.width, fl90.height, ids(&fl90)), (2, 3, vec![1, 4, 2, 5, 3, 6]));
        // Flipped180 (flip then 180 = vertical flip):
        //   [4, 5, 6]
        //   [1, 2, 3]
        let fl180 = apply_transform(make(), wl_output::Transform::Flipped180).unwrap();
        assert_eq!((fl180.width, fl180.height, ids(&fl180)), (3, 2, vec![4, 5, 6, 1, 2, 3]));
        // Flipped270 (flip then 270 CCW):
        //   [6, 3]
        //   [5, 2]
        //   [4, 1]
        let fl270 = apply_transform(make(), wl_output::Transform::Flipped270).unwrap();
        assert_eq!((fl270.width, fl270.height, ids(&fl270)), (2, 3, vec![6, 3, 5, 2, 4, 1]));
    }

    #[test]
    fn rejects_overflowing_or_zero_buffer_len() {
        assert!(checked_buf_len(0, 10).is_err());
        assert!(checked_buf_len(u32::MAX, 2).is_err());
        assert_eq!(checked_buf_len(16, 4).unwrap(), 64);
    }
}
