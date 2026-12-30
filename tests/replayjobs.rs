use satukqa::demo::replay::{ReplayOptions, run_record_x11, run_replay_x11};
use satukqa::demo::scenario::ScenarioOptions;
use satukqa::evidence::{Evidence, Status, verify_document};
use satukqa::nested;
use satukqa::traces::{self, TraceEvent};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn temp_out(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("satuk-qa-replay-{}-{}", std::process::id(), name))
}

fn replay_options(trace: &Path, out: PathBuf) -> ReplayOptions {
    ReplayOptions {
        out,
        resolution: (800, 600),
        timeout: Duration::from_secs(60),
        client_seconds: 20,
        trace: trace.to_path_buf(),
    }
}

fn record_options(out: PathBuf) -> ScenarioOptions {
    ScenarioOptions {
        out,
        resolution: (800, 600),
        timeout: Duration::from_secs(60),
        client_seconds: 20,
    }
}

fn load_evidence(path: &Path) -> Evidence {
    let text = fs::read_to_string(path).expect("read evidence");
    serde_json::from_str(&text).expect("parse evidence")
}

fn result_of<'a>(document: &'a Evidence, id: &str) -> &'a satukqa::evidence::ResultEntry {
    document
        .results
        .iter()
        .find(|entry| entry.id == id)
        .unwrap_or_else(|| panic!("result {} is missing", id))
}

fn assert_all_pass(document: &Evidence) {
    for entry in &document.results {
        assert!(
            entry.status != Status::Fail,
            "check {} failed: {}",
            entry.id,
            entry.detail
        );
    }
    assert_eq!(
        document
            .results
            .iter()
            .filter(|entry| entry.status == Status::Pass)
            .count(),
        document.results.len(),
        "every result must pass"
    );
}

fn counts_of(detail: &str) -> String {
    let prefix = "missing ";
    let start = detail.find(prefix).expect("counts in detail");
    let end = detail[start..]
        .find(" key events")
        .map(|offset| start + offset)
        .expect("counts end in detail");
    detail[start..end].to_string()
}

#[test]
fn shipped_traces_load_and_carry_the_documented_segments() {
    let typing = traces::load(&manifest_dir().join("traces/typing-us.json")).expect("typing");
    let stress = traces::load(&manifest_dir().join("traces/stress-holds.json")).expect("stress");
    assert_eq!(typing.version, 1);
    assert_eq!(stress.version, 1);
    assert!(!typing.events.is_empty());
    assert!(!stress.events.is_empty());
    assert_eq!(typing.header.keyboard_layout, "us");
    assert_eq!(stress.header.keyboard_layout, "us");
    assert!(typing.expects().iter().all(|(_, keysym)| *keysym != "f"));
    let schedule: Vec<(bool, String, u64)> = stress
        .inject_events()
        .map(|(pressed, keysym, at_us)| (pressed, keysym.to_string(), at_us))
        .collect();
    let held = |keysym: &str| -> u64 {
        let press = schedule
            .iter()
            .find(|(pressed, name, _)| *pressed && name == keysym)
            .expect("press");
        let release = schedule
            .iter()
            .find(|(pressed, name, _)| !*pressed && name == keysym)
            .expect("release");
        release.2 - press.2
    };
    assert_eq!(held("f"), 4_000);
    assert_eq!(held("g"), 16_000);
    assert_eq!(held("h"), 35_000);
    assert_eq!(held("m"), 300_000);
    for keysym in ["j", "k", "l"] {
        assert!(
            schedule
                .iter()
                .any(|(pressed, name, _)| *pressed && name == keysym)
        );
    }
    assert!(
        stress.events.iter().any(
            |event| matches!(event, TraceEvent::ExpectNothing { for_us } if *for_us == 120_000)
        )
    );
    assert!(stress.events.iter().any(|event| matches!(
        event,
        TraceEvent::Resize {
            width: 640,
            height: 400
        }
    )));
    let digits = ["1", "2", "3"];
    for digit in digits {
        assert!(
            typing.events.iter().any(
                |event| matches!(&event, TraceEvent::InjectPress { keysym, .. } if keysym == digit)
            ),
            "the typing trace carries the digit {digit}"
        );
    }
    assert!(typing.events.iter().any(
        |event| matches!(&event, TraceEvent::InjectPress { keysym, .. } if keysym == "Shift_L")
    ));
}

