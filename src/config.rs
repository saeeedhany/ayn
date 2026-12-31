use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::style::{Style, color, is_resource, resolve};

pub const OPTIONS: &str = "\
      --font LIST            fonts, best first, separated by commas
      --position WHERE       top, bottom, top-left, top-center, top-right,
                             bottom-left, bottom-center or bottom-right
      --width PIXELS         width, unless the bar spans the monitor
      --gap PIXELS           space at the sides
      --offset PIXELS        space above or below the bar
      --border PIXELS        border thickness
      --background COLOR     #rrggbb, or the name of an Xresources entry
      --foreground COLOR
      --border-color COLOR
      --accent COLOR         color of the marks
      --match MARK           fill, outline or underline
      --near MARK            the same, or off
      --regex yes|no         start with patterns on, Ctrl+R turns them on and off
      --count yes|no         show how many matches there are
      --avoid yes|no         move the bar when it would hide a match
      --windows yes|no       let Ctrl+O search the other windows
      --languages LIST       Tesseract languages, main one first
      --idle SECONDS         close after this long without typing, 0 for never";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Full,
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Fill,
    Outline,
    Underline,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub pattern: String,
    pub points: Option<f32>,
    pub embolden: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub fonts: Vec<FontSpec>,
    pub bottom: bool,
    pub side: Side,
    pub width: i32,
    pub gap: i32,
    pub offset: i32,
    pub border: i32,
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub border_color: Option<String>,
    pub accent: Option<String>,
    pub exact: Mark,
    pub near: Option<Mark>,
    pub regex: bool,
    pub count: bool,
    pub avoid: bool,
    pub windows: bool,
    pub languages: Vec<String>,
    pub idle: Option<Duration>,
    pub problems: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            fonts: vec![FontSpec {
                pattern: "monospace".into(),
                points: Some(10.0),
                embolden: false,
            }],
            bottom: false,
            side: Side::Full,
            width: 500,
            gap: 0,
            offset: 0,
            border: 0,
            background: None,
            foreground: None,
            border_color: None,
            accent: None,
            exact: Mark::Fill,
            near: Some(Mark::Outline),
            regex: false,
            count: true,
            avoid: true,
            windows: true,
            languages: vec!["eng".into()],
            idle: Some(Duration::from_secs(120)),
            problems: Vec::new(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Start {
    Open(Box<Config>),
    Help,
    Version,
}

fn number(value: &str) -> Result<i32, String> {
    let n: i32 = value.parse().map_err(|_| "expected a whole number".to_string())?;
    (0..=10_000).contains(&n).then_some(n).ok_or("expected 0 to 10000".into())
}

fn yes(value: &str) -> Result<bool, String> {
    match value {
        "yes" | "true" | "on" => Ok(true),
        "no" | "false" | "off" => Ok(false),
        _ => Err("expected yes or no".into()),
    }
}

fn mark(value: &str) -> Result<Mark, String> {
    match value {
        "fill" => Ok(Mark::Fill),
        "outline" => Ok(Mark::Outline),
        "underline" => Ok(Mark::Underline),
        _ => Err("expected fill, outline or underline".into()),
    }
}

fn paint(value: &str) -> Result<Option<String>, String> {
    if color(value).is_some() || is_resource(value) {
        Ok(Some(value.into()))
    } else {
        Err("expected a color like #1c2023 or an Xresources name".into())
    }
}

fn font(value: &str) -> Result<FontSpec, String> {
    let mut spec = FontSpec { pattern: String::new(), points: None, embolden: false };
    for (i, part) in value.trim().split(':').enumerate() {
        if let Some(size) = part.strip_prefix("size=") {
            let size = size.parse().ok().filter(|s| (4.0..=100.0).contains(s));
            spec.points = Some(size.ok_or("expected a font size from 4 to 100")?);
        } else if let Some(on) = part.strip_prefix("embolden=") {
            spec.embolden = yes(on)?;
        } else {
            if i > 0 {
                spec.pattern.push(':');
            }
            spec.pattern.push_str(part);
        }
    }
    if spec.pattern.is_empty() { Err("expected a font name".into()) } else { Ok(spec) }
}

fn is_language(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Config {
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "font" => {
                let mut fonts = value.split(',').map(font).collect::<Result<Vec<_>, _>>()?;
                fonts[0].points.get_or_insert(10.0);
                self.fonts = fonts;
            }
            "position" => {
                let (edge, side) = value.split_once('-').unwrap_or((value, ""));
                let bottom = match edge {
                    "top" => false,
                    "bottom" => true,
                    _ => return Err("expected a position like top or top-right".into()),
                };
                self.side = match side {
                    "" => Side::Full,
                    "left" => Side::Left,
                    "center" => Side::Center,
                    "right" => Side::Right,
                    _ => return Err("expected a position like top or top-right".into()),
                };
                self.bottom = bottom;
            }
            "width" => self.width = number(value)?.max(50),
            "gap" => self.gap = number(value)?,
            "offset" => self.offset = number(value)?,
            "border" => self.border = number(value)?.min(50),
            "background" => self.background = paint(value)?,
            "foreground" => self.foreground = paint(value)?,
            "border-color" => self.border_color = paint(value)?,
            "accent" => self.accent = paint(value)?,
            "match" => self.exact = mark(value)?,
            "near" if value == "off" => self.near = None,
            "near" => self.near = Some(mark(value)?),
            "regex" => self.regex = yes(value)?,
            "count" => self.count = yes(value)?,
            "avoid" => self.avoid = yes(value)?,
            "windows" => self.windows = yes(value)?,
            "languages" => {
                let names: Vec<String> = value
                    .split(|c: char| c.is_whitespace() || c == ',' || c == '+')
                    .filter(|n| !n.is_empty())
                    .map(String::from)
                    .collect();
                if names.is_empty() || !names.iter().all(|n| is_language(n)) {
                    return Err("expected languages like eng ara".into());
                }
                self.languages = names;
            }
            "idle" => {
                let seconds = number(value)? as u64;
                self.idle = (seconds > 0).then(|| Duration::from_secs(seconds));
            }
            _ => return Err("unknown option".into()),
        }
        Ok(())
    }

    fn read(&mut self, text: &str) {
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let result = match line.split_once('=') {
                Some((key, value)) => self.set(key.trim(), value.trim()),
                None => Err("expected name = value".into()),
            };
            if let Err(problem) = result {
                self.problems.push(format!("config line {}: {problem}", i + 1));
            }
        }
    }

    pub fn style(&self, resources: &str) -> Style {
        let base = Style::default();
        let pick = |set: &Option<String>, otherwise| {
            set.as_ref().and_then(|v| resolve(v, resources)).unwrap_or(otherwise)
        };
        Style {
            background: pick(&self.background, base.background),
            foreground: pick(&self.foreground, base.foreground),
            border: pick(&self.border_color, base.border),
            accent: pick(&self.accent, base.accent),
        }
    }
}

