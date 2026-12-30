use crate::demo::compare::pressed_label;
use crate::demo::keys::keysym_for_name;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_EVENTS: usize = 10_000;
pub const MAX_AT_US: u64 = 600_000_000;
pub const MAX_NOTHING_US: u64 = 60_000_000;
const MAX_DIMENSION: u32 = 65_535;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceHeader {
    pub display_width: u32,
    pub display_height: u32,
    pub keyboard_layout: String,
    pub recorded_at: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum TraceEvent {
    #[serde(rename = "inject.press")]
    InjectPress { keysym: String, at_us: u64 },
    #[serde(rename = "inject.release")]
    InjectRelease { keysym: String, at_us: u64 },
    #[serde(rename = "expect.client.press")]
    ExpectClientPress { keysym: String },
    #[serde(rename = "expect.client.release")]
    ExpectClientRelease { keysym: String },
    #[serde(rename = "expect.nothing")]
    ExpectNothing { for_us: u64 },
    #[serde(rename = "resize")]
    Resize { width: u32, height: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    pub version: u32,
    pub header: TraceHeader,
    pub events: Vec<TraceEvent>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraceError {
    pub diagnostics: Vec<String>,
}

impl TraceError {
    fn single(message: String) -> Self {
        Self {
            diagnostics: vec![message],
        }
    }
}

impl fmt::Display for TraceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "trace rejected: {}", self.diagnostics.join("; "))
    }
}

impl std::error::Error for TraceError {}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordedInjection {
    pub pressed: bool,
    pub keysym: String,
    pub at_us: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub trace: Trace,
    pub unpaired: Vec<String>,
}

impl Trace {
    pub fn build(header: TraceHeader, events: Vec<TraceEvent>) -> Result<Self, TraceError> {
        let trace = Self {
            version: SCHEMA_VERSION,
            header,
            events,
        };
        trace.validate()?;
        Ok(trace)
    }

    pub fn validate(&self) -> Result<(), TraceError> {
        let mut diagnostics = Vec::new();
        if self.version != SCHEMA_VERSION {
            diagnostics.push(format!(
                "version: unsupported schema version {}; this harness records version {}",
                self.version, SCHEMA_VERSION
            ));
        }
        if self.events.len() > MAX_EVENTS {
            diagnostics.push(format!(
                "events: {} events exceed the bound of {}",
                self.events.len(),
                MAX_EVENTS
            ));
        }
        if self.header.display_width == 0 || self.header.display_height == 0 {
            diagnostics.push(format!(
                "header: display size {}x{} must have a non-zero width and height",
                self.header.display_width, self.header.display_height
            ));
        }
        if self.header.keyboard_layout.is_empty() {
            diagnostics.push("header: keyboard layout must be named".to_string());
        }
        if self.header.recorded_at.is_empty() {
            diagnostics.push("header: recorded-at timestamp must be present".to_string());
        }
        if self.header.revision.is_empty() {
            diagnostics.push("header: source revision must be present".to_string());
        }
        let mut previous_at_us: Option<u64> = None;
        let mut open_presses: BTreeMap<String, usize> = BTreeMap::new();
        for (index, event) in self.events.iter().enumerate() {
            match event {
                TraceEvent::InjectPress { keysym, at_us } => {
                    check_keysym(&mut diagnostics, index, "inject press", keysym);
                    check_at(&mut diagnostics, index, at_us);
                    check_schedule(&mut diagnostics, index, at_us, &mut previous_at_us);
                    *open_presses.entry(keysym.clone()).or_default() += 1;
                }
                TraceEvent::InjectRelease { keysym, at_us } => {
                    check_keysym(&mut diagnostics, index, "inject release", keysym);
                    check_at(&mut diagnostics, index, at_us);
                    check_schedule(&mut diagnostics, index, at_us, &mut previous_at_us);
                    match open_presses.get_mut(keysym) {
                        Some(count) if *count > 0 => *count -= 1,
                        _ => diagnostics.push(format!(
                            "events[{index}]: inject release for {keysym} has no open press"
                        )),
                    }
                }
                TraceEvent::ExpectClientPress { keysym } => {
                    check_keysym(&mut diagnostics, index, "client press expect", keysym);
                }
                TraceEvent::ExpectClientRelease { keysym } => {
                    check_keysym(&mut diagnostics, index, "client release expect", keysym);
                }
                TraceEvent::ExpectNothing { for_us } => {
                    if *for_us == 0 {
                        diagnostics.push(format!(
                            "events[{index}]: expect.nothing for_us must be greater than zero"
                        ));
                    }
                    if *for_us > MAX_NOTHING_US {
                        diagnostics.push(format!(
                            "events[{index}]: expect.nothing for_us {} exceeds the bound of {}",
                            for_us, MAX_NOTHING_US
                        ));
                    }
                }
                TraceEvent::Resize { width, height } => {
                    if *width == 0 || *width > MAX_DIMENSION {
                        diagnostics.push(format!(
                            "events[{index}]: resize width {} must be within 1..{}",
                            width, MAX_DIMENSION
                        ));
                    }
                    if *height == 0 || *height > MAX_DIMENSION {
                        diagnostics.push(format!(
                            "events[{index}]: resize height {} must be within 1..{}",
                            height, MAX_DIMENSION
                        ));
                    }
                }
            }
        }
        for (keysym, count) in &open_presses {
            if *count > 0 {
                diagnostics.push(format!(
                    "events: inject press for {keysym} is never released"
                ));
            }
        }
        if diagnostics.is_empty() {
            Ok(())
        } else {
            Err(TraceError { diagnostics })
        }
    }

