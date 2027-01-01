#![cfg(feature = "x11")]

mod common;

use std::fs;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::screen;
use ayn::{Frame, Rect};
use ayn::capture::capture;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Desk {
    server: Child,
    name: String,
    conn: XCBConnection,
    root: Screen,
}

impl Desk {
    fn new(shown: &Frame, layout: &str) -> Self {
        let number = 150 + std::process::id() % 400 * 10 + NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!(":{number}");
        let server = Command::new("Xvfb")
            .args([&name, "-screen", "0", "1920x1080x24", "-nolisten", "tcp"])
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let display = std::ffi::CString::new(name.clone()).unwrap();
        let conn = wait_for(|| XCBConnection::connect(Some(&display)).ok()).0;
        let root = conn.setup().roots[0].clone();
        let desk = Self { server, name, conn, root };
        desk.window(shown, 0, true);
        let map = ["-layout", layout, "-option", "", "-option", "grp:alt_shift_toggle"];
        assert!(desk.command("setxkbmap").args(map).status().unwrap().success());
        desk
    }

    fn window(&self, shown: &Frame, x: i16, free: bool) -> u32 {
        let (conn, root) = (&self.conn, &self.root);
        let id = conn.generate_id().unwrap();
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            id,
            root.root,
            x,
            0,
            1920,
            1080,
            0,
            WindowClass::INPUT_OUTPUT,
            root.root_visual,
            &CreateWindowAux::new().override_redirect(u32::from(free)),
        )
        .unwrap();
        let picture = conn.generate_id().unwrap();
        conn.create_pixmap(24, picture, root.root, 1920, 1080).unwrap();
        let gc = conn.generate_id().unwrap();
        conn.create_gc(gc, id, &CreateGCAux::new()).unwrap();
        for (i, rows) in shown.bgrx.chunks(1920 * 4 * 30).enumerate() {
            let format = ImageFormat::Z_PIXMAP;
            let y = i as i16 * 30;
            conn.put_image(format, picture, gc, 1920, 30, 0, y, 0, 24, rows).unwrap();
        }
        let look = ChangeWindowAttributesAux::new().background_pixmap(picture);
        conn.change_window_attributes(id, &look).unwrap();
        conn.map_window(id).unwrap();
        conn.sync().unwrap();
        id
    }

    fn atom(&self, name: &str) -> u32 {
        self.conn.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
    }

    fn compose(&self) {
        let (conn, root) = (&self.conn, self.root.root);
        conn.composite_query_version(0, 4).unwrap().reply().unwrap();
        conn.composite_redirect_subwindows(root, Redirect::AUTOMATIC).unwrap();
        let owner = conn.generate_id().unwrap();
        let (class, look) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
        conn.create_window(0, owner, root, 0, 0, 1, 1, 0, class, 0, &look).unwrap();
        conn.set_selection_owner(owner, self.atom("_NET_WM_CM_S0"), CURRENT_TIME).unwrap();
        conn.sync().unwrap();
    }

    fn manage(&self, windows: &[u32]) {
        let (conn, root) = (&self.conn, self.root.root);
        let list = self.atom("_NET_CLIENT_LIST");
        conn.change_property32(PropMode::REPLACE, root, list, AtomEnum::WINDOW, windows).unwrap();
        let look = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
        conn.change_window_attributes(root, &look).unwrap();
        conn.sync().unwrap();
    }

    fn asked_for(&self) -> Option<(u32, u32)> {
        let kind = self.atom("_NET_ACTIVE_WINDOW");
        std::iter::from_fn(|| self.conn.poll_for_event().unwrap()).find_map(|e| match e {
            Event::ClientMessage(e) if e.type_ == kind => Some((e.window, e.data.as_data32()[0])),
            _ => None,
        })
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.env("DISPLAY", &self.name).env_remove("WAYLAND_DISPLAY").stderr(Stdio::null());
        command
    }

    fn ayn(&self) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_ayn"));
        command.env("XDG_CONFIG_HOME", "/nonexistent");
        command.args(["--border", "1", "--languages", "eng ara"]);
        command
    }

    fn keys(&self, args: &[&str]) {
        assert!(self.command("xdotool").args(args).status().unwrap().success());
    }

    fn raw_key(&self, kind: u8, code: u8) {
        self.conn.xtest_fake_input(kind, code, 0, self.root.root, 0, 0, 0).unwrap();
        self.conn.sync().unwrap();
    }

    fn launch(&self) -> Child {
        let child = self.ayn().spawn().unwrap();
        wait_for(|| self.is_open().then_some(()));
        child
    }

    fn is_open(&self) -> bool {
        self.has_bar_at(Rect::new(0, 0, 1, 10))
    }

    fn has_bar_at(&self, area: Rect) -> bool {
        self.shows([0x44; 3], area)
    }

    fn shows(&self, [r, g, b]: [u8; 3], area: Rect) -> bool {
        let shot = capture(&self.conn, &self.root).unwrap();
        (area.y..area.bottom()).any(|y| {
            let start = (y * 1920 + area.x) as usize * 4;
            let row = &shot.bgrx[start..start + area.w as usize * 4];
            row.chunks(4).any(|p| p[..3] == [b, g, r])
        })
    }

    fn keyboard_is_free(&self) -> bool {
        let mode = GrabMode::ASYNC;
        let grab = self.conn.grab_keyboard(false, self.root.root, CURRENT_TIME, mode, mode);
        let free = grab.unwrap().reply().unwrap().status == GrabStatus::SUCCESS;
        if free {
            self.conn.ungrab_keyboard(CURRENT_TIME).unwrap();
            self.conn.sync().unwrap();
        }
        free
    }

    fn is_lit(&self, (x, y): (i32, i32)) -> bool {
        self.shows([0xd7, 0xa5, 0x4a], Rect::new(x, y, 50, 24))
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(start.elapsed() < Duration::from_secs(8), "timed out");
        sleep(Duration::from_millis(10));
    }
}

