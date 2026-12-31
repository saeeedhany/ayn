use std::fmt;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, TryRecvError};
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};
use xkbcommon::xkb::{self, Keysym};
use zeroize::Zeroizing;

use crate::capture::{CaptureError, capture};
use crate::clipboard;
use crate::config::Config;
use crate::input::{Edit, Input};
use crate::matcher::{Query, copy, search};
use crate::reader::{ReadEvent, ReaderConfig, read_all};
use crate::scene::{List, Scene};
use crate::shm::Shm;
use crate::style::dpi;
use crate::text::TextRenderer;
use crate::windows::{Other, OtherEvent, go_to, read_others};
use crate::{Line, Rect};

const GRAB_PATIENCE: Duration = Duration::from_millis(300);
const HOLD_LIMIT: Duration = Duration::from_secs(5);
const READ_POLL: i32 = 15;
const LINGER: Duration = Duration::from_secs(2);
const RELEASE_LIMIT: Duration = Duration::from_secs(2);
const REDRAW: Duration = Duration::from_millis(120);

#[derive(Debug)]
pub enum OverlayError {
    AlreadyOpen,
    KeyboardBusy,
    Keyboard,
    Fonts,
    Copy,
    Capture(CaptureError),
    X11(String),
}

impl fmt::Display for OverlayError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::AlreadyOpen => write!(f, "ayn is already open"),
            Self::KeyboardBusy => write!(f, "another program is holding the keyboard"),
            Self::Keyboard => write!(f, "the keyboard layout could not be read"),
            Self::Fonts => write!(f, "the fonts could not be loaded"),
            Self::Copy => write!(f, "the text could not be copied"),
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
    Go { click: bool },
    Copy { line: bool },
    Pattern,
    Others,
    Choose { back: bool },
    Edit(Edit),
    Paste { clipboard: bool },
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
        let alt = event.state.contains(KeyButMask::MOD1);
        let shift = event.state.contains(KeyButMask::SHIFT);
        let key = self.state.key_get_one_sym(code);
        match key {
            Keysym::Escape => return Key::Close,
            Keysym::Return | Keysym::KP_Enter => return Key::Go { click: ctrl },
            Keysym::Tab | Keysym::KP_Tab => return Key::Choose { back: shift },
            Keysym::ISO_Left_Tab | Keysym::Up | Keysym::KP_Up => {
                return Key::Choose { back: true };
            }
            Keysym::Down | Keysym::KP_Down => return Key::Choose { back: false },
            Keysym::BackSpace => return Key::Edit(Edit::Backspace),
            Keysym::Delete | Keysym::KP_Delete => return Key::Edit(Edit::Delete),
            Keysym::Left | Keysym::KP_Left if ctrl => return Key::Edit(Edit::WordLeft),
            Keysym::Right | Keysym::KP_Right if ctrl => return Key::Edit(Edit::WordRight),
            Keysym::Left | Keysym::KP_Left => return Key::Edit(Edit::Left),
            Keysym::Right | Keysym::KP_Right => return Key::Edit(Edit::Right),
            Keysym::Home | Keysym::KP_Home => return Key::Edit(Edit::Home),
            Keysym::End | Keysym::KP_End => return Key::Edit(Edit::End),
            _ => {}
        }
        if ctrl || alt {
            let keymap = self.state.get_keymap();
            let latin = (0..keymap.num_layouts())
                .flat_map(|l| keymap.key_get_syms_by_level(code, l, 0).to_vec())
                .find_map(|k| k.key_char().filter(char::is_ascii));
            return match latin {
                Some('a') if ctrl => Key::Edit(Edit::Home),
                Some('b') if ctrl => Key::Edit(Edit::Left),
                Some('d') if ctrl => Key::Edit(Edit::Delete),
                Some('e') if ctrl => Key::Edit(Edit::End),
                Some('f') if ctrl => Key::Edit(Edit::Right),
                Some('h') if ctrl => Key::Edit(Edit::Backspace),
                Some('u') if ctrl => Key::Edit(Edit::DeleteToStart),
                Some('w') if ctrl => Key::Edit(Edit::DeleteWord),
                Some('y') if ctrl => Key::Paste { clipboard: shift },
                Some('j' | 'n') if ctrl => Key::Choose { back: false },
                Some('k' | 'p') if ctrl => Key::Choose { back: true },
                Some('m') if ctrl => Key::Go { click: false },
                Some('c') if ctrl => Key::Copy { line: shift },
                Some('r') if ctrl => Key::Pattern,
                Some('o') if ctrl => Key::Others,
                Some('g' | '[') if ctrl => Key::Close,
                Some('b') => Key::Edit(Edit::WordLeft),
                Some('f') => Key::Edit(Edit::WordRight),
                _ => Key::Other,
            };
        }
        let text = self.state.key_get_utf8(code);
        let typed = !text.is_empty() && !text.chars().any(char::is_control);
        if typed && !event.state.contains(KeyButMask::MOD4) {
            Key::Edit(Edit::Insert(text))
        } else {
            Key::Other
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
struct Others {
    shown: bool,
    events: Option<Receiver<OtherEvent>>,
    windows: Vec<Other>,
    total: Option<usize>,
    read: usize,
    finished: bool,
    problem: Option<&'static str>,
    chosen: Option<u32>,
}

impl Others {
    fn is_reading(&self) -> bool {
        self.events.is_some() && !self.finished
    }

    fn matching(&self, query: &Query) -> Vec<(&Other, usize)> {
        let count = |w: &Other| search(&w.lines, query).iter().filter(|h| !h.found.near).count();
        self.windows.iter().map(|w| (w, count(w))).filter(|(_, n)| *n > 0).collect()
    }

    fn status(&self, blank: bool, any: bool) -> Option<String> {
        if let Some(problem) = self.problem {
            return Some(problem.into());
        }
        if !self.finished {
            let far = self.total.map(|t| format!("  {}/{t}", self.read)).unwrap_or_default();
            return Some(format!("reading other windows{far}"));
        }
        match self.windows.len() {
            0 => Some("no other windows".into()),
            _ if any => None,
            1 if blank => Some("type to search 1 other window".into()),
            n if blank => Some(format!("type to search {n} other windows")),
            _ => Some("not in the other windows".into()),
        }
    }

    fn list(&mut self, query: &Query, blank: bool) -> List {
        let found = self.matching(query);
        let chosen = found.iter().position(|(w, _)| Some(w.id) == self.chosen).unwrap_or(0);
        let id = found.get(chosen).map(|(w, _)| w.id);
        let status = self.status(blank, !found.is_empty());
        let rows = found.iter().map(|(w, n)| (w.name.clone(), *n)).collect();
        self.chosen = id;
        List { rows, chosen, status }
    }

    fn choose(&mut self, query: &Query, back: bool) {
        let ids: Vec<u32> = self.matching(query).iter().map(|(w, _)| w.id).collect();
        let Some(at) = ids.iter().position(|id| Some(*id) == self.chosen) else {
            return;
        };
        let step = if back { ids.len() - 1 } else { 1 };
        self.chosen = Some(ids[(at + step) % ids.len()]);
    }

    fn drain(&mut self) -> bool {
        let Some(events) = self.events.as_ref().filter(|_| !self.finished) else {
            return false;
        };
        let mut changed = false;
        loop {
            match events.try_recv() {
                Ok(OtherEvent::Total(total)) => self.total = Some(total),
                Ok(OtherEvent::Window(window)) => self.windows.push(window),
                Ok(OtherEvent::Read) => self.read += 1,
                Ok(OtherEvent::NoCompositor) => {
                    self.problem = Some("searching other windows needs a compositor, such as picom");
                }
                Err(TryRecvError::Disconnected) => {
                    self.finished = true;
                    if self.problem.is_none() && self.total.is_none_or(|t| t > self.windows.len()) {
                        let some = !self.windows.is_empty();
                        self.problem = Some(if some {
                            "some windows could not be read"
                        } else {
                            "the other windows could not be read"
                        });
                    }
                    return true;
                }
                Err(TryRecvError::Empty) => return changed,
            }
            changed = true;
        }
    }
}

#[derive(Default)]
struct Start {
    text: Zeroizing<String>,
    regex: Option<bool>,
    notice: Option<&'static str>,
}

struct Session {
    scene: Scene,
    lines: Vec<Line>,
    input: Input,
    query: Query,
    regex: bool,
    others: Others,
}

impl Session {
    fn refresh(&mut self) {
        let blank = self.input.text().trim().is_empty();
        let list = self.others.shown.then(|| self.others.list(&self.query, blank));
        self.scene.set_list(list);
        let hits = search(&self.lines, &self.query);
        self.scene.update(&self.input, hits.iter().map(|h| h.found).collect());
    }

    fn ask(&mut self) {
        let text = self.input.text();
        let query = if self.regex { Query::pattern(text) } else { Some(Query::words(text)) };
        self.scene.set_pattern(self.regex.then_some(query.is_some()));
        if let Some(query) = query {
            self.query = query;
        }
        self.refresh();
    }

    fn edit(&mut self, edit: Edit) {
        self.input.apply(edit);
        self.ask();
    }

    fn choose(&mut self, back: bool) {
        if self.others.shown {
            self.others.choose(&self.query, back);
            self.refresh();
        } else {
            self.scene.choose(&self.input, back);
        }
    }

    fn show_others(&mut self) {
        self.others.shown = !self.others.shown;
        self.refresh();
    }

    fn switch(&mut self) {
        self.regex = !self.regex;
        self.query = Query::words("");
        self.ask();
    }

    fn copied(&self, line: bool) -> Option<Zeroizing<String>> {
        let chosen = self.scene.chosen()?;
        let hits = search(&self.lines, &self.query);
        let hit = hits.iter().find(|h| h.found.rect == chosen)?;
        Some(copy(&self.lines, hit, line))
    }

    fn drain(&mut self, events: &Receiver<ReadEvent>) -> bool {
        let mut changed = false;
        loop {
            match events.try_recv() {
                Ok(ReadEvent::Lines(lines)) => self.lines.extend(lines),
                Ok(ReadEvent::MissingLanguage(lang)) => {
                    self.scene.add_notice(format!("missing language: {lang}"));
                }
                Ok(ReadEvent::Failed) => self.scene.add_notice("could not read all text".into()),
                Ok(ReadEvent::Progress { .. }) => continue,
                Ok(ReadEvent::Done) | Err(TryRecvError::Disconnected) => {
                    self.scene.finish();
                    self.refresh();
                    return false;
                }
                Err(TryRecvError::Empty) => break,
            }
            changed = true;
        }
        if changed {
            self.refresh();
        }
        true
    }
}

fn keys_are_up(conn: &XCBConnection) -> Result<bool, OverlayError> {
    let start = Instant::now();
    while conn.query_keymap()?.reply()?.keys.iter().any(|k| *k != 0) {
        if start.elapsed() > RELEASE_LIMIT {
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
    while open {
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
                        Key::Others => session.show_others(),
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
        if !reading && session.others.shown && session.others.events.is_none() {
            session.others.events = Some(read_others(id, reader.clone(), stop.clone()));
        }
        if session.others.drain() {
            session.refresh();
        }
        let areas = session.scene.take_damage();
        if !areas.is_empty() {
            window.present(&session.scene, &areas)?;
        }
        if open {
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
    let others = session.others.events.take();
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
    let sent = copied.is_none_or(|text| clipboard::give(&text).is_ok());
    if clicks {
        click(&conn, root)?;
        conn.ungrab_keyboard(CURRENT_TIME)?;
        conn.sync()?;
    }
    if next.is_some() {
        return Ok(next);
    }
    let deadline = Instant::now() + LINGER;
    while events.recv_deadline(deadline).is_ok_and(|e| !matches!(e, ReadEvent::Done)) {}
    while others.as_ref().is_some_and(|o| o.recv_deadline(deadline).is_ok()) {}
    if sent { Ok(None) } else { Err(OverlayError::Copy) }
}
