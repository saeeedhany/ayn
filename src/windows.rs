use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use x11rb::connection::Connection;
use x11rb::protocol::composite::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;
use x11rb::{CURRENT_TIME, NONE};

use crate::capture::{CaptureError, capture_window};
use crate::reader::{ReadEvent, ReaderConfig, read_all};
use crate::{Line, Rect};

const SMALLEST: (i32, i32) = (100, 40);
const LONGEST_NAME: usize = 160;
const SWITCH_LIMIT: Duration = Duration::from_secs(1);
const BY_THE_USER: u32 = 2;

pub struct Other {
    pub id: u32,
    pub name: String,
    pub lines: Vec<Line>,
}

pub enum OtherEvent {
    Total(usize),
    Window(Other),
    Read,
    NoCompositor,
}

struct Place {
    id: u32,
    area: Rect,
}

fn atom(conn: &XCBConnection, name: &str) -> Result<u32, CaptureError> {
    Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

fn numbers(conn: &XCBConnection, id: u32, name: &str) -> Vec<u32> {
    let ask = || {
        let name = atom(conn, name).ok()?;
        let reply = conn.get_property(false, id, name, AtomEnum::ANY, 0, 4096).ok()?.reply().ok()?;
        Some(reply.value32()?.collect())
    };
    ask().unwrap_or_default()
}

fn words(conn: &XCBConnection, id: u32, name: u32) -> String {
    let reply = conn.get_property(false, id, name, AtomEnum::ANY, 0, 256);
    let value = reply.ok().and_then(|r| r.reply().ok()).map(|r| r.value).unwrap_or_default();
    String::from_utf8_lossy(&value).into_owned()
}

fn label(conn: &XCBConnection, id: u32) -> String {
    let class = words(conn, id, AtomEnum::WM_CLASS.into());
    let class = class.split('\0').rfind(|c| !c.is_empty()).unwrap_or_default().to_string();
    let title = atom(conn, "_NET_WM_NAME").map(|a| words(conn, id, a)).unwrap_or_default();
    let title = if title.is_empty() { words(conn, id, AtomEnum::WM_NAME.into()) } else { title };
    let desktop = numbers(conn, id, "_NET_WM_DESKTOP").first().filter(|d| **d < 1000).map(|d| d + 1);
    let parts = [desktop.map(|d| d.to_string()).unwrap_or_default(), class, title];
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.trim().is_empty()).collect();
    parts.join("  ").replace(char::is_control, " ").chars().take(LONGEST_NAME).collect()
}

fn place(conn: &XCBConnection, id: u32) -> Option<Place> {
    let look = conn.get_window_attributes(id).ok()?.reply().ok()?;
    let g = conn.get_geometry(id).ok()?.reply().ok()?;
    let border = 2 * i32::from(g.border_width);
    let area = Rect::new(g.x.into(), g.y.into(), i32::from(g.width) + border, i32::from(g.height) + border);
    let shown = look.map_state == MapState::VIEWABLE && look.class == WindowClass::INPUT_OUTPUT;
    shown.then_some(Place { id, area })
}

fn outermost(conn: &XCBConnection, root: u32, mut id: u32) -> Option<u32> {
    loop {
        let parent = conn.query_tree(id).ok()?.reply().ok()?.parent;
        if parent == root {
            return Some(id);
        }
        if parent == NONE {
            return None;
        }
        id = parent;
    }
}

fn is_hidden(window: &Place, above: &[Place], screen: &Rect) -> bool {
    let shown = window.area.intersect(screen);
    let covered: i64 = above.iter().map(|a| a.area.intersect(&shown).area()).sum();
    2 * (shown.area() - covered) < window.area.area()
}

