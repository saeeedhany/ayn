use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_FROM_PARENT, CURRENT_TIME, NONE};
use zeroize::Zeroizing;

pub const HOLD: &str = "--hold-clipboard";

pub fn give(text: &str) -> io::Result<()> {
    let mut child = Command::new("/proc/self/exe")
        .arg0("ayn")
        .arg(HOLD)
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?.write_all(text.as_bytes())?;
    child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?.read_exact(&mut [0])
}

pub fn hold() -> Result<(), Box<dyn std::error::Error>> {
    let mut text = Zeroizing::new(Vec::with_capacity(1 << 16));
    io::stdin().take(1 << 16).read_to_end(&mut text)?;
    unsafe {
        libc::setsid();
        libc::prctl(libc::PR_SET_NAME, c"ayn".as_ptr(), 0, 0, 0);
    }
    let (conn, number) = x11rb::connect(None)?;
    let root = conn.setup().roots[number].root;
    let atom = |name: &str| Ok::<_, x11rb::errors::ReplyError>(
        conn.intern_atom(false, name.as_bytes())?.reply()?.atom,
    );
    let clipboard = atom("CLIPBOARD")?;
    let targets = atom("TARGETS")?;
    let kinds = [
        atom("UTF8_STRING")?,
        atom("text/plain;charset=utf-8")?,
        atom("text/plain")?,
        atom("TEXT")?,
        AtomEnum::STRING.into(),
    ];
    let id = conn.generate_id()?;
    let (class, look) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
    conn.create_window(0, id, root, 0, 0, 1, 1, 0, class, COPY_FROM_PARENT, &look)?;
    conn.set_selection_owner(id, clipboard, CURRENT_TIME)?;
    if conn.get_selection_owner(clipboard)?.reply()?.owner != id {
        return Err("another program took the clipboard".into());
    }
    let mut out = io::stdout();
    out.write_all(b"\n")?;
    out.flush()?;
    loop {
        match conn.wait_for_event()? {
            Event::SelectionClear(_) => return Ok(()),
            Event::SelectionRequest(ask) => {
                let into = if ask.property == NONE { ask.target } else { ask.property };
                let to = ask.requestor;
                let replace = PropMode::REPLACE;
                let known = ask.target == targets || kinds.contains(&ask.target);
                if ask.target == targets {
                    let all = [&[targets], &kinds[..]].concat();
                    conn.change_property32(replace, to, into, AtomEnum::ATOM, &all)?;
                } else if known {
                    conn.change_property8(replace, to, into, ask.target, &text)?;
                }
                let answer = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: ask.time,
                    requestor: to,
                    selection: ask.selection,
                    target: ask.target,
                    property: if known { into } else { NONE },
                };
                conn.send_event(false, to, EventMask::NO_EVENT, answer)?;
                conn.flush()?;
            }
            _ => {}
        }
    }
}