fn ends(mut child: Child) -> ExitStatus {
    wait_for(|| child.try_wait().unwrap())
}

fn words() -> Frame {
    screen(&[("harbor", 18.0, 300, 500), ("window", 18.0, 900, 700)], false)
}

const HARBOR: (i32, i32) = (300, 500);
const WINDOW: (i32, i32) = (900, 700);

#[test]
fn typing_highlights_and_editing_updates() {
    let desk = Desk::new(&words(), "us");
    let child = desk.launch();
    desk.keys(&["type", "HARBOR"]);
    wait_for(|| desk.is_lit(HARBOR).then_some(()));
    assert!(!desk.is_lit(WINDOW));
    desk.keys(&["key", "ctrl+u"]);
    wait_for(|| (!desk.is_lit(HARBOR)).then_some(()));
    desk.keys(&["type", "windowx"]);
    desk.keys(&["key", "BackSpace"]);
    wait_for(|| desk.is_lit(WINDOW).then_some(()));
    desk.keys(&["key", "Escape"]);
    assert!(ends(child).success());
    assert!(desk.keyboard_is_free());
}

#[test]
fn editing_keys_work() {
    let desk = Desk::new(&words(), "us");
    let child = desk.launch();
    desk.keys(&["type", "foo arborx"]);
    desk.keys(&["key", "BackSpace", "ctrl+Left", "ctrl+w", "h", "ctrl+e"]);
    wait_for(|| desk.is_lit(HARBOR).then_some(()));
    desk.keys(&["key", "Return"]);
    assert!(ends(child).success());
}

fn pointer(desk: &Desk) -> (i32, i32) {
    let at = desk.conn.query_pointer(desk.root.root).unwrap().reply().unwrap();
    (at.root_x.into(), at.root_y.into())
}

fn is_over(at: (i32, i32), word: (i32, i32)) -> bool {
    (word.0..word.0 + 70).contains(&at.0) && (word.1..word.1 + 28).contains(&at.1)
}

#[test]
fn tab_and_enter_move_the_pointer_to_a_match() {
    for (keys, word) in [
        (&["Tab"][..], HARBOR),
        (&["Tab", "Tab"], WINDOW),
        (&["shift+Tab"], WINDOW),
        (&["Tab", "Tab", "Tab"], HARBOR),
        (&["Down", "Down", "Up"], HARBOR),
        (&["ctrl+j", "ctrl+n", "ctrl+k"], HARBOR),
    ] {
        let desk = Desk::new(&words(), "us");
        desk.keys(&["mousemove", "20", "900"]);
        let child = desk.launch();
        desk.keys(&["type", "o"]);
        wait_for(|| (desk.is_lit(HARBOR) && desk.is_lit(WINDOW)).then_some(()));
        desk.keys(&[&["key"], keys].concat());
        desk.keys(&["key", "Return"]);
        assert!(ends(child).success());
        assert!(is_over(pointer(&desk), word), "{keys:?} {:?}", pointer(&desk));
        assert!(desk.keyboard_is_free());
    }
}

