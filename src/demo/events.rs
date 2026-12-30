use serde::Serialize;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

pub const PRESS: &str = "press";
pub const RELEASE: &str = "release";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkKind {
    Stdout,
    File,
}

enum Sink {
    Stdout,
    File(fs::File),
}

pub struct EventLog {
    sink: Sink,
    started: Instant,
    display: String,
}

impl EventLog {
    pub fn open(path: Option<&Path>, display: String) -> io::Result<Self> {
        let sink = match path {
            None => Sink::Stdout,
            Some(path) => Sink::File(fs::File::create(path)?),
        };
        Ok(Self {
            sink,
            started: Instant::now(),
            display,
        })
    }

    fn timestamp_ns(&self) -> u64 {
        self.started.elapsed().as_nanos() as u64
    }

    fn write_line(&mut self, line: &Line) -> io::Result<()> {
        let text = serde_json::to_string(line).map_err(io::Error::other)?;
        let sink: &mut dyn Write = match &mut self.sink {
            Sink::Stdout => &mut io::stdout().lock(),
            Sink::File(file) => file,
        };
        sink.write_all(text.as_bytes())?;
        sink.write_all(b"\n")?;
        sink.flush()
    }

    pub fn map(&mut self, window: u64) -> io::Result<()> {
        self.write_line(&Line {
            event: "map",
            window: Some(window),
            ..Line::bare(self.timestamp_ns(), &self.display)
        })
    }

    pub fn key(&mut self, phase: &str, keysym: &str, mods: &[&str]) -> io::Result<()> {
        self.write_line(&Line {
            event: "key",
            phase: Some(phase.to_string()),
            keysym: Some(keysym.to_string()),
            mods: Some(mods.iter().map(|name| name.to_string()).collect()),
            ..Line::bare(self.timestamp_ns(), &self.display)
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) -> io::Result<()> {
        self.write_line(&Line {
            event: "resize",
            width: Some(width),
            height: Some(height),
            ..Line::bare(self.timestamp_ns(), &self.display)
        })
    }

    pub fn pointer(&mut self, button: &str, phase: &str) -> io::Result<()> {
        self.write_line(&Line {
            event: "pointer",
            button: Some(button.to_string()),
            phase: Some(phase.to_string()),
            ..Line::bare(self.timestamp_ns(), &self.display)
        })
    }

    pub fn close(&mut self, reason: &'static str) -> io::Result<()> {
        self.write_line(&Line {
            event: "close",
            reason: Some(reason),
            ..Line::bare(self.timestamp_ns(), &self.display)
        })
    }

    pub fn exit(&mut self, code: i32) -> io::Result<()> {
        self.write_line(&Line {
            event: "exit",
            code: Some(code),
            ..Line::bare(self.timestamp_ns(), &self.display)
        })
    }
}

#[derive(Debug, Serialize)]
struct Line {
    event: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keysym: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mods: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    button: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<u64>,
    timestamp_ns: u64,
    display: String,
}

impl Line {
    fn bare(timestamp_ns: u64, display: &str) -> Self {
        Self {
            event: "",
            phase: None,
            keysym: None,
            mods: None,
            button: None,
            reason: None,
            width: None,
            height: None,
            code: None,
            window: None,
            timestamp_ns,
            display: display.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(record: &Line) -> String {
        serde_json::to_string(record).expect("serialize line")
    }

    fn line(event: &'static str, timestamp_ns: u64) -> Line {
        let mut line = Line::bare(timestamp_ns, ":207");
        line.event = event;
        line
    }

    #[test]
    fn key_lines_match_the_documented_schema() {
        let mut line = line("key", 123);
        line.phase = Some(PRESS.to_string());
        line.keysym = Some("a".to_string());
        line.mods = Some(vec!["shift".to_string()]);
        assert_eq!(
            encode(&line),
            "{\"event\":\"key\",\"phase\":\"press\",\"keysym\":\"a\",\"mods\":[\"shift\"],\"timestamp_ns\":123,\"display\":\":207\"}"
        );
    }

    #[test]
    fn resize_lines_carry_width_and_height() {
        let mut line = line("resize", 456);
        line.width = Some(640);
        line.height = Some(400);
        assert_eq!(
            encode(&line),
            "{\"event\":\"resize\",\"width\":640,\"height\":400,\"timestamp_ns\":456,\"display\":\":207\"}"
        );
    }

    #[test]
    fn bare_lines_only_carry_event_timestamp_and_display() {
        assert_eq!(
            encode(&line("map", 1)),
            "{\"event\":\"map\",\"timestamp_ns\":1,\"display\":\":207\"}"
        );
    }

    #[test]
    fn close_and_exit_lines_carry_reason_and_code() {
        let mut closed = line("close", 9);
        closed.reason = Some("delete-window");
        assert_eq!(
            encode(&closed),
            "{\"event\":\"close\",\"reason\":\"delete-window\",\"timestamp_ns\":9,\"display\":\":207\"}"
        );
        let mut exited = line("exit", 10);
        exited.code = Some(0);
        assert_eq!(
            encode(&exited),
            "{\"event\":\"exit\",\"code\":0,\"timestamp_ns\":10,\"display\":\":207\"}"
        );
    }

    #[test]
    fn event_log_writes_json_lines_in_order() {
        let path =
            std::env::temp_dir().join(format!("satuk-demo-events-{}.jsonl", std::process::id()));
        let mut log = EventLog::open(Some(&path), ":209".to_string()).expect("open log");
        log.map(42).expect("write map");
        log.key(PRESS, "a", &["shift"]).expect("write key");
        log.resize(300, 200).expect("write resize");
        log.close("delete-window").expect("write close");
        log.exit(0).expect("write exit");
        let text = fs::read_to_string(&path).expect("read log");
        let _ = fs::remove_file(&path);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5, "{text}");
        assert!(lines[0].contains("\"event\":\"map\"") && lines[0].contains("\"window\":42"));
        assert!(lines[1].contains("\"event\":\"key\"") && lines[1].contains("\"keysym\":\"a\""));
        assert!(lines[2].contains("\"event\":\"resize\"") && lines[2].contains("\"width\":300"));
        assert!(lines[3].contains("\"event\":\"close\""));
        assert!(lines[4].contains("\"event\":\"exit\"") && lines[4].contains("\"code\":0"));
        assert!(text.contains("\"display\":\":209\""));
    }

    #[test]
    fn event_log_timestamps_are_monotonic() {
        let path =
            std::env::temp_dir().join(format!("satuk-demo-monotonic-{}.jsonl", std::process::id()));
        let mut log = EventLog::open(Some(&path), ":210".to_string()).expect("open log");
        for _ in 0..5 {
            log.map(1).expect("write map");
        }
        let text = fs::read_to_string(&path).expect("read log");
        let _ = fs::remove_file(&path);
        let stamps: Vec<u64> = text
            .lines()
            .map(|line| line.rsplit("\"timestamp_ns\":").next().expect("split"))
            .map(|tail| {
                tail.split(',')
                    .next()
                    .and_then(|value| value.parse().ok())
                    .expect("parse timestamp")
            })
            .collect();
        for window in stamps.windows(2) {
            assert!(window[1] >= window[0]);
        }
    }

    #[test]
    fn phase_constants_are_the_documented_names() {
        assert_eq!(PRESS, "press");
        assert_eq!(RELEASE, "release");
    }
}
