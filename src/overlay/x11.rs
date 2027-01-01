use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};
use xkbcommon::xkb;
use zeroize::Zeroizing;

use super::{Key, OverlayError, Session, decode_key, shutdown_requested};
use crate::capture::capture;
use crate::clipboard;
use crate::config::Config;
use crate::input::{Edit, Input};
use crate::matcher::Query;
use crate::others::Others;
use crate::reader::{ReadEvent, ReaderConfig, read_all};
use crate::scene::Scene;
use crate::shm::Shm;
use crate::style::dpi;
use crate::text::TextRenderer;
use crate::windows::go_to;
use crate::Rect;

const GRAB_PATIENCE: Duration = Duration::from_millis(300);
const HOLD_LIMIT: Duration = Duration::from_secs(5);
const READ_POLL: i32 = 15;
const LINGER: Duration = Duration::from_secs(2);
const RELEASE_LIMIT: Duration = Duration::from_secs(2);
const REDRAW: Duration = Duration::from_millis(120);

struct Keyboard {
    state: xkb::State,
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
        let alt = event.state.contains(KeyButMask::MOD1);
        let shift = event.state.contains(KeyButMask::SHIFT);
        let super_held = event.state.contains(KeyButMask::MOD4);
        decode_key(&self.state, code, ctrl, alt, shift, super_held)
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
        self.paint(self.id, scene, areas)
    }

    fn open(&mut self, scene: &Scene, areas: &[Rect]) -> Result<(), OverlayError> {
        let (width, height) = (scene.pixels().width as u16, scene.pixels().height as u16);
        let ready = self.conn.generate_id()?;
        self.conn.create_pixmap(self.depth, ready, self.id, width, height)?;
        self.paint(ready, scene, areas)?;
        let look = ChangeWindowAttributesAux::new().background_pixmap(ready);
        self.conn.change_window_attributes(self.id, &look)?;
        self.conn.map_window(self.id)?;
        let look = ChangeWindowAttributesAux::new().background_pixmap(NONE);
        self.conn.change_window_attributes(self.id, &look)?;
        self.conn.free_pixmap(ready)?;
        self.conn.sync()?;
        Ok(())
    }

    fn paint(&mut self, into: u32, scene: &Scene, areas: &[Rect]) -> Result<(), OverlayError> {
        let frame = scene.pixels();
        let stride = frame.width as usize * 4;
        for r in areas {
            for y in r.y as usize..r.bottom() as usize {
                let span = y * stride + r.x as usize * 4..y * stride + r.right() as usize * 4;
                self.shm.bytes()[span.clone()].copy_from_slice(&frame.bgrx[span]);
            }
            self.conn.shm_put_image(
                into,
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
        if shutdown_requested() {
            return Err(OverlayError::KeyboardBusy);
        }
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

#[derive(Default)]
struct Start {
    text: Zeroizing<String>,
    regex: Option<bool>,
    notice: Option<&'static str>,
}

fn keys_are_up(conn: &XCBConnection) -> Result<bool, OverlayError> {
    let start = Instant::now();
    while conn.query_keymap()?.reply()?.keys.iter().any(|k| *k != 0) {
        if shutdown_requested() || start.elapsed() > RELEASE_LIMIT {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(true)
}

fn click(conn: &XCBConnection, root: u32) -> Result<(), OverlayError> {
    if !keys_are_up(conn)? {
        return Ok(());
    }
    conn.ungrab_keyboard(CURRENT_TIME)?;
    let map = conn.get_pointer_mapping()?.reply()?.map;
    let left = map.iter().position(|b| *b == 1).map_or(1, |i| i as u8 + 1);
    for kind in [BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT] {
        conn.xtest_fake_input(kind, left, 0, root, 0, 0, 0)?;
    }
    conn.sync()?;
    Ok(())
}

fn pasted(conn: &XCBConnection, window: u32, property: u32) -> Result<String, OverlayError> {
    let reply = conn.get_property(true, window, property, AtomEnum::ANY, 0, 1024)?.reply()?;
    let text = String::from_utf8_lossy(&reply.value).into_owned();
    Ok(text.lines().next().unwrap_or_default().replace(char::is_control, " "))
}

fn monitor(conn: &XCBConnection, screen: &Screen, pointer: (i32, i32)) -> Rect {
    let whole = Rect::new(0, 0, screen.width_in_pixels.into(), screen.height_in_pixels.into());
    let ask = || {
        conn.randr_query_version(1, 5).ok()?.reply().ok().filter(|v| v.minor_version >= 5)?;
        conn.randr_get_monitors(screen.root, true).ok()?.reply().ok()
    };
    let monitors: Vec<Rect> = ask()
        .map(|r| r.monitors)
        .unwrap_or_default()
        .iter()
        .map(|m| Rect::new(m.x.into(), m.y.into(), m.width.into(), m.height.into()))
        .map(|m| m.intersect(&whole))
        .filter(|m| !m.is_empty())
        .collect();
    let focused = || {
        let focus = conn.get_input_focus().ok()?.reply().ok()?.focus;
        if focus <= 1 || focus == screen.root {
            return None;
        }
        let size = conn.get_geometry(focus).ok()?.reply().ok()?;
        let at = conn.translate_coordinates(focus, screen.root, 0, 0).ok()?.reply().ok()?;
        let area = Rect::new(at.dst_x.into(), at.dst_y.into(), size.width.into(), size.height.into());
        let best = monitors.iter().max_by_key(|m| m.intersect(&area).area())?;
        (!best.intersect(&area).is_empty()).then_some(*best)
    };
    let dot = Rect::new(pointer.0, pointer.1, 1, 1);
    let under = || monitors.iter().find(|m| !m.intersect(&dot).is_empty()).copied();
    focused().or_else(under).or(monitors.first().copied()).unwrap_or(whole)
}

pub fn run(config: Config) -> Result<(), OverlayError> {
    let mut start = Start::default();
    while let Some(next) = open(config.clone(), start)? {
        thread::sleep(REDRAW);
        start = next;
    }
    Ok(())
}

fn open(config: Config, start: Start) -> Result<Option<Start>, OverlayError> {
    let begun = Instant::now();
    let fonts = config.fonts.clone();
    let text = thread::spawn(move || TextRenderer::new(&fonts));
    let (conn, number) =
        XCBConnection::connect(None).map_err(|e| OverlayError::X11(e.to_string()))?;
    let screen = conn.setup().roots[number].clone();
    let root = screen.root;
    let resources = conn
        .get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 1 << 20)?
        .reply()?;
    let resources = String::from_utf8_lossy(&resources.value).into_owned();
    let dpi = dpi(&resources, screen.height_in_pixels, screen.height_in_millimeters);
    let utf8 = conn.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
    let clip = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
    let lock = conn.intern_atom(false, b"AYN_LOCK")?.reply()?.atom;
    if conn.get_selection_owner(lock)?.reply()?.owner != NONE {
        return Err(OverlayError::AlreadyOpen);
    }
    let id = conn.generate_id()?;
    let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);
    let look = CreateWindowAux::new()
        .override_redirect(1)
        .event_mask(EventMask::BUTTON_PRESS | EventMask::EXPOSURE);
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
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
        b"ayn\0ayn\0",
    )?;
    conn.set_selection_owner(id, lock, CURRENT_TIME)?;
    let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    conn.change_window_attributes(root, &watch)?;
    grab_keyboard(&conn, root)?;
    let mut keyboard = Keyboard::new(&conn)?;
    let pointer = conn.query_pointer(root)?.reply()?;
    let monitor = monitor(&conn, &screen, (pointer.root_x.into(), pointer.root_y.into()));
    let frame = Arc::new(capture(&conn, &screen)?);

    let gc = conn.generate_id()?;
    conn.create_gc(gc, id, &CreateGCAux::new().graphics_exposures(0))?;
    let shm = Shm::new(&conn, width as usize * height as usize * 4)?;
    let mut window = Window { conn: &conn, id, gc, depth: screen.root_depth, shm };
    let stop = Arc::new(AtomicBool::new(false));
    let text = text.join().ok().filter(TextRenderer::has_fonts).ok_or(OverlayError::Fonts)?;
    let style = config.style(&resources);
    let idle = config.idle;
    let windows = config.windows;
    let regex = start.regex.unwrap_or(config.regex);
    let reader = ReaderConfig { langs: config.languages.clone(), ..Default::default() };
    let mut session = Session {
        scene: Scene::new(frame.clone(), monitor, text, config, style, dpi),
        lines: Vec::new(),
        input: Input::default(),
        query: Query::words(""),
        regex,
        others: Others::default(),
    };
    if let Some(notice) = start.notice {
        session.scene.add_notice(notice.into());
    }
    if start.regex.is_some() {
        session.edit(Edit::Insert(start.text.to_string()));
    }
    let areas = session.scene.take_damage();
    window.open(&session.scene, &areas)?;
    if std::env::var_os("AYN_TIMING").is_some() {
        eprintln!("visible after {} ms", begun.elapsed().as_millis());
    }
    let events = read_all(frame, pointer.root_y.into(), reader.clone(), stop.clone());

    let mut reading = true;
    let mut open = true;
    let mut touched = Instant::now();
    let mut waiting = None;
    let mut target = None;
    let mut clicks = false;
    let mut copied = None;
    let mut jump = None;
    while open && !shutdown_requested() {
        while let Some(event) = waiting.take().map_or_else(|| conn.poll_for_event(), |e| Ok(Some(e)))? {
            match event {
                Event::KeyPress(e) => {
                    touched = Instant::now();
                    match keyboard.press(&e) {
                        Key::Close => open = false,
                        Key::Go { .. } if session.others.shown => {
                            jump = session.others.chosen;
                            open = jump.is_none();
                        }
                        Key::Copy { .. } if session.others.shown => {}
                        Key::Go { click } => {
                            target = session.scene.chosen();
                            clicks = click && target.is_some();
                            open = false;
                        }
                        Key::Copy { line } => {
                            copied = session.copied(line);
                            open = false;
                        }
                        Key::Pattern => session.switch(),
                        Key::Others if windows => session.show_others(),
                        Key::Others => {}
                        Key::Choose { back } => session.choose(back),
                        Key::Edit(edit) => session.edit(edit),
                        Key::Paste { clipboard } => {
                            let from = if clipboard { clip } else { AtomEnum::PRIMARY.into() };
                            conn.convert_selection(id, from, utf8, utf8, CURRENT_TIME)?;
                        }
                        Key::Other => {}
                    }
                }
                Event::SelectionNotify(e) if e.property != NONE => {
                    session.edit(Edit::Insert(pasted(&conn, id, e.property)?));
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
        if reading {
            reading = session.drain(&events);
        }
        if !reading {
            session.others.start(id, &reader, &stop);
        }
        if session.others.drain() {
            session.refresh();
        }
        let areas = session.scene.take_damage();
        if !areas.is_empty() {
            window.present(&session.scene, &areas)?;
        }
        if open && !shutdown_requested() {
            let left = idle.map(|i| i.saturating_sub(touched.elapsed()).as_millis() as i32 + 1);
            let busy = reading || session.others.is_reading();
            let timeout = if busy { READ_POLL } else { left.unwrap_or(-1) };
            conn.flush()?;
            waiting = conn.poll_for_event()?;
            if waiting.is_none() {
                wait(&conn, timeout);
            }
            open = idle.is_none_or(|i| touched.elapsed() < i);
        }
    }

    stop.store(true, Ordering::Relaxed);
    let next = match jump {
        Some(window) => {
            keys_are_up(&conn)?;
            let switched = go_to(&conn, &screen, window)?;
            Some(Start {
                text: Zeroizing::new(session.input.text().to_string()),
                regex: Some(session.regex),
                notice: (!switched).then_some("the window manager did not switch"),
            })
        }
        None => None,
    };
    let others = std::mem::take(&mut session.others);
    if !clicks {
        conn.ungrab_keyboard(CURRENT_TIME)?;
    }
    conn.destroy_window(id)?;
    if let Some(r) = target {
        let (x, y) = ((r.x + r.w / 2) as i16, (r.y + r.h / 2) as i16);
        conn.warp_pointer(NONE, root, 0, 0, 0, 0, x, y)?;
    }
    conn.shm_detach(window.shm.seg)?;
    conn.sync()?;
    drop(session);
    drop(window);
    let sent = copied.is_none_or(|text| clipboard::give_with(&text, clipboard::HOLD).is_ok());
    if clicks && !shutdown_requested() {
        click(&conn, root)?;
        conn.ungrab_keyboard(CURRENT_TIME)?;
        conn.sync()?;
    }
    if next.is_some() {
        return Ok(next);
    }
    let deadline = Instant::now() + LINGER;
    while events.recv_deadline(deadline).is_ok_and(|e| !matches!(e, ReadEvent::Done)) {}
    others.wait(deadline);
    if sent { Ok(None) } else { Err(OverlayError::Copy) }
}