#[test]
fn the_pointer_stays_without_a_choice_or_after_escape() {
    for keys in [&["Return"][..], &["Tab", "Escape"]] {
        let desk = Desk::new(&words(), "us");
        desk.keys(&["mousemove", "20", "900"]);
        let child = desk.launch();
        desk.keys(&["type", "harbor"]);
        wait_for(|| desk.is_lit(HARBOR).then_some(()));
        desk.keys(&[&["key"], keys].concat());
        assert!(ends(child).success());
        assert_eq!(pointer(&desk), (20, 900));
    }
}

fn clipboard(desk: &Desk) -> Option<String> {
    let conn = &desk.conn;
    let atom = |n: &[u8]| conn.intern_atom(false, n).unwrap().reply().unwrap().atom;
    let (from, kind) = (atom(b"CLIPBOARD"), atom(b"UTF8_STRING"));
    let id = conn.generate_id().unwrap();
    let (class, look) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
    conn.create_window(0, id, desk.root.root, 0, 0, 1, 1, 0, class, 0, &look).unwrap();
    conn.convert_selection(id, from, kind, kind, CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    let property = wait_for(|| match conn.poll_for_event().unwrap() {
        Some(Event::SelectionNotify(e)) if e.requestor == id => Some(e.property),
        _ => None,
    });
    if property == 0 {
        return None;
    }
    let reply = conn.get_property(true, id, property, kind, 0, 1024).unwrap().reply().unwrap();
    Some(String::from_utf8(reply.value).unwrap())
}

#[test]
fn a_choice_can_be_copied() {
    let frame = screen(&[("The harbor at night", 18.0, 300, 500)], false);
    for (keys, copied) in [
        (&["Tab", "ctrl+c"][..], Some("harb")),
        (&["Tab", "ctrl+shift+c"], Some("The harbor at night")),
        (&["ctrl+c"], None),
    ] {
        let desk = Desk::new(&frame, "us");
        let child = desk.launch();
        desk.keys(&["type", "HARB"]);
        wait_for(|| desk.is_lit((335, 500)).then_some(()));
        desk.keys(&[&["key"], keys].concat());
        assert!(ends(child).success());
        assert_eq!(clipboard(&desk).as_deref(), copied, "{keys:?}");
        assert!(desk.keyboard_is_free());
    }
}

#[test]
fn the_copy_is_let_go_when_something_else_is_copied() {
    let desk = Desk::new(&words(), "us");
    for word in ["harbor", "window"] {
        let child = desk.launch();
        desk.keys(&["type", word]);
        let at = if word == "harbor" { HARBOR } else { WINDOW };
        wait_for(|| desk.is_lit(at).then_some(()));
        desk.keys(&["key", "Tab", "ctrl+c"]);
        assert!(ends(child).success());
        assert_eq!(clipboard(&desk).as_deref(), Some(word));
    }
    let conn = &desk.conn;
    let atom = conn.intern_atom(false, b"CLIPBOARD").unwrap().reply().unwrap().atom;
    let holder = conn.get_selection_owner(atom).unwrap().reply().unwrap().owner;
    let alive = || conn.get_window_attributes(holder).unwrap().reply().is_ok();
    assert!(alive());
    conn.set_selection_owner(0u32, atom, CURRENT_TIME).unwrap();
    wait_for(|| (!alive()).then_some(()));
}

fn clicked(desk: &Desk) -> Option<ButtonPressEvent> {
    std::iter::from_fn(|| desk.conn.poll_for_event().unwrap()).find_map(|e| match e {
        Event::ButtonPress(e) => Some(e),
        _ => None,
    })
}

#[test]
fn ctrl_enter_clicks_once_the_keys_are_up() {
    let desk = Desk::new(&words(), "us");
    let below = desk.conn.query_tree(desk.root.root).unwrap().reply().unwrap().children[0];
    let look = ChangeWindowAttributesAux::new().event_mask(EventMask::BUTTON_PRESS);
    desk.conn.change_window_attributes(below, &look).unwrap();
    desk.conn.sync().unwrap();
    let child = desk.launch();
    desk.keys(&["type", "window"]);
    wait_for(|| desk.is_lit(WINDOW).then_some(()));
    desk.keys(&["key", "Tab"]);
    let (ctrl, enter) = (37, 36);
    desk.raw_key(2, ctrl);
    desk.raw_key(2, enter);
    wait_for(|| (!desk.is_open()).then_some(()));
    sleep(Duration::from_millis(300));
    assert!(clicked(&desk).is_none());
    desk.raw_key(3, enter);
    desk.raw_key(3, ctrl);
    let click = wait_for(|| clicked(&desk));
    assert_eq!((click.detail, u16::from(click.state)), (1, 0));
    assert!(is_over((click.root_x.into(), click.root_y.into()), WINDOW));
    assert!(ends(child).success());
    assert!(desk.keyboard_is_free());
}

#[test]
fn patterns_turn_on_and_off() {
    let desk = Desk::new(&words(), "us");
    let child = desk.launch();
    desk.keys(&["type", r"h\w+r"]);
    sleep(Duration::from_millis(1500));
    assert!(!desk.is_lit(HARBOR));
    desk.keys(&["key", "ctrl+r"]);
    wait_for(|| desk.is_lit(HARBOR).then_some(()));
    assert!(!desk.is_lit(WINDOW));
    desk.keys(&["type", "|("]);
    sleep(Duration::from_millis(200));
    assert!(desk.is_lit(HARBOR));
    desk.keys(&["type", "wind)"]);
    wait_for(|| desk.is_lit(WINDOW).then_some(()));
    desk.keys(&["key", "ctrl+r"]);
    wait_for(|| (!desk.is_lit(HARBOR) && !desk.is_lit(WINDOW)).then_some(()));
    desk.keys(&["key", "Escape"]);
    assert!(ends(child).success());
}

#[test]
fn click_closes() {
    let desk = Desk::new(&words(), "us");
    let child = desk.launch();
    desk.keys(&["click", "1"]);
    assert!(ends(child).success());
}

#[test]
fn switching_layout_types_arabic() {
    let frame = screen(&[("مرحبا", 24.0, 300, 500)], false);
    let desk = Desk::new(&frame, "us,ara");
    let child = desk.launch();
    let (alt, shift) = (64, 50);
    for (kind, code) in [(2, alt), (2, shift), (3, shift), (3, alt)] {
        desk.raw_key(kind, code);
    }
    for code in [46, 55, 33, 41, 43] {
        desk.raw_key(2, code);
        desk.raw_key(3, code);
    }
    wait_for(|| desk.is_lit((300, 505)).then_some(()));
    desk.keys(&["key", "Escape"]);
    ends(child);
}

#[test]
fn exits_when_keyboard_is_held() {
    let desk = Desk::new(&words(), "us");
    let mode = GrabMode::ASYNC;
    let grab = desk.conn.grab_keyboard(false, desk.root.root, CURRENT_TIME, mode, mode);
    grab.unwrap().reply().unwrap();
    let child = desk.ayn().spawn().unwrap();
    assert!(!ends(child).success());
    assert!(!desk.is_open());
}

#[test]
fn second_launch_exits() {
    let desk = Desk::new(&words(), "us");
    let first = desk.launch();
    let second = desk.ayn().spawn().unwrap();
    assert!(!ends(second).success());
    desk.keys(&["key", "Escape"]);
    assert!(ends(first).success());
}

#[test]
fn closes_during_reading() {
    let items: Vec<_> = (0..50).map(|i| ("window harbor garden silver", 13.0, 40, i * 21)).collect();
    let desk = Desk::new(&screen(&items, false), "us");
    let child = desk.launch();
    desk.keys(&["key", "Escape"]);
    let start = Instant::now();
    wait_for(|| (!desk.is_open() && desk.keyboard_is_free()).then_some(()));
    assert!(start.elapsed() < Duration::from_millis(100), "{:?}", start.elapsed());
    assert!(ends(child).success());
}

#[test]
fn killed_process_frees_keyboard() {
    let desk = Desk::new(&words(), "us");
    let mut child = desk.launch();
    assert!(!desk.keyboard_is_free());
    child.kill().unwrap();
    child.wait().unwrap();
    wait_for(|| desk.keyboard_is_free().then_some(()));
}

#[test]
fn sigterm_closes_x11_overlay_and_frees_keyboard() {
    let desk = Desk::new(&words(), "us");
    let child = desk.launch();
    assert!(!desk.keyboard_is_free());
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    assert!(ends(child).success());
    assert!(desk.keyboard_is_free());
}

#[test]
fn sigterm_closes_x11_clipboard_helper() {
    use std::io::{Read, Write};
    let desk = Desk::new(&words(), "us");
    let mut child = desk
        .command(env!("CARGO_BIN_EXE_ayn"))
        .arg("--hold-clipboard")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"secret").unwrap();
    child.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
    let atom = desk.atom("CLIPBOARD");
    let owner = desk.conn.get_selection_owner(atom).unwrap().reply().unwrap().owner;
    assert_ne!(owner, 0);
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    assert!(ends(child).success());
    wait_for(|| (desk.conn.get_selection_owner(atom).unwrap().reply().unwrap().owner == 0).then_some(()));
}