    pub fn expects(&self) -> Vec<(bool, &str)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                TraceEvent::ExpectClientPress { keysym } => Some((true, keysym.as_str())),
                TraceEvent::ExpectClientRelease { keysym } => Some((false, keysym.as_str())),
                _ => None,
            })
            .collect()
    }

    pub fn inject_events(&self) -> impl Iterator<Item = (bool, &str, u64)> {
        self.events.iter().filter_map(|event| match event {
            TraceEvent::InjectPress { keysym, at_us } => Some((true, keysym.as_str(), *at_us)),
            TraceEvent::InjectRelease { keysym, at_us } => Some((false, keysym.as_str(), *at_us)),
            _ => None,
        })
    }

    pub fn slice_rebased(
        &self,
        start: usize,
        end: usize,
        extra: &[TraceEvent],
    ) -> Result<Self, TraceError> {
        let selected: Vec<TraceEvent> = self.events[start..end].to_vec();
        let base = selected
            .iter()
            .filter_map(|event| match event {
                TraceEvent::InjectPress { at_us, .. } => Some(*at_us),
                TraceEvent::InjectRelease { at_us, .. } => Some(*at_us),
                _ => None,
            })
            .next()
            .unwrap_or(0);
        let rebased = selected
            .into_iter()
            .map(|event| match event {
                TraceEvent::InjectPress { keysym, at_us } => TraceEvent::InjectPress {
                    keysym,
                    at_us: at_us - base,
                },
                TraceEvent::InjectRelease { keysym, at_us } => TraceEvent::InjectRelease {
                    keysym,
                    at_us: at_us - base,
                },
                other => other,
            })
            .chain(extra.iter().cloned())
            .collect();
        Self::build(self.header.clone(), rebased)
    }
}

pub fn load(path: &Path) -> Result<Trace, TraceError> {
    let text = fs::read_to_string(path).map_err(|error| {
        TraceError::single(format!(
            "{}: cannot read the trace file: {error}",
            path.display()
        ))
    })?;
    let trace: Trace = serde_json::from_str(&text).map_err(|error| {
        TraceError::single(format!("the trace document is not valid JSON: {error}"))
    })?;
    trace.validate()?;
    Ok(trace)
}

pub fn save(path: &Path, trace: &Trace) -> Result<(), TraceError> {
    trace.validate()?;
    let text = serde_json::to_string_pretty(trace)
        .map_err(|error| TraceError::single(format!("cannot serialize the trace: {error}")))?;
    fs::write(path, text + "\n")
        .map_err(|error| TraceError::single(format!("cannot write the trace file: {error}")))?;
    Ok(())
}

