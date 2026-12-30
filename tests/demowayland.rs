use satukqa::demo::scenario::{self, ScenarioOptions};
use satukqa::evidence::{Evidence, Status, verify_document};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn temp_out() -> PathBuf {
    std::env::temp_dir().join(format!("satuk-qa-demo-wayland-{}", std::process::id()))
}

#[test]
fn demo_wayland_scenario_reports_blocked_without_a_compositor() {
    let out = temp_out();
    let options = ScenarioOptions {
        out: out.clone(),
        resolution: (1366, 768),
        timeout: Duration::from_secs(30),
        client_seconds: 6,
    };
    let summary = scenario::run_demo_wayland(&options).expect("run demo-wayland scenario");
    let text = fs::read_to_string(&summary.evidence_path).expect("read evidence");
    let document: Evidence = serde_json::from_str(&text).expect("parse evidence");
    assert!(summary.exit_code != 0, "a blocked scenario must not exit 0");
    assert!(summary.passed < summary.total);
    let scenario_entry = document
        .results
        .iter()
        .find(|entry| entry.id == "demo-wayland")
        .expect("scenario result");
    assert_eq!(scenario_entry.status, Status::Blocked);
    assert!(
        scenario_entry
            .detail
            .contains("no Wayland compositor socket"),
        "{}",
        scenario_entry.detail
    );
    let passing = document
        .results
        .iter()
        .any(|entry| entry.id == "demo-wayland" && entry.status == Status::Pass);
    assert!(!passing, "the blocked scenario must never pass");
    verify_document(&summary.evidence_path).expect("verify clean evidence");
    let _ = fs::remove_dir_all(&out);
}
