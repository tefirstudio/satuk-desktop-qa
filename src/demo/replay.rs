use crate::demo::compare::{self, KeyCounts};
use crate::demo::events::PRESS;
use crate::demo::inject::{InjectionPlan, Injector, KeyResolver};
use crate::demo::keys;
use crate::demo::scenario::{
    self, CLOSE_WAIT, EventLine, MAP_WAIT, POLL_INTERVAL, RESIZE_HEIGHT, RESIZE_WIDTH,
    ScenarioOptions,
};
use crate::evidence::{self, ArtifactKind, Metric, Outcome, ResultEntry, SessionType, Status};
use crate::nested::{HarnessLock, NestedServer};
use crate::traces::{self, RecordedInjection, Recording, Trace, TraceEvent, TraceHeader};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const LOCK_WAIT: Duration = Duration::from_secs(120);
const SETTLE_WAIT: Duration = Duration::from_secs(10);
const RECORD_WINDOW_US: u64 = 120_000;
const TYPING_TRACE_NAME: &str = "trace-typing.json";
const STRESS_TRACE_NAME: &str = "trace-stress.json";
const SCENARIO_ID_RECORD: &str = "record-x11";
const SCENARIO_ID_REPLAY: &str = "replay-x11";
const STRESS_FIRST_KEYSYM: &str = "f";
const TYPING_TITLE_NOTE: &str =
    "the typing segment carries the injected text and the modifier chords";
const STRESS_TITLE_NOTE: &str =
    "the stress segment carries the held keys, the rapid releases and the long hold";

pub struct ReplayOptions {
    pub out: PathBuf,
    pub resolution: (u32, u32),
    pub timeout: Duration,
    pub client_seconds: u64,
    pub trace: PathBuf,
}

struct ExitOutcome {
    code: Option<i32>,
    signal: Option<i32>,
    timed_out: bool,
}

struct WindowOutcome {
    for_us: u64,
    finding: Option<String>,
}

struct ResizeOutcome {
    width: u32,
    height: u32,
    seen: bool,
}

struct Execution {
    injection_findings: Vec<String>,
    windows: Vec<WindowOutcome>,
    resizes: Vec<ResizeOutcome>,
}

fn hold_lock() -> Result<HarnessLock, String> {
    let path = std::env::temp_dir().join("satuk-qa-nested-tests.lock");
    HarnessLock::acquire(&path, LOCK_WAIT)
        .ok_or_else(|| format!("the harness lock stayed busy for {} s", LOCK_WAIT.as_secs()))
}

fn client_arguments(options_out: &Path, client_seconds: u64) -> Vec<String> {
    vec![
        "x11".to_string(),
        "--seconds".to_string(),
        client_seconds.to_string(),
        "--log".to_string(),
        options_out
            .join("demo-events.jsonl")
            .to_string_lossy()
            .to_string(),
        "--title".to_string(),
        "Satuk demo probe".to_string(),
        "--size".to_string(),
        "480x320".to_string(),
    ]
}

fn observed_pairs(events: &[EventLine]) -> Vec<(bool, String)> {
    events
        .iter()
        .filter(|event| event.event == "key")
        .map(|event| {
            (
                event.phase.as_deref() == Some(PRESS),
                event.keysym.clone().unwrap_or_default(),
            )
        })
        .collect()
}

fn borrowed(pairs: &[(bool, String)]) -> Vec<(bool, &str)> {
    pairs
        .iter()
        .map(|(pressed, keysym)| (*pressed, keysym.as_str()))
        .collect()
}

fn wait_until(start: Instant, at_us: u64) {
    let target = start + Duration::from_micros(at_us);
    let now = Instant::now();
    if target > now {
        thread::sleep(target - now);
    }
}

fn nth_occurrence(
    observed: &[(bool, String)],
    pressed: bool,
    keysym: &str,
    position: usize,
) -> bool {
    let mut seen = 0usize;
    for (event_pressed, event_keysym) in observed {
        if *event_pressed == pressed && event_keysym == keysym {
            if seen == position {
                return true;
            }
            seen += 1;
        }
    }
    false
}

fn expected_covered(observed: &[(bool, String)], expected: &[(bool, String)]) -> bool {
    let mut occurrence: BTreeMap<(bool, String), usize> = BTreeMap::new();
    for (pressed, keysym) in expected {
        let count = occurrence.entry((*pressed, keysym.clone())).or_default();
        let position = *count;
        *count += 1;
        if !nth_occurrence(observed, *pressed, keysym, position) {
            return false;
        }
    }
    true
}