pub fn record(
    header: TraceHeader,
    injected: &[RecordedInjection],
    received: &[(bool, String)],
    windows_us: &[u64],
    resizes: &[(u32, u32)],
) -> Result<Recording, TraceError> {
    let mut events = Vec::new();
    let mut unpaired = Vec::new();
    let mut occurrence: BTreeMap<(bool, String), usize> = BTreeMap::new();
    for event in injected {
        events.push(if event.pressed {
            TraceEvent::InjectPress {
                keysym: event.keysym.clone(),
                at_us: event.at_us,
            }
        } else {
            TraceEvent::InjectRelease {
                keysym: event.keysym.clone(),
                at_us: event.at_us,
            }
        });
        let count = occurrence
            .entry((event.pressed, event.keysym.clone()))
            .or_default();
        let position = *count;
        *count += 1;
        let paired = nth_occurrence(received, event.pressed, &event.keysym, position).is_some();
        if paired {
            events.push(if event.pressed {
                TraceEvent::ExpectClientPress {
                    keysym: event.keysym.clone(),
                }
            } else {
                TraceEvent::ExpectClientRelease {
                    keysym: event.keysym.clone(),
                }
            });
        } else {
            unpaired.push(format!("{} {}", pressed_label(event.pressed), event.keysym));
        }
    }
    for window in windows_us {
        events.push(TraceEvent::ExpectNothing { for_us: *window });
    }
    for (width, height) in resizes {
        events.push(TraceEvent::Resize {
            width: *width,
            height: *height,
        });
    }
    let trace = Trace::build(header, events)?;
    Ok(Recording { trace, unpaired })
}

fn nth_occurrence(
    received: &[(bool, String)],
    pressed: bool,
    keysym: &str,
    position: usize,
) -> Option<usize> {
    let mut seen = 0usize;
    for (index, (event_pressed, event_keysym)) in received.iter().enumerate() {
        if *event_pressed == pressed && event_keysym == keysym {
            if seen == position {
                return Some(index);
            }
            seen += 1;
        }
    }
    None
}

fn check_keysym(diagnostics: &mut Vec<String>, index: usize, label: &str, keysym: &str) {
    if keysym.is_empty() {
        diagnostics.push(format!("events[{index}]: {label} names no keysym"));
    } else if keysym_for_name(keysym).is_none() {
        diagnostics.push(format!(
            "events[{index}]: {label} names the unknown keysym {keysym:?}"
        ));
    }
}

fn check_at(diagnostics: &mut Vec<String>, index: usize, at_us: &u64) {
    if *at_us > MAX_AT_US {
        diagnostics.push(format!(
            "events[{index}]: inject time {at_us} us exceeds the bound of {MAX_AT_US} us"
        ));
    }
}

