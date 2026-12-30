use satukqa::evidence::{Evidence, Status, verify_document};
use satukqa::frames::{self, FrameOptions};
use satukqa::nested;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn temp_out(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("satuk-qa-frames-{}-{}", std::process::id(), name))
}

fn options_for(out: PathBuf, expect_dark: bool) -> FrameOptions {
    FrameOptions {
        out,
        expect_dark,
        ..Default::default()
    }
}

fn passing(document: &Evidence, id: &str) -> bool {
    document
        .results
        .iter()
        .any(|entry| entry.id == id && entry.status == Status::Pass)
}

#[test]
fn frame_x11_reports_exactly_one_dark_run_of_the_commanded_length() {
    if !nested::xvfb_available() {
        return;
    }
    let out = temp_out("dark-run");
    let options = options_for(out.clone(), false);
    let summary = frames::run_frame_x11(&options).expect("run frame-x11 scenario");
    assert_eq!(summary.exit_code, 0, "every check must pass");
    assert_eq!(summary.passed, summary.total);
    let text = fs::read_to_string(&summary.evidence_path).expect("read evidence");
    let document: Evidence = serde_json::from_str(&text).expect("parse evidence");
    for entry in &document.results {
        assert!(
            entry.status == Status::Pass,
            "check {} failed: {}",
            entry.id,
            entry.detail
        );
    }
    assert!(passing(&document, "frame-dark-run"));
    assert!(passing(&document, "frame-sampler"));
    assert!(passing(&document, "frame-bright-reference"));
    assert!(passing(&document, "frame-recovery"));
    assert!(passing(&document, "evidence-redaction"));
    let runs = document
        .metrics
        .iter()
        .find(|metric| metric.name == "frame-dark-runs")
        .expect("dark runs metric");
    assert_eq!(runs.value, 1.0);
    let gap = document
        .metrics
        .iter()
        .find(|metric| metric.name == "frame-longest-dark-gap")
        .expect("dark gap metric");
    assert!(
        gap.value >= 1000.0 && gap.value <= 4000.0,
        "the resolved dark gap {} ms must match the commanded 2 s interval in order of magnitude",
        gap.value
    );
    assert!(gap.uncertainty.is_some());
    let statement_note = document
        .notes
        .iter()
        .find(|note| note.contains("dark samples in"))
        .expect("statement note");
    assert!(statement_note.contains("one sampling period"));
    let honesty = document
        .notes
        .iter()
        .any(|note| note.contains("no dark samples observed and never as zero dark time"));
    assert!(honesty, "the honest sampler note must be recorded");
    verify_document(&summary.evidence_path).expect("verify clean evidence");
    let sums = fs::read_to_string(out.join("SHA256SUMS")).expect("read SHA256SUMS");
    assert!(sums.contains("bright-events.jsonl"));
    assert!(sums.contains("dark-events.jsonl"));
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn frame_x11_expect_dark_only_needs_dark_samples_to_appear() {
    if !nested::xvfb_available() {
        return;
    }
    let out = temp_out("expect-dark");
    let options = FrameOptions {
        out,
        expect_dark: true,
        interval: Duration::from_millis(120),
        ..Default::default()
    };
    let summary = frames::run_frame_x11(&options).expect("run frame-x11 scenario");
    let text = fs::read_to_string(&summary.evidence_path).expect("read evidence");
    let document: Evidence = serde_json::from_str(&text).expect("parse evidence");
    assert_eq!(summary.passed, summary.total, "{document:?}");
    let dark_run = document
        .results
        .iter()
        .find(|entry| entry.id == "frame-dark-run")
        .expect("dark run result");
    assert_eq!(dark_run.status, Status::Pass);
    assert!(dark_run.detail.contains("expect-dark mode"));
    assert!(dark_run.detail.contains("dark samples appeared"));
    verify_document(&summary.evidence_path).expect("verify clean evidence");
    let _ = fs::remove_dir_all(&options.out);
}