#[test]
fn replay_x11_replays_both_shipped_traces_cleanly() {
    if !nested::xvfb_available() {
        return;
    }
    for (name, path) in [
        ("typing", manifest_dir().join("traces/typing-us.json")),
        ("stress", manifest_dir().join("traces/stress-holds.json")),
    ] {
        let out = temp_out(name);
        let summary = run_replay_x11(&replay_options(&path, out.clone())).expect("run replay");
        assert_eq!(summary.exit_code, 0, "the {name} replay must pass");
        let document = load_evidence(&summary.evidence_path);
        assert_all_pass(&document);
        let keys = result_of(&document, "replay-client-keys");
        assert!(keys.detail.contains("missing 0"), "{}", keys.detail);
        assert!(keys.detail.contains("extra 0"), "{}", keys.detail);
        verify_document(&summary.evidence_path).expect("verify clean evidence");
        let _ = fs::remove_dir_all(&out);
    }
}

#[test]
fn replay_x11_is_deterministic_across_two_fresh_xvfbs() {
    if !nested::xvfb_available() {
        return;
    }
    let trace = manifest_dir().join("traces/stress-holds.json");
    let mut details = Vec::new();
    for index in 0..2 {
        let out = temp_out(&format!("determinism-{index}"));
        let summary = run_replay_x11(&replay_options(&trace, out.clone())).expect("run replay");
        assert_eq!(summary.exit_code, 0);
        let document = load_evidence(&summary.evidence_path);
        let keys = result_of(&document, "replay-client-keys");
        assert_eq!(keys.status, Status::Pass);
        details.push(counts_of(&keys.detail));
        let _ = fs::remove_dir_all(&out);
    }
    assert_eq!(details[0], details[1], "{details:?}");
}

#[test]
fn replay_x11_reports_an_injected_duplicate_individually() {
    if !nested::xvfb_available() {
        return;
    }
    let mut corrupted = traces::load(&manifest_dir().join("traces/typing-us.json")).expect("load");
    let position = corrupted
        .events
        .iter()
        .position(
            |event| matches!(event, TraceEvent::InjectRelease { keysym, .. } if keysym == "u"),
        )
        .expect("the first release u");
    let at_us = match &corrupted.events[position] {
        TraceEvent::InjectRelease { at_us, .. } => *at_us,
        _ => unreachable!("matched release"),
    };
    corrupted.events.insert(
        position + 1,
        TraceEvent::InjectPress {
            keysym: "u".to_string(),
            at_us,
        },
    );
    corrupted.events.insert(
        position + 2,
        TraceEvent::InjectRelease {
            keysym: "u".to_string(),
            at_us,
        },
    );
    let path = temp_out("corrupted-source.json");
    traces::save(&path, &corrupted).expect("save corrupted trace");
    let out = temp_out("corrupted");
    let summary = run_replay_x11(&replay_options(&path, out.clone())).expect("run replay");
    let _ = fs::remove_file(&path);
    assert_ne!(summary.exit_code, 0, "the corrupted replay must fail");
    let document = load_evidence(&summary.evidence_path);
    let keys = result_of(&document, "replay-client-keys");
    assert_eq!(keys.status, Status::Fail);
    assert!(keys.detail.contains("extra 2"), "{}", keys.detail);
    assert!(
        keys.detail.contains("press u x1") && keys.detail.contains("release u x1"),
        "{}",
        keys.detail
    );
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn record_x11_round_trips_into_clean_replays() {
    if !nested::xvfb_available() {
        return;
    }
    let out = temp_out("record");
    let summary = run_record_x11(&record_options(out.clone())).expect("run record");
    assert_eq!(summary.exit_code, 0, "the record run must pass");
    let record_document = load_evidence(&summary.evidence_path);
    assert_all_pass(&record_document);
    verify_document(&summary.evidence_path).expect("verify clean evidence");
    for name in ["trace-typing.json", "trace-stress.json"] {
        let recorded = out.join(name);
        let replay_out = temp_out(&format!("record-replay-{}", name.trim_end_matches(".json")));
        let replay_summary = run_replay_x11(&replay_options(&recorded, replay_out.clone()))
            .expect("run replay of recorded trace");
        assert_eq!(replay_summary.exit_code, 0, "the {name} replay must pass");
        let document = load_evidence(&replay_summary.evidence_path);
        assert_all_pass(&document);
        let _ = fs::remove_dir_all(&replay_out);
    }
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn replay_without_a_trace_file_is_rejected_before_any_display_starts() {
    let out = temp_out("missing-trace");
    let options = replay_options(&temp_out("no-such-trace.json"), out.clone());
    let error = match run_replay_x11(&options) {
        Err(message) => message,
        Ok(_) => panic!("a missing trace must be rejected"),
    };
    assert!(error.contains("cannot use the trace"), "{error}");
    let _ = fs::remove_dir_all(&out);
}
