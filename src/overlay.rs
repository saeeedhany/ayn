#[cfg(feature = "wayland")]
mod wayland;
#[cfg(feature = "x11")]
mod x11;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::{Receiver, TryRecvError};
use xkbcommon::xkb::{self, Keysym};
use zeroize::Zeroizing;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

pub fn request_shutdown() {
    SHUTDOWN.store(true, Ordering::Relaxed);
}

pub fn shutdown_requested() -> bool {
    SHUTDOWN.load(Ordering::Relaxed)
}

use crate::capture::CaptureError;
use crate::config::Config;
use crate::input::{Edit, Input};
use crate::matcher::{Query, copy, search};
use crate::others::Others;
use crate::reader::ReadEvent;
use crate::scene::Scene;
use crate::Line;
#[cfg(feature = "wayland")]
use crate::Match;

#[derive(Debug)]
pub enum OverlayError {
    AlreadyOpen,
    KeyboardBusy,
    Keyboard,
    Fonts,
    Copy,
    Capture(CaptureError),
    #[cfg(feature = "x11")]
    X11(String),
    #[cfg(feature = "wayland")]
    Wayland(String),
    NoDisplay,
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
            #[cfg(feature = "x11")]
            Self::X11(e) => write!(f, "display error: {e}"),
            #[cfg(feature = "wayland")]
            Self::Wayland(e) => write!(f, "display error: {e}"),
            Self::NoDisplay => write!(f, "no supported display server found"),
        }
    }
}

impl std::error::Error for OverlayError {}

impl From<CaptureError> for OverlayError {
    fn from(e: CaptureError) -> Self {
        Self::Capture(e)
    }
}

#[cfg(feature = "x11")]
impl<E: Into<x11rb::errors::ReplyOrIdError>> From<E> for OverlayError {
    fn from(e: E) -> Self {
        Self::X11(e.into().to_string())
    }
}

pub(super) enum Key {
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

pub(super) fn decode_key(
    state: &xkb::State,
    code: xkb::Keycode,
    ctrl: bool,
    alt: bool,
    shift: bool,
    super_held: bool,
) -> Key {
    let key = state.key_get_one_sym(code);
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
        let keymap = state.get_keymap();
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
    let text = state.key_get_utf8(code);
    let typed = !text.is_empty() && !text.chars().any(char::is_control);
    if typed && !super_held {
        Key::Edit(Edit::Insert(text))
    } else {
        Key::Other
    }
}

#[cfg(feature = "wayland")]
pub(super) struct Hidden {
    lines: Vec<Line>,
    choice: Option<Match>,
}

pub(super) struct Session {
    pub scene: Scene,
    pub lines: Vec<Line>,
    pub input: Input,
    pub query: Query,
    pub regex: bool,
    pub others: Others,
}

impl Session {
    pub fn refresh(&mut self) {
        let blank = self.input.text().trim().is_empty();
        let list = self.others.shown.then(|| self.others.list(&self.query, blank));
        self.scene.set_list(list);
        let hits = search(&self.lines, &self.query);
        self.scene.update(&self.input, hits.iter().map(|h| h.found).collect());
    }

    pub fn ask(&mut self) {
        let text = self.input.text();
        let query = if self.regex { Query::pattern(text) } else { Some(Query::words(text)) };
        self.scene.set_pattern(self.regex.then_some(query.is_some()));
        if let Some(query) = query {
            self.query = query;
        }
        self.refresh();
    }

    pub fn edit(&mut self, edit: Edit) {
        self.input.apply(edit);
        self.ask();
    }

    #[cfg(feature = "wayland")]
    pub fn hide_matches(&mut self) -> Hidden {
        let hidden = Hidden { choice: self.scene.choice(), lines: std::mem::take(&mut self.lines) };
        self.refresh();
        hidden
    }

    #[cfg(feature = "wayland")]
    pub fn show_matches(&mut self, hidden: Hidden) {
        self.lines = hidden.lines;
        self.refresh();
        self.scene.set_choice(&self.input, hidden.choice);
    }

    pub fn choose(&mut self, back: bool) {
        if self.others.shown {
            self.others.choose(&self.query, back);
            self.refresh();
        } else {
            self.scene.choose(&self.input, back);
        }
    }

    #[cfg(feature = "x11")]
    pub fn show_others(&mut self) {
        self.others.shown = !self.others.shown;
        self.refresh();
    }

    pub fn switch(&mut self) {
        self.regex = !self.regex;
        self.query = Query::words("");
        self.ask();
    }

    pub fn copied(&self, line: bool) -> Option<Zeroizing<String>> {
        let chosen = self.scene.chosen()?;
        let hits = search(&self.lines, &self.query);
        let hit = hits.iter().find(|h| h.found.rect == chosen)?;
        Some(copy(&self.lines, hit, line))
    }

    pub fn drain(&mut self, events: &Receiver<ReadEvent>) -> bool {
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

pub fn has_wayland_display() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

pub fn has_x11_display() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

pub fn run(config: Config) -> Result<(), OverlayError> {
    #[cfg(feature = "wayland")]
    if has_wayland_display() {
        return wayland::run(config);
    }
    #[cfg(feature = "x11")]
    if has_x11_display() {
        return x11::run(config);
    }
    Err(OverlayError::NoDisplay)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with_layouts(layouts: &str) -> xkb::State {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &ctx,
            "evdev",
            "pc105",
            layouts,
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("xkb keymap");
        xkb::State::new(&keymap)
    }

    #[test]
    fn decode_key_handles_navigation_and_ctrl_shortcuts() {
        let state = state_with_layouts("us");
        // evdev Escape=1 (+8=9), Tab=15 (+8=23), Return=28 (+8=36), c=46 (+8=54), r=19 (+8=27), o=24 (+8=32)
        assert!(matches!(decode_key(&state, xkb::Keycode::new(9), false, false, false, false), Key::Close));
        assert!(matches!(decode_key(&state, xkb::Keycode::new(23), false, false, false, false), Key::Choose { back: false }));
        assert!(matches!(decode_key(&state, xkb::Keycode::new(23), false, false, true, false), Key::Choose { back: true }));
        assert!(matches!(decode_key(&state, xkb::Keycode::new(36), true, false, false, false), Key::Go { click: true }));
        assert!(matches!(decode_key(&state, xkb::Keycode::new(54), true, false, false, false), Key::Copy { line: false }));
        assert!(matches!(decode_key(&state, xkb::Keycode::new(54), true, false, true, false), Key::Copy { line: true }));
        assert!(matches!(decode_key(&state, xkb::Keycode::new(27), true, false, false, false), Key::Pattern));
        assert!(matches!(decode_key(&state, xkb::Keycode::new(32), true, false, false, false), Key::Others));
    }

    #[test]
    fn decode_key_handles_arabic_layout_and_latin_shortcuts() {
        let mut state = state_with_layouts("us,ara");
        // Switch active group to Arabic (group 1)
        state.update_mask(0, 0, 0, 0, 0, 1);
        // Key 'h' (evdev 35 -> xkb 43) types Arabic 'ا'
        match decode_key(&state, xkb::Keycode::new(43), false, false, false, false) {
            Key::Edit(Edit::Insert(s)) => assert_eq!(s, "ا"),
            _ => panic!("expected Arabic letter insertion"),
        }
        // Ctrl+C (evdev 46 -> xkb 54) still maps to Copy even while on Arabic layout
        assert!(matches!(decode_key(&state, xkb::Keycode::new(54), true, false, false, false), Key::Copy { line: false }));
    }
}