fn drain_received(events_path: &Path, expected: &[(bool, String)], deadline: Instant) -> bool {
    loop {
        let observed = observed_pairs(&scenario::read_events(events_path));
        if expected_covered(&observed, expected) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn observe_quiet(events_path: &Path, window: Duration) -> Option<String> {
    let baseline = scenario::read_events(events_path).len();
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        thread::sleep(POLL_INTERVAL);
        let current = scenario::read_events(events_path).len();
        if current > baseline {
            let names: Vec<String> = scenario::read_events(events_path)[baseline..]
                .iter()
                .take(8)
                .map(|event| event.event.clone())
                .collect();
            return Some(format!(
                "the client logged {} event line(s) during the quiet window ({})",
                current - baseline,
                names.join(", ")
            ));
        }
    }
    None
}

fn inject_one(
    probe: &Injector,
    mapping: &keys::KeyboardMapping,
    shift_code: u8,
    pressed: bool,
    keysym_name: &str,
    shift_down: &mut bool,
) -> Result<(), String> {
    let keysym = keys::keysym_for_name(keysym_name)
        .ok_or_else(|| format!("the trace names the unknown keysym {keysym_name:?}"))?;
    let (keycode, needs_shift) = mapping
        .resolve(keysym)
        .ok_or_else(|| format!("the {keysym_name} keysym does not exist on the active keymap"))?;
    if needs_shift && pressed && !*shift_down {
        probe
            .fake_key(true, shift_code)
            .map_err(|error| format!("cannot inject Shift_L: {error}"))?;
        *shift_down = true;
    }
    probe
        .fake_key(pressed, keycode as u8)
        .map_err(|error| format!("cannot inject {keysym_name}: {error}"))?;
    if keysym == keys::SHIFT_L && !needs_shift {
        *shift_down = pressed;
    }
    Ok(())
}

fn execute_trace(
    probe: &Injector,
    mapping: &keys::KeyboardMapping,
    shift_code: u8,
    trace: &Trace,
    window_id: u32,
    events_path: &Path,
) -> Execution {
    let mut injection_findings = Vec::new();
    let mut windows = Vec::new();
    let mut resizes = Vec::new();
    let mut shift_down = false;
    let mut expects_so_far: Vec<(bool, String)> = Vec::new();
    let replay_start = Instant::now();
    for event in &trace.events {
        match event {
            TraceEvent::InjectPress { keysym, at_us } => {
                wait_until(replay_start, *at_us);
                if let Err(message) =
                    inject_one(probe, mapping, shift_code, true, keysym, &mut shift_down)
                {
                    injection_findings.push(message);
                }
            }
            TraceEvent::InjectRelease { keysym, at_us } => {
                wait_until(replay_start, *at_us);
                if let Err(message) =
                    inject_one(probe, mapping, shift_code, false, keysym, &mut shift_down)
                {
                    injection_findings.push(message);
                }
            }
            TraceEvent::ExpectClientPress { keysym } => {
                expects_so_far.push((true, keysym.clone()));
            }
            TraceEvent::ExpectClientRelease { keysym } => {
                expects_so_far.push((false, keysym.clone()));
            }
            TraceEvent::ExpectNothing { for_us } => {
                let drained =
                    drain_received(events_path, &expects_so_far, Instant::now() + SETTLE_WAIT);
                let finding = if !drained {
                    Some(
                        "the client log never caught up with the preceding expects before the quiet window"
                            .to_string(),
                    )
                } else {
                    observe_quiet(events_path, Duration::from_micros(*for_us))
                };
                windows.push(WindowOutcome {
                    for_us: *for_us,
                    finding,
                });
            }
            TraceEvent::Resize { width, height } => {
                let configured = probe.configure_window(window_id, *width, *height).is_ok()
                    && probe.flush().is_ok();
                let seen = configured
                    && scenario::wait_for_event_line(
                        events_path,
                        &|event: &EventLine| {
                            event.event == "resize"
                                && event.width == Some(*width)
                                && event.height == Some(*height)
                        },
                        Instant::now() + CLOSE_WAIT,
                    )
                    .is_some();
                resizes.push(ResizeOutcome {
                    width: *width,
                    height: *height,
                    seen,
                });
            }
        }
    }
    if shift_down {
        let _ = probe.fake_key(false, shift_code);
    }
    let _ = probe.flush();
    Execution {
        injection_findings,
        windows,
        resizes,
    }
}

fn wait_for_exit(child: &mut std::process::Child) -> ExitOutcome {
    let deadline = Instant::now() + CLOSE_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return ExitOutcome {
                    code: status.code(),
                    signal: status.signal(),
                    timed_out: false,
                };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    scenario::kill_child(child);
                    return ExitOutcome {
                        code: None,
                        signal: None,
                        timed_out: true,
                    };
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => {
                return ExitOutcome {
                    code: None,
                    signal: None,
                    timed_out: true,
                };
            }
        }
    }
}

