use satukqa::classify::{SessionKind, classify_pid};
use satukqa::nested::{self, NestedServer};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

fn kill_and_reap(child: &mut std::process::Child) {
    if let Some(parsed) = rustix_process_id(child.id()) {
        let _ = rustix::process::kill_process(parsed, rustix::process::Signal::KILL);
    }
    let _ = child.wait();
}

fn terminate_and_reap(child: &mut std::process::Child) {
    if let Some(parsed) = rustix_process_id(child.id()) {
        let _ = rustix::process::kill_process(parsed, rustix::process::Signal::TERM);
    }
    let _ = child.wait();
}

fn rustix_process_id(pid: u32) -> Option<rustix::process::Pid> {
    rustix::process::Pid::from_raw(pid as i32)
}

fn hold_harness_lock() -> satukqa::nested::HarnessLock {
    satukqa::nested::HarnessLock::acquire(
        &std::env::temp_dir().join("satuk-qa-nested-tests.lock"),
        Duration::from_secs(120),
    )
    .expect("the harness lock must be free within the timeout")
}

#[test]
fn wayland_environment_classifies_as_wayland() {
    let mut child = Command::new("sleep")
        .arg("10")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .spawn()
        .expect("spawn sleep");
    let result = classify_pid(child.id() as i32);
    kill_and_reap(&mut child);
    assert_eq!(result.kind, SessionKind::Wayland, "{:?}", result.reasons);
}

#[test]
fn absent_display_variables_classify_as_unknown() {
    let mut child = Command::new("sleep")
        .arg("10")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .spawn()
        .expect("spawn sleep");
    let result = classify_pid(child.id() as i32);
    kill_and_reap(&mut child);
    assert_eq!(result.kind, SessionKind::Unknown, "{:?}", result.reasons);
}

#[test]
fn x11_client_on_nested_xvfb_classifies_as_x11() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let server = NestedServer::start(640, 480).expect("start Xvfb");
    let mut child = Command::new("sleep")
        .arg("10")
        .env("DISPLAY", server.display_string())
        .spawn()
        .expect("spawn client");
    let result = classify_pid(child.id() as i32);
    kill_and_reap(&mut child);
    server.stop().expect("stop server");
    assert_eq!(result.kind, SessionKind::X11, "{:?}", result.reasons);
}

#[test]
fn xwayland_client_is_rejected_as_native_x11() {
    if !nested::xvfb_available() {
        return;
    }
    let _lock = hold_harness_lock();
    let source = ["/usr/bin/timeout", "/bin/timeout"]
        .iter()
        .map(PathBuf::from)
        .find(|path| path.exists())
        .expect("timeout binary exists");
    let dir = std::env::temp_dir().join(format!("satuk-qa-fakewayland-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    let fake = dir.join("Xwayland");
    fs::copy(&source, &fake).expect("copy timeout as Xwayland");
    let errfile = dir.join("stderr.log");
    let stderr = fs::File::create(&errfile).expect("create stderr log");
    let mut fake_server = Command::new(&fake)
        .args(["60", "sh", "-c", "sleep 60", ":380"])
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr))
        .spawn()
        .expect("spawn fake Xwayland");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if satukqa::classify::find_x_server(380).is_some() {
            break;
        }
        if fake_server.try_wait().expect("poll fake server").is_some() {
            panic!("fake Xwayland server exited early");
        }
        if std::time::Instant::now() > deadline {
            let comm =
                fs::read_to_string(format!("/proc/{}/comm", fake_server.id())).unwrap_or_default();
            let cmdline = fs::read_to_string(format!("/proc/{}/cmdline", fake_server.id()))
                .unwrap_or_default()
                .replace('\0', " ");
            panic!(
                "fake Xwayland server {} was never discovered: comm {comm:?} cmdline {cmdline:?} source {:?}",
                fake_server.id(),
                fs::metadata(&source).map(|meta| meta.len())
            );
        }
        thread::sleep(Duration::from_millis(50));
    }
    let mut child = Command::new("sleep")
        .arg("10")
        .env("DISPLAY", ":380")
        .spawn()
        .expect("spawn client");
    let result = classify_pid(child.id() as i32);
    let again = satukqa::classify::find_x_server(380);
    let comm = fs::read_to_string(format!("/proc/{}/comm", fake_server.id())).unwrap_or_default();
    let cmdline = fs::read_to_string(format!("/proc/{}/cmdline", fake_server.id()))
        .unwrap_or_default()
        .replace('\0', " ");
    let alive = fake_server.try_wait().expect("poll fake server");
    let fake_err = fs::read_to_string(&errfile).unwrap_or_default();
    let environ = fs::read_to_string(format!("/proc/{}/environ", child.id()))
        .unwrap_or_default()
        .replace('\0', " ");
    kill_and_reap(&mut child);
    terminate_and_reap(&mut fake_server);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(
        result.kind,
        SessionKind::Xwayland,
        "reasons {:?}; second discovery {:?}; fake server {} status {alive:?} comm {comm:?} cmdline {cmdline:?} stderr {fake_err:?}; client environ {:?}",
        result.reasons,
        again,
        fake_server.id(),
        environ
            .lines()
            .take(1)
            .collect::<String>()
            .chars()
            .take(60)
            .collect::<String>()
    );
    assert!(result.reasons[0].contains("Xwayland"));
}
