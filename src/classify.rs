use std::collections::BTreeMap;
use std::fs;
use std::thread;
use std::time::Duration;

const MAX_ANCESTORS: usize = 32;
const X_SERVER_NAMES: &[&str] = &["X", "Xorg", "Xvfb", "Xwayland"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Wayland,
    X11,
    Xwayland,
    Unknown,
}

impl SessionKind {
    pub fn label(self) -> &'static str {
        match self {
            SessionKind::Wayland => "wayland",
            SessionKind::X11 => "x11",
            SessionKind::Xwayland => "xwayland",
            SessionKind::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Classification {
    pub kind: SessionKind,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct XServerInfo {
    pub pid: i32,
    pub name: String,
}

pub fn classify_pid(pid: i32) -> Classification {
    let vars = read_environ(pid);
    let mut x_server = None;
    let mut wayland_ancestor = false;
    if let Some(map) = vars.as_ref()
        && let Some(display) = map.get("DISPLAY").filter(|value| !value.is_empty())
        && let Some(number) = display_number(display)
    {
        x_server = find_x_server(number);
        if let Some(info) = x_server.as_ref() {
            wayland_ancestor = has_wayland_ancestor(info.pid, MAX_ANCESTORS);
        }
    }
    decide(vars.as_ref(), x_server, wayland_ancestor)
}

pub fn classify_self() -> Classification {
    classify_pid(std::process::id() as i32)
}

pub fn decide(
    vars: Option<&BTreeMap<String, String>>,
    x_server: Option<XServerInfo>,
    wayland_ancestor: bool,
) -> Classification {
    let Some(map) = vars else {
        return Classification {
            kind: SessionKind::Unknown,
            reasons: vec!["process environment is unreadable".to_string()],
        };
    };
    if map
        .get("WAYLAND_DISPLAY")
        .is_some_and(|value| !value.is_empty())
    {
        return Classification {
            kind: SessionKind::Wayland,
            reasons: vec!["WAYLAND_DISPLAY is set".to_string()],
        };
    }
    let Some(display) = map.get("DISPLAY").filter(|value| !value.is_empty()) else {
        return Classification {
            kind: SessionKind::Unknown,
            reasons: vec!["neither WAYLAND_DISPLAY nor DISPLAY is set".to_string()],
        };
    };
    let Some(number) = display_number(display) else {
        return Classification {
            kind: SessionKind::Unknown,
            reasons: vec![format!("DISPLAY value {display} has no display number")],
        };
    };
    let Some(info) = x_server else {
        return Classification {
            kind: SessionKind::X11,
            reasons: vec![format!(
                "display :{number} has no discoverable X server and no Wayland indicator is set"
            )],
        };
    };
    if info.name.eq_ignore_ascii_case("Xwayland") {
        return Classification {
            kind: SessionKind::Xwayland,
            reasons: vec![format!(
                "X server {} for display :{} is {}",
                info.pid, number, info.name
            )],
        };
    }
    if wayland_ancestor {
        return Classification {
            kind: SessionKind::Xwayland,
            reasons: vec![format!(
                "X server {} for display :{} has a Wayland compositor ancestor",
                info.pid, number
            )],
        };
    }
    Classification {
        kind: SessionKind::X11,
        reasons: vec![format!(
            "X server {} for display :{} is {} without Wayland ancestry",
            info.pid, number, info.name
        )],
    }
}

pub fn read_environ(pid: i32) -> Option<BTreeMap<String, String>> {
    let mut attempts = 0;
    loop {
        let text = fs::read_to_string(format!("/proc/{pid}/environ")).ok()?;
        let map = parse_environ(&text);
        if !map.is_empty() || attempts >= 5 {
            return Some(map);
        }
        attempts += 1;
        thread::sleep(Duration::from_millis(100));
    }
}

pub fn parse_environ(text: &str) -> BTreeMap<String, String> {
    text.split('\0')
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            entry
                .split_once('=')
                .map(|(name, value)| (name.to_string(), value.to_string()))
        })
        .collect()
}

pub fn display_number(display: &str) -> Option<u32> {
    let after_colon = display.rsplit(':').next()?;
    let head = after_colon.split('.').next()?;
    head.parse::<u32>().ok()
}

pub fn find_x_server(display: u32) -> Option<XServerInfo> {
    let entries = fs::read_dir("/proc").ok()?;
    let mut candidates: Vec<(i32, String)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(comm) = fs::read_to_string(format!("/proc/{pid}/comm")) else {
            continue;
        };
        let comm = comm.trim_end_matches('\n').to_string();
        if !X_SERVER_NAMES.contains(&comm.as_str()) {
            continue;
        }
        let Ok(cmdline) = fs::read_to_string(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        if cmdline
            .split('\0')
            .any(|argument| argument_names_display(argument, display))
        {
            candidates.push((pid, comm));
        }
    }
    candidates.sort();
    candidates.first().map(|(pid, name)| XServerInfo {
        pid: *pid,
        name: name.clone(),
    })
}

fn argument_names_display(argument: &str, display: u32) -> bool {
    let Some(rest) = argument.strip_prefix(':') else {
        return false;
    };
    let head = rest.split('.').next().unwrap_or("");
    head == display.to_string()
}

fn has_wayland_ancestor(mut pid: i32, max_depth: usize) -> bool {
    for _ in 0..max_depth {
        let Some(parent) = parent_pid(pid) else {
            return false;
        };
        if parent <= 1 {
            return false;
        }
        pid = parent;
        if let Some(map) = read_environ(pid)
            && map
                .get("WAYLAND_DISPLAY")
                .is_some_and(|value| !value.is_empty())
        {
            return true;
        }
    }
    false
}

fn parent_pid(pid: i32) -> Option<i32> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = text.rfind(')')?;
    let fields: Vec<&str> = text[close + 1..].split_whitespace().collect();
    fields.get(1)?.parse::<i32>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn wayland_display_set_means_wayland() {
        let map = vars(&[("WAYLAND_DISPLAY", "wayland-0")]);
        let result = decide(Some(&map), None, false);
        assert_eq!(result.kind, SessionKind::Wayland);
        assert!(result.reasons[0].contains("WAYLAND_DISPLAY"));
    }

