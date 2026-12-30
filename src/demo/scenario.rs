use crate::catalog;
use crate::demo::compare::{self, KeyCounts};
use crate::demo::compositor;
use crate::demo::events::PRESS;
use crate::demo::inject::{self, InjectionPlan, Injector, KeyResolver};
use crate::demo::keys;
use crate::evidence::{
    self, Artifact, ArtifactKind, Evidence, Metric, Outcome, ResultEntry, Run, SessionType, Status,
    Tier,
};
use crate::nested::NestedServer;
use crate::redact;
use serde::Deserialize;
use serde::Serialize;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command as SystemCommand;
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const MAP_WAIT: Duration = Duration::from_secs(10);
pub(crate) const CLOSE_WAIT: Duration = Duration::from_secs(15);
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(25);
pub(crate) const SETXKMAP_WAIT: Duration = Duration::from_secs(10);
pub(crate) const RESIZE_WIDTH: u32 = 640;
pub(crate) const RESIZE_HEIGHT: u32 = 400;
const SCENARIO_ID_X11: &str = "demo-x11";
const SCENARIO_ID_WAYLAND: &str = "demo-wayland";
const UPPER_A: u32 = 0x41;
const UPPER_S: u32 = 0x53;
const UPPER_T: u32 = 0x54;
const LOWER_S: u32 = 0x73;
const LOWER_F: u32 = 0x66;
const LOWER_G: u32 = 0x67;
const LOWER_H: u32 = 0x68;
const LOWER_J: u32 = 0x6a;
const LOWER_K: u32 = 0x6b;
const LOWER_L: u32 = 0x6c;
const LOWER_M: u32 = 0x6d;

pub struct ScenarioOptions {
    pub out: PathBuf,
    pub resolution: (u32, u32),
    pub timeout: Duration,
    pub client_seconds: u64,
}

pub struct ScenarioSummary {
    pub evidence_path: PathBuf,
    pub passed: usize,
    pub total: usize,
    pub exit_code: i32,
}

#[derive(Debug, Deserialize)]
pub(crate) struct EventLine {
    pub event: String,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub keysym: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    code: Option<i32>,
    #[serde(default)]
    pub window: Option<u64>,
    pub timestamp_ns: u64,
}

#[derive(Serialize)]
struct PlanRecord {
    phase: String,
    keysym: String,
    pause_ms: u64,
}

pub fn demo_binary_path() -> PathBuf {
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_satuk-demo") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join("satuk-demo");
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("satuk-demo")
}

pub(crate) fn read_events(path: &Path) -> Vec<EventLine> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