fn default_path() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let dir = set("XDG_CONFIG_HOME").or_else(|| Some(set("HOME")?.join(".config")))?;
    Some(dir.join("ayn/config"))
}

pub fn start(args: impl IntoIterator<Item = String>) -> Result<Start, String> {
    let mut args = args.into_iter();
    let mut flags: Vec<(String, String)> = Vec::new();
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Start::Help),
            "-v" | "--version" => return Ok(Start::Version),
            _ => {}
        }
        let flag = arg.strip_prefix("--").ok_or(format!("unexpected argument: {arg}"))?;
        let (key, value) = match flag.split_once('=') {
            Some((key, value)) => (key.to_string(), value.to_string()),
            None => {
                let value = args.next().ok_or(format!("--{flag} needs a value"))?;
                (flag.to_string(), value)
            }
        };
        if key == "config" {
            path = Some(PathBuf::from(value));
        } else {
            flags.push((key, value));
        }
    }
    let mut config = Config::default();
    if let Some(path) = &path {
        let text = std::fs::read_to_string(path);
        config.read(&text.map_err(|e| format!("{}: {e}", path.display()))?);
    } else if let Some(path) = default_path().filter(|p| Path::exists(p)) {
        match std::fs::read_to_string(&path) {
            Ok(text) => config.read(&text),
            Err(_) => config.problems.push("the config file could not be read".into()),
        }
    }
    for (key, value) in &flags {
        config.set(key, value).map_err(|e| format!("--{key}: {e}"))?;
    }
    Ok(Start::Open(Box::new(config)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Config {
        let mut config = Config::default();
        config.read(text);
        config
    }

    #[test]
    fn example_file_is_valid_and_complete() {
        let text = include_str!("../config.example");
        assert_eq!(read(text), Config::default());
        let enabled: String = text
            .lines()
            .filter_map(|l| l.strip_prefix('#'))
            .filter(|l| !l.starts_with(' ') && l.contains(" = "))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(read(&enabled).problems, Vec::<String>::new());
        for line in OPTIONS.lines().filter_map(|l| l.trim().strip_prefix("--")) {
            let key = line.split(' ').next().unwrap();
            assert!(enabled.contains(&format!("{key} = ")), "{key}");
            assert!(include_str!("../ayn.1").contains(&key.replace('-', "\\-")), "{key}");
        }
    }

    #[test]
    fn reads_every_kind_of_value() {
        let c = read(
            "# mine\n\nfont = 0xProto Nerd Font:size=11, Kawkab Mono:weight=80:embolden=yes\n\
             position=bottom-center\naccent = #010203\nnear = off\nlanguages = eng, rus\nidle = 0\n",
        );
        assert_eq!(c.problems, Vec::<String>::new());
        assert_eq!(c.fonts[0].points, Some(11.0));
        assert_eq!(c.fonts[1].pattern, "Kawkab Mono:weight=80");
        assert!(c.fonts[1].embolden);
        assert!(c.bottom && c.side == Side::Center);
        assert_eq!(c.style("").accent, [1, 2, 3]);
        let c = read("accent = my.color\nborder-color = red");
        assert_eq!(c.style("my.color: #040506").accent, [4, 5, 6]);
        assert_eq!(c.style(""), Style::default());
        assert_eq!(c.problems.len(), 1);
        let c = read("font = 0xProto Nerd Font:size=11, Kawkab Mono:weight=80:embolden=yes\nposition = bottom-center\nnear = off\nlanguages = eng, rus\nidle = 0");
        assert_eq!((c.near, c.idle), (None, None));
        assert_eq!(c.languages, ["eng", "rus"]);
    }

    #[test]
    fn mistakes_name_their_line_and_keep_the_rest() {
        let c = read("width = wide\ncolour = red\nnonsense\nposition = middle\nlanguages = ../x\ngap = 7");
        assert_eq!(c.problems.len(), 5);
        assert!(c.problems[1].starts_with("config line 2: unknown option"));
        assert_eq!(c.gap, 7);
        assert_eq!((c.width, c.side), (500, Side::Full));
    }

    #[test]
    fn flags_win_over_the_file() {
        let path = std::env::temp_dir().join(format!("ayn-config-{}", std::process::id()));
        std::fs::write(&path, "gap = 7\nwidth = 300\n").unwrap();
        let file = format!("--config={}", path.display());
        let args = [file.as_str(), "--gap", "9"].map(String::from);
        let result = start(args);
        std::fs::remove_file(&path).unwrap();
        let Ok(Start::Open(c)) = result else { panic!() };
        assert_eq!((c.gap, c.width), (9, 300));
    }

    #[test]
    fn bad_flags_are_errors() {
        for args in [&["--gap"][..], &["--gap", "x"], &["--what", "1"], &["word"]] {
            assert!(start(args.iter().map(|a| a.to_string())).is_err(), "{args:?}");
        }
        assert_eq!(start(["--help".to_string()]), Ok(Start::Help));
    }
}
