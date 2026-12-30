use satukqa::demo::scenario::{self, ScenarioOptions};
use satukqa::evidence::{Evidence, Status, verify_document};
use satukqa::nested;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn temp_out() -> PathBuf {
    std::env::temp_dir().join(format!("satuk-qa-demo-x11-{}", std::process::id()))
}

fn hold_harness_lock() -> satukqa::nested::HarnessLock {
    satukqa::nested::HarnessLock::acquire(
        &std::env::temp_dir().join("satuk-qa-nested-tests.lock"),
        Duration::from_secs(120),
    )
    .expect("the harness lock must be free within the timeout")
}

#[test]
fn demo_x11_scenario_passes_on_a_nested_xvfb() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let out = temp_out();
    let options = ScenarioOptions {
        out: out.clone(),
        resolution: (1366, 768),
        timeout: Duration::from_secs(60),
        client_seconds: 20,
    };
    let summary = scenario::run_demo_x11(&options).expect("run demo-x11 scenario");
    let text = fs::read_to_string(&summary.evidence_path).expect("read evidence");
    let document: Evidence = serde_json::from_str(&text).expect("parse evidence");
    for entry in &document.results {
        assert!(
            entry.status != Status::Fail,
            "check {} failed: {}",
            entry.id,
            entry.detail
        );
    }
    let passing = |id: &str| {
        document
            .results
            .iter()
            .any(|entry| entry.id == id && entry.status == Status::Pass)
    };
    assert!(passing("demo-map"));
    assert!(passing("demo-key-events"));
    assert!(passing("demo-resize"));
    assert!(passing("demo-close"));
    assert!(passing("demo-exit"));
    assert!(passing("demo-holds"));
    assert!(passing("demo-rapid-releases"));
    assert!(passing("evidence-redaction"));
    let layout = document
        .results
        .iter()
        .find(|entry| entry.id == "demo-keyboard-layout")
        .expect("layout result");
    assert!(
        layout.status == Status::Pass || layout.status == Status::Blocked,
        "the layout check must pass or be explicitly blocked"
    );
    let turkish = document
        .results
        .iter()
        .find(|entry| entry.id == "demo-turkish-text")
        .expect("turkish result");
    assert!(
        turkish.status == Status::Pass || turkish.status == Status::Blocked,
        "the Turkish check must pass or be explicitly blocked"
    );
    assert_eq!(
        summary.passed + blocked(&document),
        summary.total,
        "every result must pass or be blocked"
    );
    verify_document(&summary.evidence_path).expect("verify clean evidence");
    let sums = fs::read_to_string(out.join("SHA256SUMS")).expect("read SHA256SUMS");
    assert!(sums.contains("demo-events.jsonl"));
    assert!(sums.contains("injection-plan.json"));
    let _ = fs::remove_dir_all(&out);
}

fn blocked(document: &Evidence) -> usize {
    document
        .results
        .iter()
        .filter(|entry| entry.status == Status::Blocked)
        .count()
}
