use std::ffi::{CStr, CString, c_char, c_int, c_uchar, c_void};
use std::ptr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub background: [u8; 3],
    pub foreground: [u8; 3],
    pub border: [u8; 3],
    pub accent: [u8; 3],
}

impl Default for Style {
    fn default() -> Self {
        Self {
            background: [0x2a, 0x28, 0x26],
            foreground: [0x93, 0x87, 0x7c],
            border: [0x5e, 0x5b, 0x56],
            accent: [0xc8, 0xa4, 0x6b],
        }
    }
}

fn color(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii())?;
    let part = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

impl Style {
    pub fn from_resources(resources: &str) -> Self {
        let mut style = Self::default();
        for (key, value) in resources.lines().filter_map(|l| l.split_once(':')) {
            let slot = match key.trim() {
                "dmenu.background" => &mut style.background,
                "dmenu.foreground" => &mut style.foreground,
                "dmenu.bordercolor" => &mut style.border,
                "dwm.accentcolor" => &mut style.accent,
                _ => continue,
            };
            *slot = color(value.trim()).unwrap_or(*slot);
        }
        style
    }
}

pub fn dpi(resources: &str, height: u16, millimeters: u16) -> f32 {
    let set = resources.lines().find_map(|l| l.strip_prefix("Xft.dpi:")?.trim().parse().ok());
    set.unwrap_or(height as f32 * 25.4 / millimeters.max(1) as f32)
}

unsafe extern "C" {
    fn FcNameParse(name: *const c_uchar) -> *mut c_void;
    fn FcConfigSubstitute(config: *mut c_void, pattern: *mut c_void, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(pattern: *mut c_void);
    fn FcFontMatch(config: *mut c_void, pattern: *mut c_void, result: *mut c_int) -> *mut c_void;
    fn FcPatternGetString(
        pattern: *const c_void,
        object: *const c_char,
        n: c_int,
        value: *mut *mut c_uchar,
    ) -> c_int;
    fn FcPatternDestroy(pattern: *mut c_void);
}

pub fn font_file(name: &str) -> Option<String> {
    let name = CString::new(name).ok()?;
    unsafe {
        let pattern = FcNameParse(name.as_ptr().cast());
        if pattern.is_null() {
            return None;
        }
        FcConfigSubstitute(ptr::null_mut(), pattern, 0);
        FcDefaultSubstitute(pattern);
        let mut result = 0;
        let found = FcFontMatch(ptr::null_mut(), pattern, &mut result);
        FcPatternDestroy(pattern);
        if found.is_null() {
            return None;
        }
        let mut value = ptr::null_mut();
        let ok = FcPatternGetString(found, c"file".as_ptr(), 0, &mut value) == 0;
        let file = ok.then(|| CStr::from_ptr(value.cast()).to_string_lossy().into_owned());
        FcPatternDestroy(found);
        file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_xresources() {
        let text = "dmenu.background:\t#1c2023\ndmenu.foreground:\tnonsense\nXft.dpi:\t120\n";
        let style = Style::from_resources(text);
        assert_eq!(style.background, [0x1c, 0x20, 0x23]);
        assert_eq!(style.foreground, Style::default().foreground);
        assert_eq!(dpi(text, 1080, 285), 120.0);
        assert_eq!(dpi("", 1080, 285).round(), 96.0);
    }

    #[test]
    fn finds_a_font() {
        assert!(font_file("monospace").is_some());
    }
}