fn hidden(conn: &XCBConnection, screen: &Screen, own: u32) -> Result<Vec<(u32, u32)>, CaptureError> {
    let root = screen.root;
    let whole = Rect::new(0, 0, screen.width_in_pixels.into(), screen.height_in_pixels.into());
    let stack: Vec<Place> = conn
        .query_tree(root)?
        .reply()?
        .children
        .into_iter()
        .filter(|id| *id != own)
        .filter_map(|id| place(conn, id))
        .collect();
    let mut clients = numbers(conn, root, "_NET_CLIENT_LIST");
    if clients.is_empty() {
        clients = stack.iter().map(|p| p.id).collect();
    }
    let large = |p: &Place| p.area.w >= SMALLEST.0 && p.area.h >= SMALLEST.1;
    Ok(clients
        .into_iter()
        .filter_map(|id| {
            let outer = outermost(conn, root, id)?;
            let at = stack.iter().position(|p| p.id == outer)?;
            let fits = large(&stack[at]) && is_hidden(&stack[at], &stack[at + 1..], &whole);
            fits.then_some((id, outer))
        })
        .collect())
}

fn search(
    own: u32,
    cfg: &ReaderConfig,
    stop: &Arc<AtomicBool>,
    out: &Sender<OtherEvent>,
) -> Result<(), CaptureError> {
    let (conn, number) = XCBConnection::connect(None).map_err(|_| CaptureError::Unsupported)?;
    let screen = &conn.setup().roots[number];
    let compositor = atom(&conn, &format!("_NET_WM_CM_S{number}"))?;
    if conn.get_selection_owner(compositor)?.reply()?.owner == NONE {
        let _ = out.send(OtherEvent::NoCompositor);
        return Ok(());
    }
    conn.composite_query_version(0, 4)?.reply()?;
    let windows = hidden(&conn, screen, own)?;
    let _ = out.send(OtherEvent::Total(windows.len()));
    for (id, outer) in windows {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if let Ok(frame) = capture_window(&conn, outer) {
            let middle = frame.height as i32 / 2;
            let mut lines = Vec::new();
            for event in read_all(Arc::new(frame), middle, cfg.clone(), stop.clone()) {
                if let ReadEvent::Lines(more) = event {
                    lines.extend(more);
                }
            }
            let _ = out.send(OtherEvent::Window(Other { id, name: label(&conn, id), lines }));
        }
        let _ = out.send(OtherEvent::Read);
    }
    Ok(())
}

pub fn read_others(own: u32, cfg: ReaderConfig, stop: Arc<AtomicBool>) -> Receiver<OtherEvent> {
    let (out, events) = unbounded();
    thread::spawn(move || {
        let _ = search(own, &cfg, &stop, &out);
    });
    events
}

fn in_view(conn: &XCBConnection, screen: &Screen, id: u32) -> bool {
    let ask = || {
        let size = conn.get_geometry(id).ok()?.reply().ok()?;
        let at = conn.translate_coordinates(id, screen.root, 0, 0).ok()?.reply().ok()?;
        let area = Rect::new(at.dst_x.into(), at.dst_y.into(), size.width.into(), size.height.into());
        let whole = Rect::new(0, 0, screen.width_in_pixels.into(), screen.height_in_pixels.into());
        Some(2 * area.intersect(&whole).area() > area.area())
    };
    ask().unwrap_or(false)
}

pub fn go_to(conn: &XCBConnection, screen: &Screen, id: u32) -> Result<bool, CaptureError> {
    let kind = atom(conn, "_NET_ACTIVE_WINDOW")?;
    let event = ClientMessageEvent::new(32, id, kind, [BY_THE_USER, CURRENT_TIME, 0, 0, 0]);
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    conn.send_event(false, screen.root, mask, event)?;
    conn.sync()?;
    let start = Instant::now();
    while !in_view(conn, screen, id) {
        if start.elapsed() > SWITCH_LIMIT {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_hidden_when_most_of_it_cannot_be_seen() {
        let screen = Rect::new(0, 0, 1000, 800);
        let at = |x, y, w, h| Place { id: 1, area: Rect::new(x, y, w, h) };
        assert!(!is_hidden(&at(0, 0, 1000, 800), &[], &screen));
        assert!(is_hidden(&at(-2000, 0, 1000, 800), &[], &screen));
        assert!(is_hidden(&at(0, 0, 1000, 800), &[at(0, 0, 1000, 800)], &screen));
        assert!(!is_hidden(&at(0, 0, 1000, 800), &[at(100, 100, 400, 300)], &screen));
        assert!(!is_hidden(&at(0, 0, 500, 800), &[at(500, 0, 500, 800)], &screen));
    }
}