#[test]
fn memory_is_private() {
    use std::os::unix::fs::MetadataExt;
    let desk = Desk::new(&words(), "us");
    let child = desk.launch();
    let proc = format!("/proc/{}", child.id());
    assert_eq!(fs::metadata(format!("{proc}/mem")).unwrap().uid(), 0);
    let limits = fs::read_to_string(format!("{proc}/limits")).unwrap();
    let core = limits.lines().find(|l| l.contains("core file")).unwrap();
    let core: Vec<_> = core.split_whitespace().collect();
    assert_eq!(core[4..6], ["0", "0"]);
    desk.keys(&["key", "Escape"]);
    ends(child);
}

#[test]
fn a_screen_locker_takes_over() {
    let desk = Desk::new(&words(), "us");
    let child = desk.launch();
    let id = desk.conn.generate_id().unwrap();
    let look = CreateWindowAux::new().override_redirect(1);
    let (depth, class) = (COPY_DEPTH_FROM_PARENT, WindowClass::INPUT_OUTPUT);
    let root = &desk.root;
    desk.conn
        .create_window(depth, id, root.root, 0, 0, 1920, 1080, 0, class, root.root_visual, &look)
        .unwrap();
    desk.conn.sync().unwrap();
    let start = Instant::now();
    wait_for(|| desk.keyboard_is_free().then_some(()));
    assert!(start.elapsed() < Duration::from_millis(300), "{:?}", start.elapsed());
    assert!(ends(child).success());
}

