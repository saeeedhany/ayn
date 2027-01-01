use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

const MAX_IPC_BUF: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HyprEventKind {
    MonitorChanged,
    ClearAndRescan,
    CheckRescan,
    Ignore,
}

pub fn hyprland_socket_path(name: &str) -> Option<PathBuf> {
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join("hypr").join(sig).join(name))
}

pub fn hyprland_focused_monitor() -> Option<String> {
    let path = hyprland_socket_path(".socket.sock")?;
    let mut stream = UnixStream::connect(path).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
    stream.write_all(b"j/monitors").ok()?;
    let mut buf = String::new();
    let _ = stream.take(MAX_IPC_BUF as u64).read_to_string(&mut buf).ok()?;
    parse_hyprland_focused_monitor(&buf)
}

pub fn parse_hyprland_focused_monitor(json: &str) -> Option<String> {
    let mut depth = 0usize;
    let mut obj_start = None;
    let mut in_str = false;
    let mut escape = false;
    for (i, ch) in json.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => {
                depth += 1;
                if depth == 1 {
                    obj_start = Some(i);
                }
            }
            '}' => {
                if depth == 1
                    && let Some(start) = obj_start.take()
                {
                    let obj = &json[start..=i];
                    if is_focused_monitor(obj) {
                        return extract_top_level_string(obj, "name");
                    }
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    None
}

fn is_focused_monitor(obj: &str) -> bool {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    for (i, ch) in obj.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            '"' if depth == 1 => {
                if let Some(rest) = obj[i..].strip_prefix("\"focused\"")
                    && let Some(rest) = rest.trim_start().strip_prefix(':')
                {
                    let val = rest.trim_start();
                    if let Some(after) = val.strip_prefix("true") {
                        return after
                            .chars()
                            .next()
                            .is_none_or(|c| matches!(c, ',' | '}' | ' ' | '\t' | '\n' | '\r'));
                    }
                }
                in_str = true;
            }
            '"' => in_str = true,
            _ => {}
        }
    }
    false
}

fn extract_top_level_string(obj: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    for (i, ch) in obj.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            '"' if depth == 1 => {
                if let Some(rest) = obj[i..].strip_prefix(&needle)
                    && let Some(rest) = rest.trim_start().strip_prefix(':')
                    && let Some(val_rest) = rest.trim_start().strip_prefix('"')
                {
                    let mut out = String::new();
                    let mut esc = false;
                    for c in val_rest.chars() {
                        if esc {
                            out.push(c);
                            esc = false;
                        } else if c == '\\' {
                            esc = true;
                        } else if c == '"' {
                            return Some(out);
                        } else {
                            out.push(c);
                        }
                    }
                }
                in_str = true;
            }
            '"' => in_str = true,
            _ => {}
        }
    }
    None
}

pub fn classify_hyprland_event(line: &str) -> HyprEventKind {
    let Some((event, _)) = line.split_once(">>") else {
        return HyprEventKind::Ignore;
    };
    match event {
        "focusedmon" | "focusedmonv2" => HyprEventKind::MonitorChanged,
        "workspace" | "workspacev2" | "openwindow" | "closewindow" | "movewindow"
        | "movewindowv2" | "fullscreen" | "changefloatingmode" | "activespecial" => {
            HyprEventKind::ClearAndRescan
        }
        "activewindow" | "activewindowv2" => HyprEventKind::CheckRescan,
        _ => HyprEventKind::Ignore,
    }
}

fn rank(kind: HyprEventKind) -> u8 {
    match kind {
        HyprEventKind::Ignore => 0,
        HyprEventKind::CheckRescan => 1,
        HyprEventKind::ClearAndRescan => 2,
        HyprEventKind::MonitorChanged => 3,
    }
}

pub struct HyprWatcher {
    stream: UnixStream,
    buf: String,
    pub closed: bool,
}

impl HyprWatcher {
    pub fn connect() -> Option<Self> {
        let path = hyprland_socket_path(".socket2.sock")?;
        let stream = UnixStream::connect(path).ok()?;
        let _ = stream.set_nonblocking(true);
        Some(Self { stream, buf: String::new(), closed: false })
    }

    pub fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    pub fn poll_events(&mut self) -> HyprEventKind {
        let mut strongest = HyprEventKind::Ignore;
        let mut chunk = [0u8; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.closed = true;
                    break;
                }
                Ok(n) => {
                    self.buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
                    if self.buf.len() > MAX_IPC_BUF {
                        self.buf.clear();
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.closed = true;
                    break;
                }
            }
        }
        while let Some(pos) = self.buf.find('\n') {
            let line = self.buf[..pos].trim_end_matches('\r');
            let kind = classify_hyprland_event(line);
            if rank(kind) > rank(strongest) {
                strongest = kind;
            }
            self.buf.drain(..=pos);
        }
        strongest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_focused_hyprland_monitor_and_ignores_nested_name() {
        let sample = r#"[
            {
                "id": 0,
                "name": "DP-1",
                "activeWorkspace": { "id": 1, "name": "1" },
                "focused": false
            },
            {
                "id": 1,
                "activeWorkspace": { "id": 2, "name": "wrong" },
                "name": "eDP-1",
                "focused": true
            }
        ]"#;
        assert_eq!(parse_hyprland_focused_monitor(sample).as_deref(), Some("eDP-1"));
        assert_eq!(parse_hyprland_focused_monitor("[]"), None);
        assert_eq!(parse_hyprland_focused_monitor(r#"[{"name":"x","focused":true_ish}]"#), None);
    }

    #[test]
    fn classifies_hyprland_socket_events() {
        assert_eq!(classify_hyprland_event("focusedmon>>eDP-1,2"), HyprEventKind::MonitorChanged);
        assert_eq!(classify_hyprland_event("focusedmonv2>>DP-1,3"), HyprEventKind::MonitorChanged);
        assert_eq!(classify_hyprland_event("workspace>>5"), HyprEventKind::ClearAndRescan);
        assert_eq!(classify_hyprland_event("workspacev2>>5,5"), HyprEventKind::ClearAndRescan);
        assert_eq!(classify_hyprland_event("closewindow>>5636"), HyprEventKind::ClearAndRescan);
        assert_eq!(classify_hyprland_event("activewindow>>kitty,zsh"), HyprEventKind::CheckRescan);
        assert_eq!(classify_hyprland_event("bell>>"), HyprEventKind::Ignore);
    }
}
