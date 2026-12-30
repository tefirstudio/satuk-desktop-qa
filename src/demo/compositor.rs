use rustix::process::{Pid, Signal, kill_process};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub const SOCKET_WAIT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const RUNTIME_PREFIX: &str = "satuk-qa-compositor-runtime-";
const DISPLAY_PREFIX: &str = "satuk-qa-compositor-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositorSpec {
    pub program: OsString,
    pub arguments: Vec<OsString>,
}

impl CompositorSpec {
    pub fn from_arguments(arguments: &[OsString]) -> Option<CompositorSpec> {
        let (program, rest) = arguments.split_first()?;
        Some(CompositorSpec {
            program: program.clone(),
            arguments: rest.to_vec(),
        })
    }

    pub fn argv(&self) -> Vec<OsString> {
        let mut vector = Vec::with_capacity(self.arguments.len() + 1);
        vector.push(self.program.clone());
        vector.extend(self.arguments.iter().cloned());
        vector
    }
}

pub fn unique_display_name(process_id: u32, counter: usize) -> String {
    format!("{DISPLAY_PREFIX}{process_id}-{counter}")
}

pub fn create_runtime_dir() -> io::Result<PathBuf> {
    let base = std::env::temp_dir();
    let process_id = std::process::id();
    for counter in 0..1000 {
        let candidate = base.join(format!("{RUNTIME_PREFIX}{process_id}-{counter}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other(
        "no free compositor runtime directory name",
    ))
}

pub fn wait_for_socket(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if path.exists() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopOutcome {
    pub reaped: bool,
    pub clean: bool,
    pub forced: bool,
}

pub struct CompositorRun {
    child: Child,
    pub runtime_dir: PathBuf,
    pub display_name: String,
    pub socket_path: PathBuf,
}

impl CompositorRun {
    pub fn spawn(
        spec: &CompositorSpec,
        runtime_dir: &Path,
        display_name: &str,
        stdout_path: &Path,
        stderr_path: &Path,
    ) -> io::Result<CompositorRun> {
        let stdout_file = fs::File::create(stdout_path)?;
        let stderr_file = fs::File::create(stderr_path)?;
        let child = Command::new(&spec.program)
            .args(&spec.arguments)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("WAYLAND_DISPLAY", display_name)
            .stdout(stdout_file)
            .stderr(stderr_file)
            .spawn()?;
        Ok(CompositorRun {
            child,
            runtime_dir: runtime_dir.to_path_buf(),
            display_name: display_name.to_string(),
            socket_path: runtime_dir.join(display_name),
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn wait_for_socket(&self, timeout: Duration) -> bool {
        wait_for_socket(&self.socket_path, timeout)
    }

    pub fn stop(&mut self) -> StopOutcome {
        let mut outcome = StopOutcome {
            reaped: false,
            clean: false,
            forced: false,
        };
        match self.child.try_wait() {
            Ok(Some(status)) => {
                outcome.reaped = true;
                outcome.clean = status.success();
            }
            Ok(None) => {
                send(self.child.id(), Signal::TERM);
                let deadline = Instant::now() + STOP_TIMEOUT;
                loop {
                    match self.child.try_wait() {
                        Ok(Some(status)) => {
                            outcome.reaped = true;
                            outcome.clean = status.success();
                            break;
                        }
                        Ok(None) => {
                            if Instant::now() >= deadline {
                                send(self.child.id(), Signal::KILL);
                                outcome.forced = true;
                                break;
                            }
                            thread::sleep(POLL_INTERVAL);
                        }
                        Err(_) => break,
                    }
                }
                if !outcome.reaped
                    && let Ok(status) = self.child.wait()
                {
                    outcome.reaped = true;
                    outcome.clean = status.success();
                }
            }
            Err(_) => {}
        }
        outcome
    }
}

fn send(pid: u32, signal: Signal) {
    if let Some(parsed) = Pid::from_raw(pid as i32) {
        let _ = kill_process(parsed, signal);
    }
}

impl Drop for CompositorRun {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            send(self.child.id(), Signal::TERM);
            let deadline = Instant::now() + STOP_TIMEOUT;
            while matches!(self.child.try_wait(), Ok(None)) {
                if Instant::now() >= deadline {
                    send(self.child.id(), Signal::KILL);
                    break;
                }
                thread::sleep(POLL_INTERVAL);
            }
            if matches!(self.child.try_wait(), Ok(None)) {
                send(self.child.id(), Signal::KILL);
                let _ = self.child.wait();
            } else {
                let _ = self.child.wait();
            }
        }
        let _ = fs::remove_dir_all(&self.runtime_dir);
    }
}

pub fn next_display_name() -> String {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    unique_display_name(std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_of(arguments: &[&str]) -> Option<CompositorSpec> {
        CompositorSpec::from_arguments(
            &arguments
                .iter()
                .map(|value| OsString::from(*value))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn argv_keeps_the_exact_vector_without_a_shell() {
        let spec = spec_of(&["weston", "--backend=headless", "--socket=x"]).expect("spec");
        assert_eq!(spec.program, OsString::from("weston"));
        assert_eq!(
            spec.argv(),
            vec![
                OsString::from("weston"),
                OsString::from("--backend=headless"),
                OsString::from("--socket=x")
            ]
        );
    }

    #[test]
    fn an_empty_vector_has_no_program() {
        assert!(spec_of(&[]).is_none());
    }

    #[test]
    fn display_names_distinguish_runs() {
        let first = unique_display_name(4321, 0);
        let second = unique_display_name(4321, 1);
        assert_ne!(first, second);
        assert!(first.starts_with(DISPLAY_PREFIX));
        assert!(first.contains("4321"));
    }

    #[test]
    fn runtime_dirs_are_created_and_unique() {
        let first = create_runtime_dir().expect("first runtime dir");
        let second = create_runtime_dir().expect("second runtime dir");
        assert_ne!(first, second);
        assert!(first.is_dir());
        assert!(second.is_dir());
        let _ = fs::remove_dir_all(&first);
        let _ = fs::remove_dir_all(&second);
    }

    #[test]
    fn socket_wait_finds_an_existing_socket_immediately() {
        let path = std::env::temp_dir().join(format!(
            "satuk-qa-compositor-test-{}-existing",
            std::process::id()
        ));
        fs::write(&path, b"socket").expect("write socket file");
        let found = wait_for_socket(&path, Duration::from_secs(5));
        let _ = fs::remove_file(&path);
        assert!(found);
    }

    #[test]
    fn socket_wait_times_out_boundedly() {
        let path = std::env::temp_dir().join(format!(
            "satuk-qa-compositor-test-{}-missing",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let started = Instant::now();
        assert!(!wait_for_socket(&path, Duration::from_millis(60)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