#[test]
fn waits_while_the_hotkey_is_held() {
    let desk = Desk::new(&words(), "us");
    desk.raw_key(2, 41);
    let mode = GrabMode::ASYNC;
    let grab = desk.conn.grab_keyboard(false, desk.root.root, CURRENT_TIME, mode, mode);
    grab.unwrap().reply().unwrap();
    let child = desk.ayn().spawn().unwrap();
    sleep(Duration::from_millis(900));
    desk.raw_key(3, 41);
    desk.conn.ungrab_keyboard(CURRENT_TIME).unwrap();
    desk.conn.sync().unwrap();
    wait_for(|| desk.is_open().then_some(()));
    desk.keys(&["key", "Escape"]);
    assert!(ends(child).success());
}

#[test]
fn opens_on_the_monitor_in_use() {
    let desk = Desk::new(&words(), "us");
    for (name, place) in [("L", "960/250x1080/280+0+0"), ("R", "960/250x1080/280+960+0")] {
        let output = if name == "L" { "screen" } else { "none" };
        let args = ["--setmonitor", name, place, output];
        assert!(desk.command("xrandr").args(args).status().unwrap().success());
    }
    for (pointer, x) in [("1500", 960), ("200", 0)] {
        desk.keys(&["mousemove", pointer, "500"]);
        let child = desk.ayn().spawn().unwrap();
        let other = 960 - x;
        wait_for(|| desk.has_bar_at(Rect::new(x, 0, 1, 10)).then_some(()));
        assert!(!desk.has_bar_at(Rect::new(other, 0, 1, 10)));
        desk.keys(&["key", "Escape"]);
        assert!(ends(child).success());
    }
}

#[test]
fn a_mistake_in_the_config_does_not_stop_it() {
    let desk = Desk::new(&words(), "us");
    let path = std::env::temp_dir().join(format!("ayn-bad-{}", std::process::id()));
    fs::write(&path, "gap = wide\nposition = bottom\n").unwrap();
    let mut command = desk.ayn();
    command.arg("--config").arg(&path).stderr(Stdio::piped());
    let child = command.spawn().unwrap();
    wait_for(|| desk.has_bar_at(Rect::new(0, 990, 1, 34)).then_some(()));
    desk.keys(&["key", "Escape"]);
    let output = child.wait_with_output().unwrap();
    fs::remove_file(&path).unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("config line 1"));
}

