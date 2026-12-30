use satukqa::nested::{self, CommandOutcome, NestedServer};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn unique_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "satuk-qa-nested-{}-{}.log",
        std::process::id(),
        name
    ))
}

fn hold_harness_lock() -> satukqa::nested::HarnessLock {
    satukqa::nested::HarnessLock::acquire(
        &std::env::temp_dir().join("satuk-qa-nested-tests.lock"),
        Duration::from_secs(120),
    )
    .expect("the harness lock must be free within the timeout")
}

#[test]
fn nested_server_round_trip_captures_output() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let mut server = NestedServer::start(640, 480).expect("start Xvfb");
    let socket = server.socket_path();
    assert!(server.display_number() >= 200);
    assert!(socket.exists());
    let stdout_path = unique_path("stdout");
    let stderr_path = unique_path("stderr");
    let outcome = server
        .run_command(
            OsStr::new("sh"),
            &[
                OsString::from("-c"),
                OsString::from("printf 'nested-captured\n'"),
            ],
            &stdout_path,
            &stderr_path,
            Duration::from_secs(10),
        )
        .expect("run command");
    assert!(
        matches!(outcome, CommandOutcome::Completed { success: true }),
        "{outcome:?}"
    );
    let text = fs::read_to_string(&stdout_path).expect("read stdout capture");
    assert!(text.contains("nested-captured"), "{text}");
    server.stop().expect("stop server");
    assert!(!socket.exists(), "socket should be removed on clean stop");
    let _ = fs::remove_file(&stdout_path);
    let _ = fs::remove_file(&stderr_path);
}

#[test]
fn failing_command_reports_completion_without_success() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let mut server = NestedServer::start(640, 480).expect("start Xvfb");
    let stdout_path = unique_path("failing-out");
    let stderr_path = unique_path("failing-err");
    let outcome = server
        .run_command(
            OsStr::new("sh"),
            &[OsString::from("-c"), OsString::from("exit 7")],
            &stdout_path,
            &stderr_path,
            Duration::from_secs(10),
        )
        .expect("run command");
    assert!(
        matches!(outcome, CommandOutcome::Completed { success: false }),
        "{outcome:?}"
    );
    server.stop().expect("stop server");
    let _ = fs::remove_file(&stdout_path);
    let _ = fs::remove_file(&stderr_path);
}

#[test]
fn command_timeout_is_reported_and_child_killed() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let mut server = NestedServer::start(640, 480).expect("start Xvfb");
    let stdout_path = unique_path("timeout-out");
    let stderr_path = unique_path("timeout-err");
    let outcome = server
        .run_command(
            OsStr::new("sleep"),
            &[OsString::from("30")],
            &stdout_path,
            &stderr_path,
            Duration::from_millis(1500),
        )
        .expect("run command");
    assert_eq!(outcome, CommandOutcome::TimedOut);
    server.stop().expect("stop server");
    let _ = fs::remove_file(&stdout_path);
    let _ = fs::remove_file(&stderr_path);
}

fn tool_available(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

#[test]
fn started_server_answers_xdpyinfo_queries() {
    if !nested::xvfb_available() || !tool_available("xdpyinfo") {
        return;
    }
    let _lock = hold_harness_lock();
    let mut server = NestedServer::start(800, 600).expect("start Xvfb");
    let stdout_path = unique_path("xdpyinfo-out");
    let stderr_path = unique_path("xdpyinfo-err");
    let outcome = server
        .run_command(
            OsStr::new("xdpyinfo"),
            &[],
            &stdout_path,
            &stderr_path,
            Duration::from_secs(10),
        )
        .expect("run xdpyinfo");
    assert!(outcome.success(), "xdpyinfo failed");
    let text = fs::read_to_string(&stdout_path).expect("read xdpyinfo output");
    assert!(text.contains("dimensions:"), "missing dimensions line");
    assert!(text.contains("800x600"), "resolution mismatch in {text}");
    server.stop().expect("stop server");
    let _ = fs::remove_file(&stdout_path);
    let _ = fs::remove_file(&stderr_path);
}

#[test]
fn stopped_socket_directory_is_untouched_for_foreign_sockets() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let socket_dir = Path::new("/tmp/.X11-unix");
    let before: Vec<PathBuf> = fs::read_dir(socket_dir)
        .expect("list socket dir")
        .flatten()
        .map(|entry| entry.path())
        .collect();
    let server = NestedServer::start(640, 480).expect("start Xvfb");
    let socket = server.socket_path();
    server.stop().expect("stop server");
    let after: Vec<PathBuf> = fs::read_dir(socket_dir)
        .expect("list socket dir")
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert!(!after.contains(&socket));
    for path in &before {
        assert!(after.contains(path), "foreign socket {path:?} was touched");
    }
}