    #[test]
    fn neither_variable_means_unknown() {
        let map = vars(&[("HOME", "/somewhere")]);
        assert_eq!(decide(Some(&map), None, false).kind, SessionKind::Unknown);
        assert_eq!(decide(None, None, false).kind, SessionKind::Unknown);
    }

    #[test]
    fn only_display_without_wayland_evidence_means_x11() {
        let map = vars(&[("DISPLAY", ":42")]);
        assert_eq!(decide(Some(&map), None, false).kind, SessionKind::X11);
        let server = XServerInfo {
            pid: 7,
            name: "Xvfb".to_string(),
        };
        let result = decide(Some(&map), Some(server), false);
        assert_eq!(result.kind, SessionKind::X11);
        assert!(result.reasons[0].contains("without Wayland ancestry"));
    }

    #[test]
    fn xwayland_server_rejects_native_x11_label() {
        let map = vars(&[("DISPLAY", ":42")]);
        let server = XServerInfo {
            pid: 9,
            name: "Xwayland".to_string(),
        };
        let result = decide(Some(&map), Some(server), false);
        assert_eq!(result.kind, SessionKind::Xwayland);
        assert!(result.reasons[0].contains("Xwayland"));
    }

    #[test]
    fn wayland_ancestor_of_x_server_rejects_native_x11_label() {
        let map = vars(&[("DISPLAY", ":42")]);
        let server = XServerInfo {
            pid: 9,
            name: "Xorg".to_string(),
        };
        let result = decide(Some(&map), Some(server), true);
        assert_eq!(result.kind, SessionKind::Xwayland);
        assert!(result.reasons[0].contains("ancestor"));
    }

    #[test]
    fn empty_wayland_display_is_ignored() {
        let map = vars(&[("WAYLAND_DISPLAY", ""), ("DISPLAY", ":42")]);
        assert_eq!(decide(Some(&map), None, false).kind, SessionKind::X11);
    }

    #[test]
    fn display_without_number_is_unknown() {
        let map = vars(&[("DISPLAY", "weird")]);
        let result = decide(Some(&map), None, false);
        assert_eq!(result.kind, SessionKind::Unknown);
    }

    #[test]
    fn display_numbers_are_parsed() {
        assert_eq!(display_number(":0"), Some(0));
        assert_eq!(display_number(":200"), Some(200));
        assert_eq!(display_number(":10.0"), Some(10));
        assert_eq!(display_number("host:3"), Some(3));
        assert_eq!(display_number("unix:201.0"), Some(201));
        assert_eq!(display_number("junk"), None);
    }

    #[test]
    fn environ_entries_are_parsed() {
        let map = parse_environ("A=1\0B=two words\0\0novalue\0");
        assert_eq!(map.get("A").map(String::as_str), Some("1"));
        assert_eq!(map.get("B").map(String::as_str), Some("two words"));
        assert!(!map.contains_key("novalue"));
    }
}
