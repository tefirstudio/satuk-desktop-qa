use satukqa::catalog::Catalog;
use satukqa::cli::{self, RunOptions, execute_run};
use satukqa::evidence::Tier;
use satukqa::evidence::{Evidence, VerifyError, verify_document};
use satukqa::nested;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn temp_out(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("satuk-qa-selftest-{}-{}", std::process::id(), name))
}

fn hold_harness_lock() -> satukqa::nested::HarnessLock {
    satukqa::nested::HarnessLock::acquire(
        &std::env::temp_dir().join("satuk-qa-nested-tests.lock"),
        Duration::from_secs(120),
    )
    .expect("the harness lock must be free within the timeout")
}

fn options_for(scenario: &str, out: &Path, command: &[&str], timeout_s: u64) -> RunOptions {
    RunOptions {
        scenario: scenario.to_string(),
        resolution: (640, 480),
        out: out.to_path_buf(),
        tier: Tier::Nested,
        interval: Duration::from_millis(200),
        timeout: Duration::from_secs(timeout_s),
        refresh_rate_hz: None,
        scale: None,
        profile: None,
        lockfile: PathBuf::from("Cargo.lock"),
        command: command.iter().map(OsString::from).collect(),
    }
}

#[test]
fn failing_scenario_yields_an_individual_fail_result() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let out = temp_out("fail");
    let options = options_for("injected-failure", &out, &["sh", "-c", "exit 3"], 15);
    let summary = execute_run(&options).expect("execute run");
    let text = fs::read_to_string(&summary.evidence_path).expect("read evidence");
    let document: Evidence = serde_json::from_str(&text).expect("parse evidence");
    let failures: Vec<_> = document
        .results
        .iter()
        .filter(|result| {
            result.id == "injected-failure" && result.status == satukqa::evidence::Status::Fail
        })
        .collect();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].detail.contains("3"), "{}", failures[0].detail);
    assert!(summary.exit_code != 0);
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn passing_scenario_yields_pass_result_and_verifiable_evidence() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let out = temp_out("pass");
    let options = options_for("smoke-ok", &out, &["sh", "-c", "echo scenario-ok"], 15);
    let summary = execute_run(&options).expect("execute run");
    assert_eq!(summary.passed, summary.total);
    assert_eq!(summary.exit_code, 0);
    let text = fs::read_to_string(&summary.evidence_path).expect("read evidence");
    let document: Evidence = serde_json::from_str(&text).expect("parse evidence");
    assert!(
        document
            .results
            .iter()
            .any(|result| result.id == "smoke-ok"
                && result.status == satukqa::evidence::Status::Pass)
    );
    assert!(
        document
            .results
            .iter()
            .any(|result| result.id == "evidence-redaction"
                && result.status == satukqa::evidence::Status::Pass)
    );
    verify_document(&summary.evidence_path).expect("verify clean evidence");
    let sums = fs::read_to_string(out.join("SHA256SUMS")).expect("read SHA256SUMS");
    assert!(sums.contains("evidence.json"));
    assert!(sums.contains("stdout.log"));
    assert!(
        document.run.revision != "unavailable",
        "git revision missing"
    );
    assert!(
        document.run.lockfile_sha256 != "unavailable",
        "lockfile hash missing"
    );
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn timeout_scenario_reports_a_fail_result() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let out = temp_out("timeout");
    let options = options_for("injected-timeout", &out, &["sleep", "30"], 1);
    let summary = execute_run(&options).expect("execute run");
    let text = fs::read_to_string(&summary.evidence_path).expect("read evidence");
    let document: Evidence = serde_json::from_str(&text).expect("parse evidence");
    assert!(
        document
            .results
            .iter()
            .any(|result| result.id == "injected-timeout"
                && result.status == satukqa::evidence::Status::Fail
                && result.detail.contains("timeout"))
    );
    assert!(summary.exit_code != 0);
    let _ = fs::remove_dir_all(&out);
}

fn write_evidence_with_note(name: &str, note: &str) -> PathBuf {
    let evidence = Evidence {
        version: satukqa::evidence::SCHEMA_VERSION,
        run: satukqa::evidence::Run {
            run_id: format!("selftest-{name}"),
            utc: "1970-01-01T00:00:00Z".to_string(),
            scenario: name.to_string(),
            tier: Tier::Fast,
            revision: "unavailable".to_string(),
            lockfile_sha256: "unavailable".to_string(),
            profile: "debug".to_string(),
            locale: "unspecified".to_string(),
        },
        environment: satukqa::evidence::Environment {
            kernel: "6.8.0".to_string(),
            distribution: "Test Distribution".to_string(),
            cpu_model: "Test CPU".to_string(),
            logical_cpus: 8,
            total_memory_kib: 16_000_000,
            virtualization: satukqa::evidence::Virtualization::None,
            session: satukqa::evidence::SessionType::None,
            graphics: satukqa::evidence::GraphicsMode::Unknown,
            resolution: "640x480".to_string(),
            refresh_rate_hz: None,
            scale: None,
            renderer: None,
            driver: None,
        },
        results: Vec::new(),
        metrics: Vec::new(),
        artifacts: Vec::new(),
        reproduction: "satuk-qa run --scenario selftest -- true".to_string(),
        notes: vec![note.to_string()],
    };
    let path = std::env::temp_dir().join(format!("satuk-qa-selftest-doc-{}.json", name));
    fs::write(
        &path,
        serde_json::to_string_pretty(&evidence).expect("serialize"),
    )
    .expect("write evidence");
    path
}

#[test]
fn verify_cli_accepts_clean_document() {
    let path = write_evidence_with_note("clean", "nothing suspicious here");
    let code = cli::run(["verify".to_string(), path.to_string_lossy().to_string()]);
    let _ = fs::remove_file(&path);
    assert_eq!(code, 0);
}

#[test]
fn verify_cli_rejects_injected_redaction_finding() {
    let path = write_evidence_with_note(
        "leaky",
        "token ghp_0123456789abcdef0123456789abcdef1234 leaked",
    );
    let findings = verify_document(&path);
    assert!(matches!(findings, Err(VerifyError::Redaction(_))));
    let code = cli::run(["verify".to_string(), path.to_string_lossy().to_string()]);
    let _ = fs::remove_file(&path);
    assert_eq!(code, 1);
}

#[test]
fn verify_cli_rejects_schema_violations() {
    let path = std::env::temp_dir().join("satuk-qa-selftest-schema-bad.json");
    fs::write(&path, "definitely not json").expect("write");
    let code = cli::run(["verify".to_string(), path.to_string_lossy().to_string()]);
    let _ = fs::remove_file(&path);
    assert_eq!(code, 2);
}

#[test]
fn catalog_defaults_to_english_without_locale() {
    let catalog = Catalog::from_lookup(|_| None);
    assert_eq!(catalog.verify_ok(), "Verification passed");
}
