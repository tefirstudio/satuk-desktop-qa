use satukqa::demo::compositor::CompositorSpec;
use satukqa::demo::scenario::{self, ScenarioOptions};
use satukqa::evidence::{Evidence, Status, verify_document};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

fn stub_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/stubcompositor.sh")
}

#[test]
fn a_stub_compositor_proves_spawn_wait_classification_and_stop() {
    let script = stub_script();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("make stub executable");
    let spec = CompositorSpec::from_arguments(&[OsString::from(script.clone())]).expect("spec");
    let out = std::env::temp_dir().join(format!("satuk-qa-compositor-{}", std::process::id()));
    let options = ScenarioOptions {
        out: out.clone(),
        resolution: (320, 240),
        timeout: Duration::from_secs(30),
        client_seconds: 2,
    };
    let summary = scenario::run_demo_wayland_with_compositor(&options, &spec).expect("run");
    let text = fs::read_to_string(&summary.evidence_path).expect("read evidence");
    let document: Evidence = serde_json::from_str(&text).expect("parse evidence");
    let entry = |id: &str| {
        document
            .results
            .iter()
            .find(|result| result.id == id)
            .unwrap_or_else(|| panic!("missing result {id}"))
    };
    assert_eq!(entry("demo-wayland-compositor").status, Status::Pass);
    assert_eq!(entry("demo-wayland-compositor-stop").status, Status::Pass);
    let scenario_entry = entry("demo-wayland");
    assert_ne!(
        scenario_entry.status,
        Status::Pass,
        "a stub must never produce a passing wayland scenario"
    );
    assert!(summary.exit_code != 0, "a failing scenario must not exit 0");
    let note = document
        .notes
        .iter()
        .find(|note| note.contains("evidence runs, not CI"))
        .expect("evidence runs note");
    assert!(note.contains("real compositor runs happen in evidence runs"));
    let started_note = document
        .notes
        .iter()
        .find(|note| note.contains("temporary XDG_RUNTIME_DIR"))
        .expect("compositor note");
    assert!(started_note.contains("WAYLAND_DISPLAY"));
    verify_document(&summary.evidence_path).expect("verify clean evidence");
    let leftovers: Vec<PathBuf> = fs::read_dir(std::env::temp_dir())
        .expect("list temp dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| {
                    name.to_string_lossy().starts_with(&format!(
                        "satuk-qa-compositor-runtime-{}",
                        std::process::id()
                    ))
                })
                .unwrap_or(false)
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "the compositor runtime directories must be removed: {leftovers:?}"
    );
    let _ = fs::remove_dir_all(&out);
}