pub(crate) fn wait_for_event_line(
    path: &Path,
    predicate: &impl Fn(&EventLine) -> bool,
    deadline: Instant,
) -> Option<EventLine> {
    loop {
        for event in read_events(path) {
            if predicate(&event) {
                return Some(event);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

pub(crate) fn build_plan(mapping: &impl KeyResolver) -> InjectionPlan {
    let mut plan = InjectionPlan::new();
    inject::plan_text(&mut plan, "ığuşöç+!", mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(30));
    inject::plan_text(&mut plan, "İIıi", mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(30));
    inject::plan_text(&mut plan, "Hello, Satuk! 123", mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(25));
    inject::plan_chord(&mut plan, UPPER_A, true, false, mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(20));
    inject::plan_chord(&mut plan, UPPER_S, true, false, mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(20));
    inject::plan_chord(&mut plan, LOWER_S, false, true, mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(20));
    inject::plan_chord(&mut plan, UPPER_T, true, true, mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(25));
    inject::plan_hold(&mut plan, LOWER_F, Duration::from_millis(4), mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(12));
    inject::plan_hold(&mut plan, LOWER_G, Duration::from_millis(16), mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(8));
    inject::plan_hold(&mut plan, LOWER_H, Duration::from_millis(35), mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(18));
    push_rapid_releases(&mut plan, mapping);
    inject::plan_gap(&mut plan, Duration::from_millis(30));
    inject::plan_hold(&mut plan, LOWER_M, Duration::from_millis(300), mapping);
    plan
}

fn push_rapid_releases(plan: &mut InjectionPlan, mapping: &impl KeyResolver) {
    for keysym in [LOWER_J, LOWER_K, LOWER_L] {
        if mapping.resolve(keysym).is_some() {
            inject::push_event(plan, true, keysym, Duration::from_millis(2));
        }
    }
    for keysym in [LOWER_L, LOWER_K, LOWER_J] {
        if mapping.resolve(keysym).is_some() {
            inject::push_event(plan, false, keysym, Duration::from_millis(2));
        }
    }
}

pub(crate) fn write_plan_artifact(out: &Path, plan: Option<&InjectionPlan>) {
    let records: Vec<PlanRecord> = plan
        .map(|plan| plan.events.iter().map(record_of).collect())
        .unwrap_or_default();
    let document = serde_json::json!({
        "events": records,
        "count": records.len(),
    });
    let _ = fs::write(
        out.join("injection-plan.json"),
        serde_json::to_string_pretty(&document).unwrap_or_default(),
    );
}

fn record_of(event: &inject::PlannedEvent) -> PlanRecord {
    PlanRecord {
        phase: compare::pressed_label(event.pressed).to_string(),
        keysym: keys::name_for_keysym(event.keysym),
        pause_ms: event.pause.as_millis() as u64,
    }
}

pub(crate) fn kill_child(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub(crate) fn spawn_client(
    demo_binary: &Path,
    arguments: &[String],
    display: &str,
    out: &Path,
) -> Result<std::process::Child, String> {
    let stdout_file = fs::File::create(out.join("stdout.log"))
        .map_err(|error| format!("cannot create stdout log: {error}"))?;
    let stderr_file = fs::File::create(out.join("stderr.log"))
        .map_err(|error| format!("cannot create stderr log: {error}"))?;
    SystemCommand::new(demo_binary)
        .args(arguments)
        .env("DISPLAY", display)
        .stdout(stdout_file)
        .stderr(stderr_file)
        .spawn()
        .map_err(|error| format!("cannot start satuk-demo: {error}"))
}

fn try_setxkbmap(server: &mut NestedServer, layout: &str, out: &Path) -> Result<bool, String> {
    let stdout_path = out.join("setxkbmap.log");
    let stderr_path = out.join("setxkbmap-error.log");
    let outcome = server
        .run_command(
            std::ffi::OsStr::new("setxkbmap"),
            &[
                std::ffi::OsString::from("-display"),
                std::ffi::OsString::from(server.display_string()),
                std::ffi::OsString::from(layout),
            ],
            &stdout_path,
            &stderr_path,
            SETXKMAP_WAIT,
        )
        .map_err(|error| format!("cannot run setxkbmap: {error}"))?;
    Ok(outcome.success())
}

pub(crate) fn switch_layout(server: &mut NestedServer, out: &Path) -> (String, bool, String) {
    let available = |name: &str| {
        std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
    };
    if !available("setxkbmap") {
        return (
            "us".to_string(),
            false,
            "setxkbmap is not installed; the keyboard stayed on the default layout".to_string(),
        );
    }
    match try_setxkbmap(server, "tr", out) {
        Ok(true) => match query_layout(server, out) {
            Some(layout) if layout == "tr" => ("tr".to_string(), true, String::new()),
            Some(layout) => {
                let _ = try_setxkbmap(server, "us", out);
                (
                    "us".to_string(),
                    false,
                    format!(
                        "setxkbmap tr exited successfully but the nested server kept the {layout} layout, so the new keymap was never applied"
                    ),
                )
            }
            None => {
                let _ = try_setxkbmap(server, "us", out);
                (
                    "us".to_string(),
                    false,
                    "setxkbmap tr exited successfully but the layout query failed afterwards"
                        .to_string(),
                )
            }
        },
        Ok(false) => {
            let detail = fs::read_to_string(out.join("setxkbmap-error.log"))
                .map(|text| text.trim().to_string())
                .unwrap_or_default();
            let _ = try_setxkbmap(server, "us", out);
            let reason = if detail.is_empty() {
                "setxkbmap tr failed and the layout fell back to us".to_string()
            } else {
                format!("setxkbmap tr failed ({detail}); the layout fell back to us")
            };
            ("us".to_string(), false, reason)
        }
        Err(message) => ("us".to_string(), false, message),
    }
}

pub(crate) fn query_layout(server: &mut NestedServer, out: &Path) -> Option<String> {
    let stdout_path = out.join("setxkbmap-query.log");
    let stderr_path = out.join("setxkbmap-query-error.log");
    let outcome = server
        .run_command(
            std::ffi::OsStr::new("setxkbmap"),
            &[
                std::ffi::OsString::from("-display"),
                std::ffi::OsString::from(server.display_string()),
                std::ffi::OsString::from("-query"),
            ],
            &stdout_path,
            &stderr_path,
            SETXKMAP_WAIT,
        )
        .ok()?;
    if !outcome.success() {
        return None;
    }
    let text = fs::read_to_string(&stdout_path).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("layout:"))
        .map(|layout| layout.trim().to_string())
}

pub(crate) fn result(
    id: &str,
    status: Status,
    outcome: Outcome,
    detail: String,
    duration_ms: u64,
) -> ResultEntry {
    ResultEntry {
        id: id.to_string(),
        status,
        outcome,
        detail,
        duration_ms,
    }
}

fn finish(
    options: &ScenarioOptions,
    session: SessionType,
    scenario: &str,
    results: Vec<ResultEntry>,
    metrics: Vec<Metric>,
    artifacts: Vec<Artifact>,
    notes: Vec<String>,
) -> Result<ScenarioSummary, String> {
    finish_with(
        options,
        session,
        scenario,
        "",
        EvidenceBundle {
            results,
            metrics,
            artifacts,
            notes,
        },
    )
}

pub(crate) struct EvidenceBundle {
    pub results: Vec<ResultEntry>,
    pub metrics: Vec<Metric>,
    pub artifacts: Vec<Artifact>,
    pub notes: Vec<String>,
}

pub(crate) fn finish_with(
    options: &ScenarioOptions,
    session: SessionType,
    scenario: &str,
    reproduction_suffix: &str,
    bundle: EvidenceBundle,
) -> Result<ScenarioSummary, String> {
    let EvidenceBundle {
        results,
        metrics,
        artifacts,
        notes,
    } = bundle;
    let reproduction = format!(
        "satuk-qa scenario {scenario} --out <dir> --resolution {}x{} --timeout-s {} --seconds {}{}",
        options.resolution.0,
        options.resolution.1,
        options.timeout.as_secs(),
        options.client_seconds,
        reproduction_suffix,
    );
    let seconds = evidence::now_unix_seconds();
    let mut document = Evidence {
        version: evidence::SCHEMA_VERSION,
        run: Run {
            run_id: format!("{scenario}-{}", evidence::compact_utc(seconds)),
            utc: evidence::format_utc(seconds),
            scenario: scenario.to_string(),
            tier: Tier::Nested,
            revision: evidence::source_revision(),
            lockfile_sha256: evidence::lockfile_digest(Path::new("Cargo.lock")),
            profile: evidence::build_profile(),
            locale: catalog::active_locale(),
        },
        environment: evidence::detect_environment(
            format!("{}x{}", options.resolution.0, options.resolution.1),
            None,
            None,
            session,
            evidence::GraphicsMode::Software,
        ),
        results,
        metrics,
        artifacts,
        reproduction,
        notes,
    };
    let findings_label = scan_corpus(&options.out, &document);
    if findings_label.is_empty() {
        document.results.push(result(
            "evidence-redaction",
            Status::Pass,
            Outcome::Measured,
            "no secret patterns found in scenario details, notes or captured logs".to_string(),
            0,
        ));
    } else {
        document.results.push(result(
            "evidence-redaction",
            Status::Fail,
            Outcome::Measured,
            format!("redaction findings: {findings_label}"),
            0,
        ));
    }
    let evidence_path = options.out.join("evidence.json");
    let text = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("cannot serialize evidence: {error}"))?;
    fs::write(&evidence_path, text).map_err(|error| format!("cannot write evidence: {error}"))?;
    write_checksums(&options.out)?;
    let passed = document
        .results
        .iter()
        .filter(|entry| entry.status == Status::Pass)
        .count();
    let total = document.results.len();
    Ok(ScenarioSummary {
        evidence_path,
        passed,
        total,
        exit_code: if passed == total { 0 } else { 1 },
    })
}

fn scan_corpus(out: &Path, document: &Evidence) -> String {
    let mut corpus = String::new();
    corpus.push_str(&document.reproduction);
    corpus.push('\n');
    for note in &document.notes {
        corpus.push_str(note);
        corpus.push('\n');
    }
    for entry in &document.results {
        corpus.push_str(&entry.detail);
        corpus.push('\n');
    }
    for metric in &document.metrics {
        corpus.push_str(&metric.name);
        corpus.push('\n');
        corpus.push_str(&metric.method);
        corpus.push('\n');
    }
    for name in [
        "stdout.log",
        "stderr.log",
        "demo-events.jsonl",
        "injection-plan.json",
        "setxkbmap.log",
        "setxkbmap-error.log",
        "trace.json",
        "trace-typing.json",
        "trace-stress.json",
    ] {
        if let Ok(text) = fs::read_to_string(out.join(name)) {
            corpus.push_str(&text);
            corpus.push('\n');
        }
    }
    let findings = redact::scan_text(&corpus, evidence::local_hostname().as_deref());
    if findings.is_empty() {
        String::new()
    } else {
        let mut labels: Vec<&str> = findings
            .iter()
            .map(|finding| finding.kind.label())
            .collect();
        labels.sort();
        labels.dedup();
        labels.join(", ")
    }
}

pub(crate) fn write_checksums(out: &Path) -> Result<(), String> {
    let mut names: Vec<String> = Vec::new();
    let entries =
        fs::read_dir(out).map_err(|error| format!("cannot list output directory: {error}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "SHA256SUMS" {
            continue;
        }
        if entry.path().is_file() {
            names.push(name);
        }
    }
    names.sort();
    let mut lines = Vec::new();
    for name in names {
        let digest = crate::hash::sha256_file(&out.join(&name))
            .map_err(|error| format!("cannot hash {name}: {error}"))?;
        lines.push(format!("{digest}  {name}"));
    }
    fs::write(out.join("SHA256SUMS"), lines.join("\n") + "\n")
        .map_err(|error| format!("cannot write SHA256SUMS: {error}"))?;
    Ok(())
}

pub(crate) fn artifact(
    out: &Path,
    name: &str,
    kind: ArtifactKind,
    proves: &str,
) -> Option<Artifact> {
    evidence::artifact_for_file(out, name, kind, proves)
}

pub fn run_demo_x11(options: &ScenarioOptions) -> Result<ScenarioSummary, String> {
    let started = Instant::now();
    fs::create_dir_all(&options.out)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    let mut server = NestedServer::start(options.resolution.0, options.resolution.1)
        .map_err(|error| format!("cannot start nested Xvfb: {error}"))?;
    let display = server.display_string();
    let (layout, layout_ok, layout_detail) = switch_layout(&mut server, &options.out);

    let demo_binary = demo_binary_path();
    let arguments = vec![
        "x11".to_string(),
        "--seconds".to_string(),
        options.client_seconds.to_string(),
        "--log".to_string(),
        options
            .out
            .join("demo-events.jsonl")
            .to_string_lossy()
            .to_string(),
        "--title".to_string(),
        "Satuk demo probe".to_string(),
        "--size".to_string(),
        "480x320".to_string(),
    ];
    let mut child = match spawn_client(&demo_binary, &arguments, &display, &options.out) {
        Ok(child) => child,
        Err(message) => {
            let _ = server.stop();
            return Err(message);
        }
    };
    let events_path = options.out.join("demo-events.jsonl");
    let map_event = wait_for_event_line(
        &events_path,
        &|event: &EventLine| event.event == "map",
        Instant::now() + MAP_WAIT,
    );

    let mut results: Vec<ResultEntry> = Vec::new();
    let injector = Injector::connect(Some(&display)).ok();
    let mapping = injector
        .as_ref()
        .and_then(|probe| probe.keyboard_mapping().ok());
    let shift_keycode = mapping
        .as_ref()
        .and_then(|mapping| mapping.resolve(keys::SHIFT_L));

    let mut plan: Option<InjectionPlan> = None;
    match map_event {
        Some(map_event) => {
            let window = map_event.window.unwrap_or(0) as u32;
            results.push(result(
                "demo-map",
                Status::Pass,
                Outcome::Measured,
                format!("the demo window mapped as window {window} on display {display}"),
                started.elapsed().as_millis() as u64,
            ));
            if let (Some(probe), Some(mapping), Some((shift_code, _))) =
                (&injector, &mapping, shift_keycode)
            {
                let built = build_plan(mapping);
                if let Err(error) = probe.focus_window(window) {
                    results.push(result(
                        "demo-map",
                        Status::Fail,
                        Outcome::Measured,
                        format!("cannot focus the demo window: {error}"),
                        started.elapsed().as_millis() as u64,
                    ));
                }
                if let Err(error) = probe.run_plan(&built, mapping, shift_code as u8) {
                    results.push(result(
                        "demo-key-events",
                        Status::Fail,
                        Outcome::Measured,
                        format!("injection stopped early: {error}"),
                        started.elapsed().as_millis() as u64,
                    ));
                }
                let _ = probe.flush();
                if probe
                    .configure_window(window, RESIZE_WIDTH, RESIZE_HEIGHT)
                    .is_ok()
                {
                    let _ = probe.flush();
                    wait_for_event_line(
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
            results.push(result(
                "demo-map",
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
    write_plan_artifact(&options.out, plan.as_ref());

    let exit_deadline = Instant::now() + CLOSE_WAIT;
    let mut child_code = None;
    let mut child_signal = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                child_code = status.code();
                child_signal = status.signal();
                break;
            }
            Ok(None) => {
                if Instant::now() >= exit_deadline {
                    timed_out = true;
                    kill_child(&mut child);
                    break;
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => {
                timed_out = true;
                break;
            }
        }
    }
    let events = read_events(&events_path);

    results.push(result(
        SCENARIO_ID_X11,
        if !timed_out && child_code == Some(0) {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if timed_out {
            format!(
                "the demo client exceeded its timeout of {} s and was killed",
                options.timeout.as_secs()
            )
        } else if let Some(signal) = child_signal {
            format!("the demo client was terminated by signal {signal}")
        } else {
            format!(
                "the demo client exited with code {}",
                child_code.unwrap_or_default()
            )
        },
        started.elapsed().as_millis() as u64,
    ));

    evaluate_events(
        &events,
        plan.as_ref(),
        &mut results,
        &layout,
        started.elapsed().as_millis() as u64,
    );

    if layout_ok {
        results.push(result(
            "demo-keyboard-layout",
            Status::Pass,
            Outcome::Measured,
            "setxkbmap switched the nested server to the tr layout".to_string(),
            0,
        ));
    } else {
        results.push(result(
            "demo-keyboard-layout",
            Status::Blocked,
            Outcome::Unsupported,
            format!("the Turkish layout could not be applied: {layout_detail}"),
            0,
        ));
    }

    let mut metrics = Vec::new();
    let observed_keys = events.iter().filter(|event| event.event == "key").count();
    metrics.push(Metric {
        name: "observed-key-events".to_string(),
        value: observed_keys as f64,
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
    for (name, gap) in hold_gaps(&events) {
        metrics.push(Metric {
            name: format!("hold-gap-{name}"),
            value: gap,
            unit: "ms".to_string(),
            method: "client-side timestamp difference between a held key press and release"
                .to_string(),
            uncertainty: Some(2.0),
        });
    }

    let mut notes = vec![
        format!("keyboard layout requested tr, active layout {layout}"),
        format!("display {display}"),
    ];
    if !layout_detail.is_empty() {
        notes.push(layout_detail);
    }
    if let Some(plan) = plan.as_ref()
        && !plan.unsupported.is_empty()
    {
        let joined: Vec<String> = plan.unsupported.iter().map(char::to_string).collect();
        notes.push(format!(
            "characters not producible on the active layout: {}",
            joined.join(" ")
        ));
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
        if let Some(entry) = artifact(&options.out, name, kind, proves) {
            artifacts.push(entry);
        }
    }

    let summary = finish(
        options,
        SessionType::X11,
        SCENARIO_ID_X11,
        results,
        metrics,
        artifacts,
        notes,
    );
    let _ = server.stop();
    summary
}

fn evaluate_events(
    events: &[EventLine],
    plan: Option<&InjectionPlan>,
    results: &mut Vec<ResultEntry>,
    layout: &str,
    duration_ms: u64,
) {
    let observed: Vec<(bool, &str)> = events
        .iter()
        .filter(|event| event.event == "key")
        .map(|event| {
            (
                event.phase.as_deref() == Some(PRESS),
                event.keysym.as_deref().unwrap_or(""),
            )
        })
        .collect();
    let Some(plan) = plan else {
        results.push(result(
            "demo-key-events",
            Status::Fail,
            Outcome::Measured,
            "the injection plan was not built, so no keys could be compared".to_string(),
            duration_ms,
        ));
        results.push(result(
            "demo-resize",
            Status::Fail,
            Outcome::Measured,
            "no resize check ran because the injection stage was unavailable".to_string(),
            duration_ms,
        ));
        results.push(result(
            "demo-close",
            Status::Fail,
            Outcome::Measured,
            "no close check ran because the injection stage was unavailable".to_string(),
            duration_ms,
        ));
        results.push(result(
            "demo-exit",
            Status::Fail,
            Outcome::Measured,
            "no exit check ran because the injection stage was unavailable".to_string(),
            duration_ms,
        ));
        results.push(result(
            "demo-holds",
            Status::Blocked,
            Outcome::Untested,
            "no held keys were injected".to_string(),
            0,
        ));
        results.push(result(
            "demo-turkish-text",
            Status::Blocked,
            Outcome::Untested,
            "no text was injected".to_string(),
            0,
        ));
        return;
    };
    let expected = plan.expected_pairs();
    let borrowed_expected: Vec<(bool, &str)> = expected
        .iter()
        .map(|(pressed, name)| (*pressed, name.as_str()))
        .collect();
    let counts: KeyCounts = compare::compare_events(&borrowed_expected, &observed);
    results.push(result(
        "demo-key-events",
        if counts.total_defects() == 0 {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        format!(
            "missing {}, extra {}, stuck {}, duplicate {}, order breaks {} over {} injected and {} received key events on the {layout} layout",
            counts.missing,
            counts.extra,
            counts.stuck,
            counts.duplicate,
            counts.order_breaks,
            expected.len(),
            observed.len(),
        ),
        duration_ms,
    ));
    let resize_seen = events.iter().any(|event| {
        event.event == "resize"
            && event.width == Some(RESIZE_WIDTH)
            && event.height == Some(RESIZE_HEIGHT)
    });
    results.push(result(
        "demo-resize",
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
        duration_ms,
    ));
    let close_seen = events
        .iter()
        .any(|event| event.event == "close" && event.reason.as_deref() == Some("delete-window"));
    results.push(result(
        "demo-close",
        if close_seen {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if close_seen {
            "the client closed on the WM_DELETE_WINDOW client message".to_string()
        } else {
            "no close line with reason delete-window was recorded".to_string()
        },
        duration_ms,
    ));
    let exit_seen = events
        .iter()
        .any(|event| event.event == "exit" && event.code == Some(0));
    results.push(result(
        "demo-exit",
        if exit_seen {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if exit_seen {
            "the client logged exit code 0 after the close".to_string()
        } else {
            "no exit line with code 0 was recorded".to_string()
        },
        duration_ms,
    ));
    evaluate_holds(events, results, duration_ms);
    evaluate_rapid(events, results, duration_ms);
    evaluate_turkish(plan, events, layout, results, duration_ms);
}

fn evaluate_holds(events: &[EventLine], results: &mut Vec<ResultEntry>, duration_ms: u64) {
    let holds = [
        ("f", LOWER_F, 4.0),
        ("g", LOWER_G, 16.0),
        ("h", LOWER_H, 35.0),
    ];
    let mut missing: Vec<&str> = Vec::new();
    let mut measured: Vec<String> = Vec::new();
    let mut too_fast = false;
    for (name, keysym, injected_ms) in holds {
        let target = keys::name_for_keysym(keysym);
        let press = events.iter().position(|event| {
            event.event == "key"
                && event.phase.as_deref() == Some(PRESS)
                && event.keysym.as_deref() == Some(target.as_str())
        });
        let Some(press) = press else {
            missing.push(name);
            continue;
        };
        let release = events[press..]
            .iter()
            .position(|event| {
                event.event == "key"
                    && event.phase.as_deref() != Some(PRESS)
                    && event.keysym.as_deref() == Some(target.as_str())
            })
            .map(|offset| press + offset);
        let Some(release) = release else {
            missing.push(name);
            continue;
        };
        let gap = (events[release].timestamp_ns - events[press].timestamp_ns) as f64 / 1_000_000.0;
        measured.push(format!(
            "{name} {gap:.1} ms client-side against {injected_ms} ms injected"
        ));
        if gap + 3.0 < injected_ms {
            too_fast = true;
        }
    }
    results.push(result(
        "demo-holds",
        if missing.is_empty() && !too_fast {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if missing.is_empty() && !too_fast {
            format!("held keys delivered with gaps: {}", measured.join("; "))
        } else {
            let mut detail = String::new();
            if !missing.is_empty() {
                detail.push_str(&format!("missing holds: {};", missing.join(", ")));
            }
            if too_fast {
                detail.push_str("a release arrived implausibly early;");
            }
            detail.push_str(&format!(" observed: {}", measured.join("; ")));
            detail
        },
        duration_ms,
    ));
}

fn hold_gaps(events: &[EventLine]) -> Vec<(String, f64)> {
    let holds = [("f", LOWER_F), ("g", LOWER_G), ("h", LOWER_H)];
    let mut gaps = Vec::new();
    for (name, keysym) in holds {
        let target = keys::name_for_keysym(keysym);
        let press = events.iter().position(|event| {
            event.event == "key"
                && event.phase.as_deref() == Some(PRESS)
                && event.keysym.as_deref() == Some(target.as_str())
        });
        let release = events.iter().position(|event| {
            event.event == "key"
                && event.phase.as_deref() != Some(PRESS)
                && event.keysym.as_deref() == Some(target.as_str())
        });
        if let (Some(press), Some(release)) = (press, release)
            && release > press
        {
            let gap =
                (events[release].timestamp_ns - events[press].timestamp_ns) as f64 / 1_000_000.0;
            gaps.push((name.to_string(), gap));
        }
    }
    gaps
}

fn evaluate_rapid(events: &[EventLine], results: &mut Vec<ResultEntry>, duration_ms: u64) {
    let rapid = ["j", "k", "l"];
    let complete = rapid.iter().all(|name| {
        events.iter().any(|event| {
            event.event == "key"
                && event.phase.as_deref() == Some(PRESS)
                && event.keysym.as_deref() == Some(name)
        }) && events.iter().any(|event| {
            event.event == "key"
                && event.phase.as_deref() != Some(PRESS)
                && event.keysym.as_deref() == Some(name)
        })
    });
    let long_held = events.iter().any(|event| {
        event.event == "key"
            && event.phase.as_deref() == Some(PRESS)
            && event.keysym.as_deref() == Some("m")
    }) && events.iter().any(|event| {
        event.event == "key"
            && event.phase.as_deref() != Some(PRESS)
            && event.keysym.as_deref() == Some("m")
    });
    results.push(result(
        "demo-rapid-releases",
        if complete && long_held {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        format!(
            "rapid releases and the 300 ms long hold {} delivered",
            if complete && long_held {
                "were"
            } else {
                "were not"
            }
        ),
        duration_ms,
    ));
}

struct NameTable;

impl KeyResolver for NameTable {
    fn resolve(&self, keysym: u32) -> Option<(u32, bool)> {
        Some((keysym, false))
    }
}

fn evaluate_turkish(
    plan: &InjectionPlan,
    events: &[EventLine],
    layout: &str,
    results: &mut Vec<ResultEntry>,
    duration_ms: u64,
) {
    if !plan.unsupported.is_empty() {
        let joined: Vec<String> = plan.unsupported.iter().map(char::to_string).collect();
        results.push(result(
            "demo-turkish-text",
            Status::Blocked,
            Outcome::Unsupported,
            format!(
                "Turkish text could not be produced on the {layout} layout; missing: {}",
                joined.join(" ")
            ),
            duration_ms,
        ));
        return;
    }
    let mut segment = InjectionPlan::new();
    inject::plan_text(&mut segment, "ığuşöç+!", &NameTable);
    inject::plan_text(&mut segment, "İIıi", &NameTable);
    let expected_pairs = segment.expected_pairs();
    let planned_presses: Vec<&str> = expected_pairs
        .iter()
        .filter(|(pressed, name)| *pressed && name != "Shift_L")
        .map(|(_, name)| name.as_str())
        .collect();
    let observed_presses: Vec<&str> = events
        .iter()
        .filter(|event| event.event == "key" && event.phase.as_deref() == Some(PRESS))
        .filter_map(|event| event.keysym.as_deref())
        .collect();
    let missing: Vec<&str> = planned_presses
        .iter()
        .filter(|name| !observed_presses.contains(name))
        .copied()
        .collect();
    results.push(result(
        "demo-turkish-text",
        if missing.is_empty() {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if missing.is_empty() {
            format!(
                "all {} Turkish segment presses arrived on the {layout} layout",
                planned_presses.len()
            )
        } else {
            format!(
                "Turkish presses missing from the client log on the {layout} layout: {}",
                missing.join(", ")
            )
        },
        duration_ms,
    ));
}

pub fn run_demo_wayland(options: &ScenarioOptions) -> Result<ScenarioSummary, String> {
    let started = Instant::now();
    fs::create_dir_all(&options.out)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    let mut results: Vec<ResultEntry> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    match wayland_socket_path() {
        None => {
            results.push(result(
                SCENARIO_ID_WAYLAND,
                Status::Blocked,
                Outcome::Untested,
                "no Wayland compositor socket was found: XDG_RUNTIME_DIR is unset or the WAYLAND_DISPLAY socket does not exist".to_string(),
                started.elapsed().as_millis() as u64,
            ));
            notes.push("the demo-wayland scenario needs a live Wayland compositor socket; none was present".to_string());
        }
        Some(path) => {
            run_wayland_client_checks(options, started, path, None, &mut results, &mut notes)?;
        }
    }
    let artifacts = wayland_artifacts(&options.out);
    finish(
        options,
        SessionType::Wayland,
        SCENARIO_ID_WAYLAND,
        results,
        Vec::new(),
        artifacts,
        notes,
    )
}

pub fn run_demo_wayland_with_compositor(
    options: &ScenarioOptions,
    spec: &compositor::CompositorSpec,
) -> Result<ScenarioSummary, String> {
    let started = Instant::now();
    fs::create_dir_all(&options.out)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    let mut results: Vec<ResultEntry> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    notes.push(EXTERNAL_COMPOSITOR_NOTE.to_string());
    let runtime_dir = compositor::create_runtime_dir()
        .map_err(|error| format!("cannot create the compositor runtime directory: {error}"))?;
    let stdout_path = options.out.join("compositor-stdout.log");
    let stderr_path = options.out.join("compositor-stderr.log");
    let mut run = match compositor::CompositorRun::spawn(
        spec,
        &runtime_dir,
        &compositor::next_display_name(),
        &stdout_path,
        &stderr_path,
    ) {
        Ok(run) => run,
        Err(error) => {
            let _ = fs::remove_dir_all(&runtime_dir);
            results.push(result(
                "demo-wayland-compositor",
                Status::Fail,
                Outcome::Measured,
                format!("the compositor command failed to start: {error}"),
                started.elapsed().as_millis() as u64,
            ));
            let artifacts = wayland_artifacts(&options.out);
            return finish(
                options,
                SessionType::Wayland,
                SCENARIO_ID_WAYLAND,
                results,
                Vec::new(),
                artifacts,
                notes,
            );
        }
    };
    notes.push(format!(
        "the compositor was started as pid {} with WAYLAND_DISPLAY {} in a temporary XDG_RUNTIME_DIR",
        run.pid(),
        run.display_name
    ));
    let socket_ready = run.wait_for_socket(compositor::SOCKET_WAIT);
    results.push(result(
        "demo-wayland-compositor",
        if socket_ready {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if socket_ready {
            format!(
                "the compositor socket {:?} of pid {} appeared within {} s",
                run.socket_path,
                run.pid(),
                compositor::SOCKET_WAIT.as_secs()
            )
        } else {
            format!(
                "no compositor socket appeared within {} s",
                compositor::SOCKET_WAIT.as_secs()
            )
        },
        started.elapsed().as_millis() as u64,
    ));
    if socket_ready {
        run_wayland_client_checks(
            options,
            started,
            run.socket_path.clone(),
            Some((&runtime_dir, run.display_name.clone())),
            &mut results,
            &mut notes,
        )?;
    } else {
        results.push(result(
            SCENARIO_ID_WAYLAND,
            Status::Blocked,
            Outcome::Untested,
            "the compositor socket never appeared, so the demo client was not started".to_string(),
            started.elapsed().as_millis() as u64,
        ));
    }
    let stop_outcome = run.stop();
    drop(run);
    results.push(result(
        "demo-wayland-compositor-stop",
        if stop_outcome.reaped {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if !stop_outcome.reaped {
            "the compositor process could not be reaped".to_string()
        } else if stop_outcome.forced {
            "the compositor ignored SIGTERM and was killed".to_string()
        } else if stop_outcome.clean {
            "the compositor exited cleanly after the stop request".to_string()
        } else {
            "the compositor stopped on the SIGTERM request and was reaped".to_string()
        },
        started.elapsed().as_millis() as u64,
    ));
    let mut artifacts = wayland_artifacts(&options.out);
    for (name, proves) in [
        (
            "compositor-stdout.log",
            "Captured standard output of the external compositor",
        ),
        (
            "compositor-stderr.log",
            "Captured standard error of the external compositor",
        ),
    ] {
        if let Some(entry) = artifact(&options.out, name, ArtifactKind::Log, proves) {
            artifacts.push(entry);
        }
    }
    finish(
        options,
        SessionType::Wayland,
        SCENARIO_ID_WAYLAND,
        results,
        Vec::new(),
        artifacts,
        notes,
    )
}

const EXTERNAL_COMPOSITOR_NOTE: &str = "real compositor runs happen in evidence runs, not CI; the --compositor mode drives the compositor named on the command line";

fn wayland_artifacts(out: &Path) -> Vec<Artifact> {
    let mut artifacts = Vec::new();
    for (name, proves) in [
        ("stdout.log", "Captured standard output of the demo client"),
        ("stderr.log", "Captured standard error of the demo client"),
    ] {
        if let Some(entry) = artifact(out, name, ArtifactKind::Log, proves) {
            artifacts.push(entry);
        }
    }
    if out.join("demo-events.jsonl").exists()
        && let Some(entry) = artifact(
            out,
            "demo-events.jsonl",
            ArtifactKind::Log,
            "JSON Lines event log recorded by the satuk-demo client",
        )
    {
        artifacts.push(entry);
    }
    artifacts
}

fn run_wayland_client_checks(
    options: &ScenarioOptions,
    started: Instant,
    socket: PathBuf,
    runtime_env: Option<(&Path, String)>,
    results: &mut Vec<ResultEntry>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let demo_binary = demo_binary_path();
    let arguments = vec![
        "wayland".to_string(),
        "--seconds".to_string(),
        options.client_seconds.min(6).to_string(),
        "--log".to_string(),
        options
            .out
            .join("demo-events.jsonl")
            .to_string_lossy()
            .to_string(),
        "--title".to_string(),
        "Satuk demo probe".to_string(),
        "--size".to_string(),
        "480x320".to_string(),
    ];
    let stdout_file = fs::File::create(options.out.join("stdout.log"))
        .map_err(|error| format!("cannot create stdout log: {error}"))?;
    let stderr_file = fs::File::create(options.out.join("stderr.log"))
        .map_err(|error| format!("cannot create stderr log: {error}"))?;
    let mut command = SystemCommand::new(&demo_binary);
    command
        .args(&arguments)
        .stdout(stdout_file)
        .stderr(stderr_file);
    if let Some((dir, display)) = runtime_env {
        command.env("XDG_RUNTIME_DIR", dir);
        command.env("WAYLAND_DISPLAY", display);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start satuk-demo: {error}"))?;
    let events_path = options.out.join("demo-events.jsonl");
    let mapped = wait_for_event_line(
        &events_path,
        &|event: &EventLine| event.event == "map",
        Instant::now() + MAP_WAIT,
    );
    results.push(result(
        "demo-wayland-map",
        if mapped.is_some() {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if mapped.is_some() {
            format!("the demo window mapped on the compositor socket {socket:?}")
        } else {
            "the demo window did not map on the compositor".to_string()
        },
        started.elapsed().as_millis() as u64,
    ));
    let mut code = None;
    let exit_deadline = Instant::now() + CLOSE_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                code = status.code();
                break;
            }
            Ok(None) => {
                if Instant::now() >= exit_deadline {
                    kill_child(&mut child);
                    code = child.wait().ok().and_then(|status| status.code());
                    break;
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => break,
        }
    }
    let events = read_events(&events_path);
    let exited = code == Some(0)
        && events
            .iter()
            .any(|event| event.event == "exit" && event.code == Some(0));
    results.push(result(
        SCENARIO_ID_WAYLAND,
        if exited { Status::Pass } else { Status::Fail },
        Outcome::Measured,
        if exited {
            "the demo client exited cleanly on the Wayland compositor".to_string()
        } else {
            format!("the demo client did not exit cleanly (code {code:?})")
        },
        started.elapsed().as_millis() as u64,
    ));
    notes.push(format!(
        "the demo-wayland scenario ran against the compositor socket {socket:?}"
    ));
    Ok(())
}

fn wayland_socket_path() -> Option<PathBuf> {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".to_string());
    let candidate = PathBuf::from(&display);
    if candidate.is_absolute() {
        return Some(candidate);
    }
    let mut path = PathBuf::from(runtime_dir);
    path.push(display);
    if path.exists() { Some(path) } else { None }
}