fn named_diff(expected: &[(bool, &str)], observed: &[(bool, &str)]) -> (Vec<String>, Vec<String>) {
    let mut expected_totals: BTreeMap<(bool, &str), usize> = BTreeMap::new();
    let mut observed_totals: BTreeMap<(bool, &str), usize> = BTreeMap::new();
    for entry in expected {
        *expected_totals.entry(*entry).or_default() += 1;
    }
    for entry in observed {
        *observed_totals.entry(*entry).or_default() += 1;
    }
    let mut missing = Vec::new();
    let mut extra = Vec::new();
    for (key, count) in &expected_totals {
        let seen = observed_totals.get(key).copied().unwrap_or(0);
        if *count > seen {
            missing.push(format!(
                "{} {} x{}",
                compare::pressed_label(key.0),
                key.1,
                count - seen
            ));
        }
    }
    for (key, count) in &observed_totals {
        let wanted = expected_totals.get(key).copied().unwrap_or(0);
        if *count > wanted {
            extra.push(format!(
                "{} {} x{}",
                compare::pressed_label(key.0),
                key.1,
                count - wanted
            ));
        }
    }
    missing.truncate(8);
    extra.truncate(8);
    (missing, extra)
}

fn injection_stream(plan: &InjectionPlan, mapping: &impl KeyResolver) -> Vec<RecordedInjection> {
    let mut at_us: u64 = 0;
    let mut stream = Vec::new();
    for event in &plan.events {
        if mapping.resolve(event.keysym).is_none() {
            continue;
        }
        stream.push(RecordedInjection {
            pressed: event.pressed,
            keysym: keys::name_for_keysym(event.keysym),
            at_us,
        });
        if event.pressed {
            at_us += event.pause.as_micros() as u64;
        }
    }
    stream
}

fn stress_start(trace: &Trace) -> Option<usize> {
    trace.events.iter().position(|event| {
        matches!(event, TraceEvent::InjectPress { keysym, .. } if keysym == STRESS_FIRST_KEYSYM)
    })
}

