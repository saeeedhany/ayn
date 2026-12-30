use std::fmt;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, TryRecvError, bounded};
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::Event;
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};
use xkbcommon::xkb;
use zeroize::Zeroize;

use crate::capture::{CaptureError, capture};
use crate::matcher::find;
use crate::reader::{ReadEvent, ReaderConfig, read_all};
use crate::scene::Scene;
use crate::shm::Shm;
use crate::text::TextRenderer;
use crate::{Line, Rect};

const GRAB_PATIENCE: Duration = Duration::from_millis(300);
const HOLD_LIMIT: Duration = Duration::from_secs(5);
const IDLE_LIMIT: Duration = Duration::from_secs(120);
const FRAME_TIME: i32 = 8;
const READ_POLL: i32 = 15;
const LINGER: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum OverlayError {
    AlreadyOpen,
    KeyboardBusy,
    Keyboard,
    Capture(CaptureError),
    X11(String),
}

impl fmt::Display for OverlayError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::AlreadyOpen => write!(f, "glint is already open"),
            Self::KeyboardBusy => write!(f, "another program is holding the keyboard"),
            Self::Keyboard => write!(f, "the keyboard layout could not be read"),
            Self::Capture(e) => write!(f, "{e}"),
            Self::X11(e) => write!(f, "display error: {e}"),
        }
    }
}

impl std::error::Error for OverlayError {}

impl From<CaptureError> for OverlayError {
    fn from(e: CaptureError) -> Self {
        Self::Capture(e)
    }
}

impl<E: Into<ReplyOrIdError>> From<E> for OverlayError {
    fn from(e: E) -> Self {
        Self::X11(e.into().to_string())
    }
}

struct Keyboard {
    state: xkb::State,
}

enum Key {
    Close,
    Clear,
    Erase,
    Text(String),
    Other,
}

impl Keyboard {
    fn new(conn: &XCBConnection) -> Result<Self, OverlayError> {
        let (mut a, mut b, mut c, mut d) = (0, 0, 0, 0);
        let flags = xkb::x11::SetupXkbExtensionFlags::NoFlags;
        if !xkb::x11::setup_xkb_extension(conn, 1, 0, flags, &mut a, &mut b, &mut c, &mut d) {
            return Err(OverlayError::Keyboard);
        }
        let device = xkb::x11::get_core_keyboard_device_id(conn);
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
        let keymap = xkb::x11::keymap_new_from_device(&context, conn, device, flags);
        if keymap.get_raw_ptr().is_null() {
            return Err(OverlayError::Keyboard);
        }
        Ok(Self { state: xkb::State::new(&keymap) })
    }

    fn press(&mut self, event: &KeyPressEvent) -> Key {
        let bits = u32::from(u16::from(event.state));
        self.state.update_mask(bits & 0xff, 0, 0, 0, 0, (bits >> 13) & 3);
        let code = xkb::Keycode::new(event.detail.into());
        let ctrl = event.state.contains(KeyButMask::CONTROL);
        let keymap = self.state.get_keymap();
        let is_u = (0..keymap.num_layouts())
            .any(|l| keymap.key_get_syms_by_level(code, l, 0) == [xkb::Keysym::u]);
        match self.state.key_get_one_sym(code) {
            xkb::Keysym::Escape => Key::Close,
            xkb::Keysym::BackSpace if ctrl => Key::Clear,
            xkb::Keysym::BackSpace => Key::Erase,
            _ if ctrl && is_u => Key::Clear,
            _ if ctrl => Key::Other,
            _ if event.state.intersects(KeyButMask::MOD1 | KeyButMask::MOD4) => Key::Other,
            _ => {
                let text = self.state.key_get_utf8(code);
                if text.is_empty() || text.chars().any(char::is_control) {
                    Key::Other
                } else {
                    Key::Text(text)
                }
            }
        }
    }
}

struct Window<'a> {
    conn: &'a XCBConnection,
    id: u32,
    gc: u32,
    depth: u8,
    shm: Shm,
}