fn check_schedule(
    diagnostics: &mut Vec<String>,
    index: usize,
    at_us: &u64,
    previous: &mut Option<u64>,
) {
    if let Some(previous_at_us) = previous
        && at_us < previous_at_us
    {
        diagnostics.push(format!(
            "events[{index}]: inject time {at_us} us goes backwards from {previous_at_us} us"
        ));
    }
    *previous = Some(*at_us);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::compare::compare_events;

    fn header() -> TraceHeader {
        TraceHeader {
            display_width: 1366,
            display_height: 768,
            keyboard_layout: "us".to_string(),
            recorded_at: "2026-12-30T03:00:00Z".to_string(),
            revision: "a10e228".to_string(),
        }
    }

    fn sample() -> Trace {
        let events = vec![
            TraceEvent::InjectPress {
                keysym: "a".to_string(),
                at_us: 0,
            },
            TraceEvent::ExpectClientPress {
                keysym: "a".to_string(),
            },
            TraceEvent::InjectRelease {
                keysym: "a".to_string(),
                at_us: 40_000,
            },
            TraceEvent::ExpectClientRelease {
                keysym: "a".to_string(),
            },
            TraceEvent::ExpectNothing { for_us: 120_000 },
            TraceEvent::Resize {
                width: 640,
                height: 400,
            },
        ];
        Trace::build(header(), events).expect("build trace")
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("satuk-traces-{}-{name}", std::process::id()))
    }

    #[test]
    fn trace_round_trips_through_json() {
        let trace = sample();
        let path = temp_path("roundtrip.json");
        save(&path, &trace).expect("save trace");
        let loaded = load(&path).expect("load trace");
        let _ = fs::remove_file(&path);
        assert_eq!(loaded, trace);
        assert_eq!(loaded.version, 1);
    }

    #[test]
    fn saved_traces_use_the_documented_event_names() {
        let trace = sample();
        let path = temp_path("names.json");
        save(&path, &trace).expect("save trace");
        let text = fs::read_to_string(&path).expect("read trace");
        let _ = fs::remove_file(&path);
        for kind in [
            "\"kind\": \"inject.press\"",
            "\"kind\": \"inject.release\"",
            "\"kind\": \"expect.client.press\"",
            "\"kind\": \"expect.client.release\"",
            "\"kind\": \"expect.nothing\"",
            "\"kind\": \"resize\"",
        ] {
            assert!(text.contains(kind), "missing {kind} in {text}");
        }
        assert!(text.contains("\"at_us\""));
        assert!(text.contains("\"for_us\""));
        assert!(text.contains("\"recorded_at\""));
        assert!(text.contains("\"revision\""));
    }

    #[test]
    fn rejects_an_unknown_schema_version_with_a_field_diagnostic() {
        let mut trace = sample();
        trace.version = 2;
        let error = trace.validate().expect_err("reject version");
        assert!(
            error
                .diagnostics
                .iter()
                .any(|line| line.starts_with("version:") && line.contains('2')),
            "{error:?}"
        );
    }

    #[test]
    fn rejects_unknown_keysym_names_with_field_diagnostics() {
        let events = vec![TraceEvent::InjectPress {
            keysym: "keysym-0x1234".to_string(),
            at_us: 0,
        }];
        let trace = Trace::build(header(), events).expect_err("reject keysym");
        assert!(
            trace
                .diagnostics
                .iter()
                .any(|line| line.starts_with("events[0]") && line.contains("keysym-0x1234")),
            "{trace:?}"
        );
    }

    #[test]
    fn rejects_a_release_without_a_press_and_an_unreleased_press() {
        let events = vec![
            TraceEvent::InjectRelease {
                keysym: "a".to_string(),
                at_us: 0,
            },
            TraceEvent::InjectPress {
                keysym: "b".to_string(),
                at_us: 10,
            },
        ];
        let error = Trace::build(header(), events).expect_err("reject ordering");
        assert!(
            error
                .diagnostics
                .iter()
                .any(|line| line.contains("events[0]") && line.contains("no open press")),
            "{error:?}"
        );
        assert!(
            error
                .diagnostics
                .iter()
                .any(|line| line.contains("b") && line.contains("never released")),
            "{error:?}"
        );
    }

    #[test]
    fn rejects_inject_times_that_go_backwards() {
        let events = vec![
            TraceEvent::InjectPress {
                keysym: "a".to_string(),
                at_us: 500,
            },
            TraceEvent::InjectRelease {
                keysym: "a".to_string(),
                at_us: 400,
            },
        ];
        let error = Trace::build(header(), events).expect_err("reject schedule");
        assert!(
            error
                .diagnostics
                .iter()
                .any(|line| line.contains("events[1]") && line.contains("backwards")),
            "{error:?}"
        );
    }

    #[test]
    fn rejects_event_counts_over_the_bound() {
        let events: Vec<TraceEvent> = (0..=MAX_EVENTS)
            .map(|_| TraceEvent::ExpectNothing { for_us: 1000 })
            .collect();
        let error = Trace::build(header(), events).expect_err("reject count");
        assert!(
            error
                .diagnostics
                .iter()
                .any(|line| line.starts_with("events:") && line.contains("bound")),
            "{error:?}"
        );
    }

    #[test]
    fn rejects_zero_and_out_of_range_field_values() {
        let events = vec![
            TraceEvent::ExpectNothing { for_us: 0 },
            TraceEvent::ExpectNothing {
                for_us: MAX_NOTHING_US + 1,
            },
            TraceEvent::Resize {
                width: 0,
                height: MAX_DIMENSION + 1,
            },
        ];
        let error = Trace::build(header(), events).expect_err("reject values");
        assert_eq!(error.diagnostics.len(), 4, "{error:?}");
    }

    #[test]
    fn rejects_an_incomplete_header() {
        let mut bare = header();
        bare.keyboard_layout = String::new();
        bare.recorded_at = String::new();
        bare.revision = String::new();
        bare.display_width = 0;
        let error = Trace::build(bare, Vec::new()).expect_err("reject header");
        assert_eq!(error.diagnostics.len(), 4, "{error:?}");
    }

    #[test]
    fn load_reports_invalid_json_and_missing_files() {
        let path = temp_path("broken.json");
        fs::write(&path, "not json at all").expect("write");
        let error = load(&path).expect_err("reject json");
        let _ = fs::remove_file(&path);
        assert!(error.diagnostics[0].contains("not valid JSON"), "{error:?}");
        let error = load(&temp_path("missing.json")).expect_err("reject missing");
        assert!(error.diagnostics[0].contains("cannot read"), "{error:?}");
    }

    #[test]
    fn record_pairs_injected_events_with_the_received_stream() {
        let injected = vec![
            RecordedInjection {
                pressed: true,
                keysym: "a".to_string(),
                at_us: 0,
            },
            RecordedInjection {
                pressed: false,
                keysym: "a".to_string(),
                at_us: 40_000,
            },
            RecordedInjection {
                pressed: true,
                keysym: "b".to_string(),
                at_us: 90_000,
            },
            RecordedInjection {
                pressed: false,
                keysym: "b".to_string(),
                at_us: 120_000,
            },
        ];
        let received = vec![
            (true, "a".to_string()),
            (false, "a".to_string()),
            (true, "b".to_string()),
            (false, "b".to_string()),
        ];
        let recording = record(header(), &injected, &received, &[120_000], &[(640, 400)])
            .expect("record trace");
        assert!(recording.unpaired.is_empty(), "{:?}", recording.unpaired);
        let borrowed: Vec<(bool, &str)> = received
            .iter()
            .map(|(pressed, keysym)| (*pressed, keysym.as_str()))
            .collect();
        assert_eq!(recording.trace.expects(), borrowed);
        let counts = compare_events(&recording.trace.expects(), &borrowed);
        assert_eq!(counts.total_defects(), 0);
        assert_eq!(recording.trace.events.len(), 10);
    }

    #[test]
    fn record_names_every_injected_event_the_client_missed() {
        let injected = vec![
            RecordedInjection {
                pressed: true,
                keysym: "a".to_string(),
                at_us: 0,
            },
            RecordedInjection {
                pressed: false,
                keysym: "a".to_string(),
                at_us: 40_000,
            },
        ];
        let recording = record(header(), &injected, &[], &[], &[]).expect("record trace");
        assert_eq!(recording.unpaired, vec!["press a", "release a"]);
    }

    #[test]
    fn repeated_recordings_of_the_same_streams_are_identical() {
        let injected = vec![
            RecordedInjection {
                pressed: true,
                keysym: "f".to_string(),
                at_us: 0,
            },
            RecordedInjection {
                pressed: false,
                keysym: "f".to_string(),
                at_us: 4_000,
            },
        ];
        let received = vec![(true, "f".to_string()), (false, "f".to_string())];
        let first = record(header(), &injected, &received, &[], &[]).expect("record");
        let second = record(header(), &injected, &received, &[], &[]).expect("record");
        assert_eq!(first, second);
        assert_eq!(first.trace.expects(), second.trace.expects());
        let borrowed: Vec<(bool, &str)> = received
            .iter()
            .map(|(pressed, keysym)| (*pressed, keysym.as_str()))
            .collect();
        let counts = compare_events(&second.trace.expects(), &borrowed);
        assert_eq!(counts.total_defects(), 0);
    }

    #[test]
    fn slice_rebased_keeps_order_and_starts_the_schedule_at_zero() {
        let injected = vec![
            RecordedInjection {
                pressed: true,
                keysym: "a".to_string(),
                at_us: 1_000,
            },
            RecordedInjection {
                pressed: false,
                keysym: "a".to_string(),
                at_us: 41_000,
            },
            RecordedInjection {
                pressed: true,
                keysym: "f".to_string(),
                at_us: 900_000,
            },
            RecordedInjection {
                pressed: false,
                keysym: "f".to_string(),
                at_us: 904_000,
            },
        ];
        let received = vec![
            (true, "a".to_string()),
            (false, "a".to_string()),
            (true, "f".to_string()),
            (false, "f".to_string()),
        ];
        let recording = record(header(), &injected, &received, &[], &[]).expect("record");
        let stress = recording
            .trace
            .slice_rebased(
                4,
                8,
                &[TraceEvent::Resize {
                    width: 640,
                    height: 400,
                }],
            )
            .expect("slice");
        let times: Vec<u64> = stress.inject_events().map(|(_, _, at_us)| at_us).collect();
        assert_eq!(times, vec![0, 4_000]);
        assert_eq!(
            stress.events.last(),
            Some(&TraceEvent::Resize {
                width: 640,
                height: 400
            })
        );
        stress.validate().expect("slice validates");
    }
}