pub fn run_record_x11(options: &ScenarioOptions) -> Result<scenario::ScenarioSummary, String> {
    let started = Instant::now();
    fs::create_dir_all(&options.out)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    let _lock = hold_lock()?;
    let mut server = NestedServer::start(options.resolution.0, options.resolution.1)
        .map_err(|error| format!("cannot start nested Xvfb: {error}"))?;
    let display = server.display_string();
    let (layout, _layout_ok, layout_detail) = scenario::switch_layout(&mut server, &options.out);

    let demo_binary = scenario::demo_binary_path();
    let arguments = client_arguments(&options.out, options.client_seconds);
    let mut child = match scenario::spawn_client(&demo_binary, &arguments, &display, &options.out) {
        Ok(child) => child,
        Err(message) => {
            let _ = server.stop();
            return Err(message);
        }
    };
    let events_path = options.out.join("demo-events.jsonl");
    let mut results: Vec<ResultEntry> = Vec::new();
    let map_event = scenario::wait_for_event_line(
        &events_path,
        &|event: &EventLine| event.event == "map",
        Instant::now() + MAP_WAIT,
    );

    let probe = Injector::connect(Some(&display)).ok();
    let mapping = probe
        .as_ref()
        .and_then(|connector| connector.keyboard_mapping().ok());
    let shift_keycode = mapping
        .as_ref()
        .and_then(|table| table.resolve(keys::SHIFT_L));

    let mut plan: Option<InjectionPlan> = None;
    let mut quiet_recorded = false;
    let mut quiet_finding = String::new();
    match map_event {
        Some(map_event) => {
            let window = map_event.window.unwrap_or(0) as u32;
            results.push(scenario::result(
                "record-map",
                Status::Pass,
                Outcome::Measured,
                format!("the demo window mapped as window {window} on display {display}"),
                started.elapsed().as_millis() as u64,
            ));
            if let (Some(probe), Some(mapping), Some((shift_code, _))) =
                (&probe, &mapping, shift_keycode)
            {
                let built = scenario::build_plan(mapping);
                if probe.focus_window(window).is_err() {
                    results.push(scenario::result(
                        "record-map",
                        Status::Fail,
                        Outcome::Measured,
                        "cannot focus the demo window".to_string(),
                        started.elapsed().as_millis() as u64,
                    ));
                }
                if let Err(error) = probe.run_plan(&built, mapping, shift_code as u8) {
                    results.push(scenario::result(
                        "record-injection",
                        Status::Fail,
                        Outcome::Measured,
                        format!("injection stopped early: {error}"),
                        started.elapsed().as_millis() as u64,
                    ));
                }
                let _ = probe.flush();
                let expected_pairs = built.expected_pairs();
                let expected: Vec<(bool, String)> = expected_pairs
                    .iter()
                    .map(|(pressed, name)| (*pressed, name.clone()))
                    .collect();
                if !drain_received(&events_path, &expected, Instant::now() + SETTLE_WAIT) {
                    quiet_finding =
                        "the client log never caught up with the injected keys".to_string();
                } else if let Some(finding) =
                    observe_quiet(&events_path, Duration::from_micros(RECORD_WINDOW_US))
                {
                    quiet_finding = finding;
                } else {
                    quiet_recorded = true;
                }
                if probe
                    .configure_window(window, RESIZE_WIDTH, RESIZE_HEIGHT)
                    .is_ok()
                {
                    let _ = probe.flush();
                    scenario::wait_for_event_line(
                        &events_path,
                        &|event: &EventLine| {
                            event.event == "resize"
                                && event.width == Some(RESIZE_WIDTH)
                                && event.height == Some(RESIZE_HEIGHT)
                        },
                        Instant::now() + CLOSE_WAIT,
                    );
                }
                if let (Ok(protocols), Ok(delete)) = (
                    probe.intern_atom("WM_PROTOCOLS"),
                    probe.intern_atom("WM_DELETE_WINDOW"),
                ) {
                    let _ = probe.send_delete_window(window, protocols, delete);
                    let _ = probe.flush();
                }
                plan = Some(built);
            }
        }
        None => {
            results.push(scenario::result(
                "record-map",
                Status::Fail,
                Outcome::Measured,
                format!(
                    "the demo window did not map within {} s",
                    MAP_WAIT.as_secs()
                ),
                started.elapsed().as_millis() as u64,
            ));
        }
    }
    scenario::write_plan_artifact(&options.out, plan.as_ref());

    let exit = wait_for_exit(&mut child);
    let events = scenario::read_events(&events_path);
    let received = observed_pairs(&events);

    results.push(scenario::result(
        "record-exit",
        if !exit.timed_out && exit.code == Some(0) {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if exit.timed_out {
            "the demo client exceeded its close deadline and was killed".to_string()
        } else if let Some(signal) = exit.signal {
            format!("the demo client was terminated by signal {signal}")
        } else {
            format!(
                "the demo client exited with code {}",
                exit.code.unwrap_or_default()
            )
        },
        started.elapsed().as_millis() as u64,
    ));

    let mut notes = vec![
        format!("keyboard layout requested tr, active layout {layout}"),
        format!("display {display}"),
    ];
    if !layout_detail.is_empty() {
        notes.push(layout_detail);
    }

    let mut trace_results = Vec::new();
    if let (Some(plan), Some(mapping)) = (plan.as_ref(), mapping.as_ref()) {
        let stream = injection_stream(plan, mapping);
        let header = TraceHeader {
            display_width: options.resolution.0,
            display_height: options.resolution.1,
            keyboard_layout: layout.clone(),
            recorded_at: evidence::utc_now_string(),
            revision: evidence::source_revision(),
        };
        let mut windows_us: Vec<u64> = Vec::new();
        if quiet_recorded {
            windows_us.push(RECORD_WINDOW_US);
        } else {
            trace_results.push(scenario::result(
                "record-quiet-window",
                Status::Fail,
                Outcome::Measured,
                if quiet_finding.is_empty() {
                    "the quiet window was never reached".to_string()
                } else {
                    format!("{quiet_finding}; no expect.nothing was recorded")
                },
                started.elapsed().as_millis() as u64,
            ));
        }
        match traces::record(
            header,
            &stream,
            &received,
            &windows_us,
            &[(RESIZE_WIDTH, RESIZE_HEIGHT)],
        ) {
            Ok(recording) => {
                let Recording { trace, unpaired } = recording;
                match split_recording(&trace) {
                    Ok((typing, stress)) => {
                        for (name, segment, result_id, note) in [
                            (
                                TYPING_TRACE_NAME,
                                &typing,
                                "record-trace-typing",
                                TYPING_TITLE_NOTE,
                            ),
                            (
                                STRESS_TRACE_NAME,
                                &stress,
                                "record-trace-stress",
                                STRESS_TITLE_NOTE,
                            ),
                        ] {
                            let path = options.out.join(name);
                            let saved =
                                traces::save(&path, segment).is_ok() && traces::load(&path).is_ok();
                            trace_results.push(scenario::result(
                                result_id,
                                if saved {
                                    Status::Pass
                                } else {
                                    Status::Fail
                                },
                                Outcome::Measured,
                                if saved {
                                    format!(
                                        "{name} holds {} validated events and reloads cleanly; {note}",
                                        segment.events.len()
                                    )
                                } else {
                                    format!("{name} failed to save or reload")
                                },
                                started.elapsed().as_millis() as u64,
                            ));
                        }
                    }
                    Err(message) => trace_results.push(scenario::result(
                        "record-trace-typing",
                        Status::Fail,
                        Outcome::Measured,
                        format!("the recording could not be split into segments: {message}"),
                        started.elapsed().as_millis() as u64,
                    )),
                }
                trace_results.push(scenario::result(
                    "record-pairing",
                    if unpaired.is_empty() {
                        Status::Pass
                    } else {
                        Status::Fail
                    },
                    Outcome::Measured,
                    if unpaired.is_empty() {
                        format!(
                            "every one of the {} injected keys was paired with a received event",
                            stream.len()
                        )
                    } else {
                        format!(
                            "the client never reported {} injected keys: {}",
                            unpaired.len(),
                            unpaired.join(", ")
                        )
                    },
                    started.elapsed().as_millis() as u64,
                ));
            }
            Err(error) => trace_results.push(scenario::result(
                "record-trace-typing",
                Status::Fail,
                Outcome::Measured,
                error.to_string(),
                started.elapsed().as_millis() as u64,
            )),
        }
        if quiet_recorded {
            trace_results.push(scenario::result(
                "record-quiet-window",
                Status::Pass,
                Outcome::Measured,
                format!(
                    "the client logged nothing for {} ms after the drained injections",
                    RECORD_WINDOW_US / 1000
                ),
                started.elapsed().as_millis() as u64,
            ));
        }
    }
    results.append(&mut trace_results);

    let resize_seen = events.iter().any(|event| {
        event.event == "resize"
            && event.width == Some(RESIZE_WIDTH)
            && event.height == Some(RESIZE_HEIGHT)
    });
    results.push(scenario::result(
        "record-resize",
        if resize_seen {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if resize_seen {
            format!("the client reported the configure to {RESIZE_WIDTH}x{RESIZE_HEIGHT}")
        } else {
            format!("no resize line for {RESIZE_WIDTH}x{RESIZE_HEIGHT} was recorded")
        },
        started.elapsed().as_millis() as u64,
    ));

    let mut metrics = Vec::new();
    metrics.push(Metric {
        name: "observed-key-events".to_string(),
        value: received.len() as f64,
        unit: "events".to_string(),
        method: "count of key lines in demo-events.jsonl".to_string(),
        uncertainty: None,
    });
    if let Some(plan) = plan.as_ref() {
        metrics.push(Metric {
            name: "injected-key-events".to_string(),
            value: plan.events.len() as f64,
            unit: "events".to_string(),
            method: "count of planned XTEST key events".to_string(),
            uncertainty: None,
        });
    }

    let mut artifacts = Vec::new();
    for (name, kind, proves) in [
        (
            "demo-events.jsonl",
            ArtifactKind::Log,
            "JSON Lines event log recorded by the satuk-demo client",
        ),
        (
            "injection-plan.json",
            ArtifactKind::Fixture,
            "The exact key injection plan replayed through XTEST",
        ),
        (
            TYPING_TRACE_NAME,
            ArtifactKind::Fixture,
            "The recorded typing trace segment for replay-x11",
        ),
        (
            STRESS_TRACE_NAME,
            ArtifactKind::Fixture,
            "The recorded stress trace segment for replay-x11",
        ),
        (
            "stdout.log",
            ArtifactKind::Log,
            "Captured standard output of the demo client",
        ),
        (
            "stderr.log",
            ArtifactKind::Log,
            "Captured standard error of the demo client",
        ),
        (
            "setxkbmap.log",
            ArtifactKind::Log,
            "Output of the keyboard layout switch",
        ),
    ] {
        if let Some(entry) = scenario::artifact(&options.out, name, kind, proves) {
            artifacts.push(entry);
        }
    }

    let summary = scenario::finish_with(
        options,
        SessionType::X11,
        SCENARIO_ID_RECORD,
        "",
        scenario::EvidenceBundle {
            results,
            metrics,
            artifacts,
            notes,
        },
    );
    let _ = server.stop();
    summary
}

fn split_recording(trace: &Trace) -> Result<(Trace, Trace), String> {
    let start =
        stress_start(trace).ok_or_else(|| "the recording carries no stress segment".to_string())?;
    let mut suffix_start = trace.events.len();
    while suffix_start > 0 {
        match trace.events[suffix_start - 1] {
            TraceEvent::ExpectNothing { .. } | TraceEvent::Resize { .. } => suffix_start -= 1,
            _ => break,
        }
    }
    let typing = trace
        .slice_rebased(0, start, &[])
        .map_err(|error| error.to_string())?;
    let extra: Vec<TraceEvent> = trace.events[suffix_start..].to_vec();
    let stress = trace
        .slice_rebased(start, suffix_start, &extra)
        .map_err(|error| error.to_string())?;
    Ok((typing, stress))
}

pub fn run_replay_x11(options: &ReplayOptions) -> Result<scenario::ScenarioSummary, String> {
    let started = Instant::now();
    fs::create_dir_all(&options.out)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    let trace = traces::load(&options.trace)
        .map_err(|error| format!("cannot use the trace {}: {error}", options.trace.display()))?;
    let _lock = hold_lock()?;
    let mut server = NestedServer::start(options.resolution.0, options.resolution.1)
        .map_err(|error| format!("cannot start nested Xvfb: {error}"))?;
    let display = server.display_string();
    let layout_observed = scenario::query_layout(&mut server, &options.out);
    let _ = fs::copy(&options.trace, options.out.join("trace.json"));

    let mut notes = vec![
        format!(
            "the trace was recorded on a {}x{} display with the {} layout",
            trace.header.display_width, trace.header.display_height, trace.header.keyboard_layout
        ),
        format!("display {display}"),
    ];
    match layout_observed.as_deref() {
        Some(observed) if observed != trace.header.keyboard_layout => {
            notes.push(format!(
                "the active layout {observed} differs from the recorded layout; keysym mismatches are reported as findings"
            ));
        }
        Some(observed) => notes.push(format!("active layout {observed}")),
        None => notes.push("the active layout could not be queried".to_string()),
    }

    let demo_binary = scenario::demo_binary_path();
    let arguments = client_arguments(&options.out, options.client_seconds);
    let mut child = match scenario::spawn_client(&demo_binary, &arguments, &display, &options.out) {
        Ok(child) => child,
        Err(message) => {
            let _ = server.stop();
            return Err(message);
        }
    };
    let events_path = options.out.join("demo-events.jsonl");
    let mut results: Vec<ResultEntry> = Vec::new();
    let map_event = scenario::wait_for_event_line(
        &events_path,
        &|event: &EventLine| event.event == "map",
        Instant::now() + MAP_WAIT,
    );

    let mut execution: Option<Execution> = None;
    match map_event {
        Some(map_event) => {
            let window = map_event.window.unwrap_or(0) as u32;
            results.push(scenario::result(
                "replay-map",
                Status::Pass,
                Outcome::Measured,
                format!("the demo window mapped as window {window} on display {display}"),
                started.elapsed().as_millis() as u64,
            ));
            let probe = Injector::connect(Some(&display));
            let mapping = probe
                .as_ref()
                .ok()
                .and_then(|connector| connector.keyboard_mapping().ok());
            let shift_keycode = mapping
                .as_ref()
                .and_then(|table| table.resolve(keys::SHIFT_L));
            match (probe, mapping, shift_keycode) {
                (Ok(probe), Some(mapping), Some((shift_code, _))) => {
                    if probe.focus_window(window).is_err() {
                        results.push(scenario::result(
                            "replay-map",
                            Status::Fail,
                            Outcome::Measured,
                            "cannot focus the demo window".to_string(),
                            started.elapsed().as_millis() as u64,
                        ));
                    }
                    let outcome = execute_trace(
                        &probe,
                        &mapping,
                        shift_code as u8,
                        &trace,
                        window,
                        &events_path,
                    );
                    if let (Ok(protocols), Ok(delete)) = (
                        probe.intern_atom("WM_PROTOCOLS"),
                        probe.intern_atom("WM_DELETE_WINDOW"),
                    ) {
                        let _ = probe.send_delete_window(window, protocols, delete);
                        let _ = probe.flush();
                    }
                    execution = Some(outcome);
                }
                _ => {
                    results.push(scenario::result(
                        "replay-injection",
                        Status::Fail,
                        Outcome::Measured,
                        "the XTEST injector or the keymap of the nested server is unavailable"
                            .to_string(),
                        started.elapsed().as_millis() as u64,
                    ));
                }
            }
        }
        None => {
            results.push(scenario::result(
                "replay-map",
                Status::Fail,
                Outcome::Measured,
                format!(
                    "the demo window did not map within {} s",
                    MAP_WAIT.as_secs()
                ),
                started.elapsed().as_millis() as u64,
            ));
        }
    }

    let exit = wait_for_exit(&mut child);
    let events = scenario::read_events(&events_path);
    let observed = observed_pairs(&events);
    let layout = layout_observed.unwrap_or_else(|| trace.header.keyboard_layout.clone());

    results.push(scenario::result(
        "replay-exit",
        if !exit.timed_out && exit.code == Some(0) {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if exit.timed_out {
            "the demo client exceeded its close deadline and was killed".to_string()
        } else if let Some(signal) = exit.signal {
            format!("the demo client was terminated by signal {signal}")
        } else {
            format!(
                "the demo client exited with code {}",
                exit.code.unwrap_or_default()
            )
        },
        started.elapsed().as_millis() as u64,
    ));

    if let Some(execution) = execution.as_ref() {
        results.push(scenario::result(
            "replay-injection",
            if execution.injection_findings.is_empty() {
                Status::Pass
            } else {
                Status::Fail
            },
            Outcome::Measured,
            if execution.injection_findings.is_empty() {
                format!(
                    "all {} inject events were delivered through XTEST",
                    trace.inject_events().count()
                )
            } else {
                format!(
                    "{} inject event(s) could not be delivered: {}",
                    execution.injection_findings.len(),
                    execution.injection_findings.join("; ")
                )
            },
            started.elapsed().as_millis() as u64,
        ));
        for (index, window) in execution.windows.iter().enumerate() {
            results.push(scenario::result(
                &format!("replay-nothing-{}", index + 1),
                if window.finding.is_none() {
                    Status::Pass
                } else {
                    Status::Fail
                },
                Outcome::Measured,
                window.finding.clone().unwrap_or_else(|| {
                    format!(
                        "the client logged nothing for {} ms after the preceding expects were observed",
                        window.for_us / 1000
                    )
                }),
                started.elapsed().as_millis() as u64,
            ));
        }
        for (index, resize) in execution.resizes.iter().enumerate() {
            results.push(scenario::result(
                &format!("replay-resize-{}", index + 1),
                if resize.seen {
                    Status::Pass
                } else {
                    Status::Fail
                },
                Outcome::Measured,
                if resize.seen {
                    format!(
                        "the client reported the configure to {}x{}",
                        resize.width, resize.height
                    )
                } else {
                    format!(
                        "no resize line for {}x{} was recorded during the replay",
                        resize.width, resize.height
                    )
                },
                started.elapsed().as_millis() as u64,
            ));
        }
    }

    let expected = trace.expects();
    let observed_borrowed = borrowed(&observed);
    let counts: KeyCounts = compare::compare_events(&expected, &observed_borrowed);
    let (missing, extra) = named_diff(&expected, &observed_borrowed);
    let mut detail = format!(
        "missing {}, extra {}, stuck {}, duplicate {}, order breaks {} over {} expected and {} received key events on the {layout} layout",
        counts.missing,
        counts.extra,
        counts.stuck,
        counts.duplicate,
        counts.order_breaks,
        expected.len(),
        observed.len(),
    );
    if counts.total_defects() > 0 {
        if !missing.is_empty() {
            detail.push_str(&format!(
                "; expected but not received: {}",
                missing.join(", ")
            ));
        }
        if !extra.is_empty() {
            detail.push_str(&format!(
                "; received but not expected: {}",
                extra.join(", ")
            ));
        }
    }
    results.push(scenario::result(
        "replay-client-keys",
        if counts.total_defects() == 0 {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        detail,
        started.elapsed().as_millis() as u64,
    ));

    let metrics = vec![
        Metric {
            name: "replayed-inject-events".to_string(),
            value: trace.inject_events().count() as f64,
            unit: "events".to_string(),
            method: "count of inject events in the replayed trace".to_string(),
            uncertainty: None,
        },
        Metric {
            name: "observed-key-events".to_string(),
            value: observed.len() as f64,
            unit: "events".to_string(),
            method: "count of key lines in demo-events.jsonl".to_string(),
            uncertainty: None,
        },
    ];

    let mut artifacts = Vec::new();
    for (name, kind, proves) in [
        (
            "trace.json",
            ArtifactKind::Fixture,
            "The input trace replayed against the demo client",
        ),
        (
            "demo-events.jsonl",
            ArtifactKind::Log,
            "JSON Lines event log recorded by the satuk-demo client",
        ),
        (
            "stdout.log",
            ArtifactKind::Log,
            "Captured standard output of the demo client",
        ),
        (
            "stderr.log",
            ArtifactKind::Log,
            "Captured standard error of the demo client",
        ),
    ] {
        if let Some(entry) = scenario::artifact(&options.out, name, kind, proves) {
            artifacts.push(entry);
        }
    }

    let scenario_options = ScenarioOptions {
        out: options.out.clone(),
        resolution: options.resolution,
        timeout: options.timeout,
        client_seconds: options.client_seconds,
    };
    let summary = scenario::finish_with(
        &scenario_options,
        SessionType::X11,
        SCENARIO_ID_REPLAY,
        " --trace <file>",
        scenario::EvidenceBundle {
            results,
            metrics,
            artifacts,
            notes,
        },
    );
    let _ = server.stop();
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_until_sleeps_only_the_remaining_time() {
        let start = Instant::now();
        wait_until(start, 0);
        assert!(start.elapsed() < Duration::from_millis(50));
        wait_until(start, 60_000);
        assert!(start.elapsed() >= Duration::from_millis(60));
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn expected_covered_demands_every_occurrence() {
        let observed = vec![
            (true, "a".to_string()),
            (false, "a".to_string()),
            (true, "b".to_string()),
        ];
        let full = vec![
            (true, "a".to_string()),
            (false, "a".to_string()),
            (true, "b".to_string()),
        ];
        assert!(expected_covered(&observed, &full));
        let missing_one = vec![
            (true, "a".to_string()),
            (false, "a".to_string()),
            (true, "b".to_string()),
            (false, "b".to_string()),
        ];
        assert!(!expected_covered(&observed, &missing_one));
        let doubled = vec![
            (true, "a".to_string()),
            (true, "a".to_string()),
            (false, "a".to_string()),
        ];
        assert!(!expected_covered(&observed, &doubled));
    }

    #[test]
    fn observe_quiet_tolerates_a_still_client() {
        let path =
            std::env::temp_dir().join(format!("satuk-replay-quiet-{}.jsonl", std::process::id()));
        fs::write(
            &path,
            "{\"event\":\"map\",\"timestamp_ns\":1,\"display\":\":200\"}\n",
        )
        .expect("write");
        let finding = observe_quiet(&path, Duration::from_millis(60));
        let _ = fs::remove_file(&path);
        assert!(finding.is_none());
    }

    #[test]
    fn observe_quiet_names_new_lines() {
        let path =
            std::env::temp_dir().join(format!("satuk-replay-noisy-{}.jsonl", std::process::id()));
        fs::write(
            &path,
            "{\"event\":\"map\",\"timestamp_ns\":1,\"display\":\":200\"}\n",
        )
        .expect("write");
        let handle = thread::spawn({
            let path = path.clone();
            move || {
                thread::sleep(Duration::from_millis(30));
                let _ = fs::write(
                    &path,
                    "{\"event\":\"map\",\"timestamp_ns\":1,\"display\":\":200\"}\n{\"event\":\"key\",\"phase\":\"press\",\"keysym\":\"a\",\"timestamp_ns\":2,\"display\":\":200\"}\n",
                );
            }
        });
        let finding = observe_quiet(&path, Duration::from_millis(400));
        handle.join().expect("join writer");
        let _ = fs::remove_file(&path);
        let finding = finding.expect("a finding");
        assert!(finding.contains("1 event line(s)"), "{finding}");
        assert!(finding.contains("key"), "{finding}");
    }

    #[test]
    fn named_diff_lists_deficits_and_surpluses() {
        let expected = vec![(true, "a"), (false, "a"), (true, "b"), (false, "b")];
        let observed = vec![(true, "a"), (false, "a"), (true, "b")];
        let (missing, extra) = named_diff(&expected, &observed);
        assert_eq!(missing, vec!["release b x1".to_string()]);
        assert!(extra.is_empty());
        let (missing, extra) = named_diff(&observed, &expected);
        assert!(missing.is_empty());
        assert_eq!(extra, vec!["release b x1".to_string()]);
    }

    #[test]
    fn injection_stream_follows_the_plan_schedule() {
        use crate::demo::inject::{self, InjectionPlan};
        struct Table;
        impl KeyResolver for Table {
            fn resolve(&self, keysym: u32) -> Option<(u32, bool)> {
                Some((keysym, false))
            }
        }
        let mut plan = InjectionPlan::new();
        inject::plan_tap(&mut plan, 0x61, &Table);
        inject::plan_gap(&mut plan, Duration::from_millis(25));
        inject::plan_hold(&mut plan, 0x62, Duration::from_millis(4), &Table);
        let stream = injection_stream(&plan, &Table);
        assert_eq!(stream.len(), 4);
        assert_eq!(stream[0].at_us, 0);
        assert_eq!(stream[1].at_us, 0);
        assert_eq!(stream[2].at_us, 0);
        assert_eq!(stream[3].at_us, 4_000);
    }

    #[test]
    fn stress_start_finds_the_first_held_key() {
        let trace = traces::load(&Path::new("traces").join("typing-us.json"));
        if let Ok(trace) = trace {
            let start = stress_start(&trace);
            assert!(start.is_none(), "the typing trace carries no stress events");
        }
    }
}