#[test]
fn closes_by_itself_when_idle() {
    let desk = Desk::new(&words(), "us");
    let child = desk.ayn().args(["--idle", "1"]).spawn().unwrap();
    wait_for(|| desk.is_open().then_some(()));
    assert!(ends(child).success());
}

const FAR: i16 = -4000;

fn row_is_chosen(desk: &Desk) -> bool {
    (0..40).any(|y| desk.shows([0xd7, 0xa5, 0x4a], Rect::new(2, 22 + y, 4, 1)))
}

#[test]
fn other_windows_are_searched_and_opened() {
    let desk = Desk::new(&words(), "us");
    let garden = screen(&[("garden", 18.0, 600, 400), ("silver garden", 18.0, 700, 800)], false);
    let plain = desk.window(&words(), FAR, false);
    let other = desk.window(&garden, FAR, false);
    desk.compose();
    desk.manage(&[plain, other]);
    let child = desk.launch();
    desk.keys(&["type", "garden"]);
    desk.keys(&["key", "ctrl+o"]);
    wait_for(|| row_is_chosen(&desk).then_some(()));
    assert!(!desk.is_lit((600, 400)));
    desk.keys(&["key", "Return"]);
    let asked = wait_for(|| desk.asked_for());
    assert_eq!(asked, (other, 2));
    let show = ConfigureWindowAux::new().x(0).stack_mode(StackMode::ABOVE);
    desk.conn.configure_window(other, &show).unwrap();
    desk.conn.sync().unwrap();
    wait_for(|| (desk.is_lit((600, 400)) && desk.is_lit((770, 800))).then_some(()));
    assert!(!row_is_chosen(&desk));
    desk.keys(&["key", "Escape"]);
    assert!(ends(child).success());
    assert!(desk.keyboard_is_free());
}

#[test]
fn the_search_stays_when_the_window_does_not_come() {
    let desk = Desk::new(&words(), "us");
    let garden = screen(&[("garden harbor", 18.0, 600, 400)], false);
    let other = desk.window(&garden, FAR, false);
    desk.compose();
    desk.manage(&[other]);
    let child = desk.launch();
    desk.keys(&["type", "harbor"]);
    desk.keys(&["key", "ctrl+o"]);
    wait_for(|| row_is_chosen(&desk).then_some(()));
    desk.keys(&["key", "ctrl+o"]);
    wait_for(|| (!row_is_chosen(&desk)).then_some(()));
    assert!(desk.is_lit(HARBOR));
    desk.keys(&["key", "ctrl+o", "Return"]);
    assert_eq!(wait_for(|| desk.asked_for()), (other, 2));
    sleep(Duration::from_millis(1300));
    wait_for(|| (desk.is_open() && desk.is_lit(HARBOR)).then_some(()));
    desk.keys(&["key", "Escape"]);
    assert!(ends(child).success());
}

#[test]
fn without_a_compositor_only_the_screen_is_searched() {
    let desk = Desk::new(&words(), "us");
    let garden = screen(&[("garden", 18.0, 600, 400)], false);
    let other = desk.window(&garden, FAR, false);
    desk.manage(&[other]);
    let child = desk.launch();
    desk.keys(&["type", "garden"]);
    desk.keys(&["key", "ctrl+o"]);
    wait_for(|| desk.shows([0xbb; 3], Rect::new(0, 26, 600, 16)).then_some(()));
    sleep(Duration::from_millis(1500));
    assert!(!row_is_chosen(&desk));
    desk.keys(&["key", "Return"]);
    assert!(desk.is_open());
    desk.keys(&["key", "Escape"]);
    assert!(ends(child).success());
    assert_eq!(desk.asked_for(), None);
}

#[test]
fn searching_other_windows_can_be_turned_off() {
    let desk = Desk::new(&words(), "us");
    let garden = screen(&[("garden", 18.0, 600, 400)], false);
    let other = desk.window(&garden, FAR, false);
    desk.compose();
    desk.manage(&[other]);
    let child = desk.ayn().args(["--windows", "no"]).spawn().unwrap();
    wait_for(|| desk.is_open().then_some(()));
    desk.keys(&["type", "garden"]);
    desk.keys(&["key", "ctrl+o"]);
    sleep(Duration::from_millis(1500));
    assert!(!row_is_chosen(&desk));
    desk.keys(&["key", "Return"]);
    assert!(ends(child).success());
    assert_eq!(desk.asked_for(), None);
}