impl Window<'_> {
    fn present(&mut self, scene: &Scene, areas: &[Rect]) -> Result<(), OverlayError> {
        let frame = scene.pixels();
        let stride = frame.width as usize * 4;
        for r in areas {
            for y in r.y as usize..r.bottom() as usize {
                let span = y * stride + r.x as usize * 4..y * stride + r.right() as usize * 4;
                self.shm.bytes()[span.clone()].copy_from_slice(&frame.bgrx[span]);
            }
            self.conn.shm_put_image(
                self.id,
                self.gc,
                frame.width as u16,
                frame.height as u16,
                r.x as u16,
                r.y as u16,
                r.w as u16,
                r.h as u16,
                r.x as i16,
                r.y as i16,
                self.depth,
                ImageFormat::Z_PIXMAP.into(),
                false,
                self.shm.seg,
                0,
            )?;
        }
        self.conn.sync()?;
        Ok(())
    }
}

fn grab_keyboard(conn: &XCBConnection, root: u32) -> Result<(), OverlayError> {
    let start = Instant::now();
    let mut released = start;
    loop {
        let mode = GrabMode::ASYNC;
        let reply = conn.grab_keyboard(false, root, CURRENT_TIME, mode, mode)?.reply()?;
        if reply.status == GrabStatus::SUCCESS {
            return Ok(());
        }
        let held = conn.query_keymap()?.reply()?.keys.iter().any(|k| *k != 0);
        if held && start.elapsed() < HOLD_LIMIT {
            released = Instant::now();
        }
        if released.elapsed() > GRAB_PATIENCE {
            return Err(OverlayError::KeyboardBusy);
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait(conn: &XCBConnection, timeout: i32) {
    let mut fd = libc::pollfd { fd: conn.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut fd, 1, timeout) };
}

struct Session {
    scene: Scene,
    lines: Vec<Line>,
    query: String,
}

impl Session {
    fn search(&mut self) {
        let found = find(&self.lines, &self.query);
        self.scene.set_matches(&found, Instant::now());
    }

    fn key(&mut self, key: Key) -> bool {
        match key {
            Key::Close => return false,
            Key::Other => return true,
            Key::Clear => self.query.zeroize(),
            Key::Erase => {
                self.query.pop();
            }
            Key::Text(mut text) => {
                self.query.push_str(&text);
                text.zeroize();
            }
        }
        self.scene.set_query(&self.query);
        self.search();
        true
    }

    fn drain(&mut self, events: &Receiver<ReadEvent>) -> bool {
        let before = self.lines.len();
        let more = loop {
            match events.try_recv() {
                Ok(ReadEvent::Lines(lines)) => self.lines.extend(lines),
                Ok(ReadEvent::Progress { done, total }) => self.scene.set_progress(done, total),
                Ok(ReadEvent::MissingLanguage(lang)) => {
                    self.scene.set_notice(format!("Language data missing: {lang}"));
                }
                Ok(ReadEvent::Failed) => {
                    self.scene.set_notice("Part of the screen could not be read".into());
                }
                Ok(ReadEvent::Done) | Err(TryRecvError::Disconnected) => break false,
                Err(TryRecvError::Empty) => break true,
            }
        };
        if self.lines.len() != before {
            self.search();
        }
        if !more {
            self.scene.finish(Instant::now());
        }
        more
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.query.zeroize();
    }
}

pub fn run(cfg: ReaderConfig) -> Result<(), OverlayError> {
    let begun = Instant::now();
    let fonts = {
        let (send, receive) = bounded(1);
        thread::spawn(move || send.send(TextRenderer::new()));
        receive
    };
    let (conn, number) =
        XCBConnection::connect(None).map_err(|e| OverlayError::X11(e.to_string()))?;
    let screen = conn.setup().roots[number].clone();
    let root = screen.root;
    let lock = conn.intern_atom(false, b"GLINT_LOCK")?.reply()?.atom;
    if conn.get_selection_owner(lock)?.reply()?.owner != NONE {
        return Err(OverlayError::AlreadyOpen);
    }
    let id = conn.generate_id()?;
    let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);
    let look = CreateWindowAux::new()
        .override_redirect(1)
        .event_mask(EventMask::BUTTON_PRESS | EventMask::EXPOSURE);
    conn.create_window(
        COPY_DEPTH_FROM_PARENT as u8,
        id,
        root,
        0,
        0,
        width,
        height,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &look,
    )?;
    conn.change_property8(
        PropMode::REPLACE,
        id,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"glint\0glint\0",
    )?;
    conn.set_selection_owner(id, lock, CURRENT_TIME)?;
    let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    conn.change_window_attributes(root, &watch)?;
    grab_keyboard(&conn, root)?;
    let mut keyboard = Keyboard::new(&conn)?;
    let pointer = conn.query_pointer(root)?.reply()?;
    let frame = Arc::new(capture(&conn, &screen)?);

    let gc = conn.generate_id()?;
    conn.create_gc(gc, id, &CreateGCAux::new().graphics_exposures(0))?;
    let shm = Shm::new(&conn, width as usize * height as usize * 4)?;
    let mut window = Window { conn: &conn, id, gc, depth: screen.root_depth, shm };
    let stop = Arc::new(AtomicBool::new(false));
    let mut session = Session {
        scene: Scene::new(frame.clone(), Instant::now()),
        lines: Vec::new(),
        query: String::with_capacity(4096),
    };
    conn.map_window(id)?;
    let areas = session.scene.draw(Instant::now());
    window.present(&session.scene, &areas)?;
    if std::env::var_os("GLINT_TIMING").is_some() {
        eprintln!("visible after {} ms", begun.elapsed().as_millis());
    }
    let events = read_all(frame, pointer.root_y.into(), cfg, stop.clone());

    let mut reading = true;
    let mut fonts = Some(fonts);
    let mut open = true;
    let mut touched = Instant::now();
    let mut waiting = None;
    while open {
        while let Some(event) = waiting.take().map_or_else(|| conn.poll_for_event(), |e| Ok(Some(e)))? {
            match event {
                Event::KeyPress(e) => {
                    touched = Instant::now();
                    open &= session.key(keyboard.press(&e));
                }
                Event::CreateNotify(e) => {
                    let covers = e.width >= width && e.height >= height;
                    open &= !(e.override_redirect && covers && e.window != id);
                }
                Event::ButtonPress(_) => open = false,
                Event::Expose(_) => {
                    window.present(&session.scene, &[Rect::new(0, 0, width.into(), height.into())])?
                }
                _ => {}
            }
        }
        if let Some(text) = fonts.as_ref().and_then(|f| f.try_recv().ok()) {
            session.scene.set_text_renderer(text);
            fonts = None;
        }
        if reading {
            reading = session.drain(&events);
        }
        let now = Instant::now();
        let areas = session.scene.draw(now);
        if !areas.is_empty() {
            window.present(&session.scene, &areas)?;
        }
        if open {
            let timeout = match (session.scene.is_animating(now), reading || fonts.is_some()) {
                (true, _) => FRAME_TIME,
                (_, true) => READ_POLL,
                _ => IDLE_LIMIT.saturating_sub(touched.elapsed()).as_millis() as i32 + 1,
            };
            conn.flush()?;
            waiting = conn.poll_for_event()?;
            if waiting.is_none() {
                wait(&conn, timeout);
            }
            open = touched.elapsed() < IDLE_LIMIT;
        }
    }

    stop.store(true, Ordering::Relaxed);
    conn.ungrab_keyboard(CURRENT_TIME)?;
    conn.destroy_window(id)?;
    conn.shm_detach(window.shm.seg)?;
    conn.sync()?;
    drop(session);
    drop(window);
    let deadline = Instant::now() + LINGER;
    while events.recv_deadline(deadline).is_ok_and(|e| !matches!(e, ReadEvent::Done)) {}
    Ok(())
}
