use rustix::process::{Pid, Signal, kill_process};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const FIRST_DISPLAY: u32 = 200;
const LAST_DISPLAY: u32 = 399;
const MAX_ATTEMPTS: usize = 5;
const SOCKET_DIR: &str = "/tmp/.X11-unix";
const LOCK_DIR: &str = "/tmp";
const START_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug)]
pub enum NestedError {
    Io(io::Error),
    NoFreeDisplay,
    ServerExited(String),
    StartTimeout { display: u32, timeout_ms: u64 },
}

impl fmt::Display for NestedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NestedError::Io(error) => write!(formatter, "io error: {error}"),
            NestedError::NoFreeDisplay => write!(
                formatter,
                "no free X display between :{FIRST_DISPLAY} and :{LAST_DISPLAY}"
            ),
            NestedError::ServerExited(detail) => {
                write!(formatter, "Xvfb exited before serving: {detail}")
            }
            NestedError::StartTimeout {
                display,
                timeout_ms,
            } => write!(
                formatter,
                "Xvfb on :{display} did not create its socket within {timeout_ms} ms"
            ),
        }
    }
}

impl std::error::Error for NestedError {}

impl From<io::Error> for NestedError {
    fn from(error: io::Error) -> Self {
        NestedError::Io(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutcome {
    Completed { success: bool },
    TimedOut,
}

impl CommandOutcome {
    pub fn success(self) -> bool {
        matches!(self, CommandOutcome::Completed { success: true })
    }
}

pub struct NestedServer {
    display: u32,
    child: Child,
    socket_created: bool,
    stopped: bool,
}

impl NestedServer {
    pub fn start(width: u32, height: u32) -> Result<NestedServer, NestedError> {
        let candidates: Vec<u32> = (FIRST_DISPLAY..=LAST_DISPLAY)
            .filter(|display| display_is_free(*display))
            .take(MAX_ATTEMPTS)
            .collect();
        if candidates.is_empty() {
            return Err(NestedError::NoFreeDisplay);
        }
        let mut last_error = NestedError::NoFreeDisplay;
        for display in candidates {
            let child = Command::new("Xvfb")
                .arg(format!(":{display}"))
                .arg("-screen")
                .arg("0")
                .arg(format!("{width}x{height}x24"))
                .arg("-nolisten")
                .arg("tcp")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(NestedError::Io)?;
            let mut server = NestedServer {
                display,
                child,
                socket_created: false,
                stopped: false,
            };
            match server.wait_for_socket() {
                Ok(()) => return Ok(server),
                Err(NestedError::ServerExited(_)) => {
                    last_error = server.wait_for_socket_err();
                }
                Err(error) => {
                    server.abort();
                    return Err(error);
                }
            }
        }
        Err(last_error)
    }

    fn wait_for_socket_err(&mut self) -> NestedError {
        let status = self.child.try_wait();
        match status {
            Ok(Some(status)) => {
                NestedError::ServerExited(format!("Xvfb on :{} exited with {status}", self.display))
            }
            Ok(None) => NestedError::ServerExited(format!(
                "Xvfb on :{} stalled without a socket",
                self.display
            )),
            Err(error) => NestedError::Io(error),
        }
    }

    fn wait_for_socket(&mut self) -> Result<(), NestedError> {
        let started = Instant::now();
        let socket = self.socket_path();
        loop {
            if socket.exists() && accepts_connections(&socket) {
                self.socket_created = true;
                return Ok(());
            }
            if let Some(status) = self.child.try_wait()? {
                return Err(NestedError::ServerExited(format!(
                    "Xvfb on :{} exited with {status} before the socket appeared",
                    self.display
                )));
            }
            if started.elapsed() >= START_TIMEOUT {
                return Err(NestedError::StartTimeout {
                    display: self.display,
                    timeout_ms: START_TIMEOUT.as_millis() as u64,
                });
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    pub fn display_number(&self) -> u32 {
        self.display
    }

    pub fn display_string(&self) -> String {
        format!(":{}", self.display)
    }

    pub fn socket_path(&self) -> PathBuf {
        Path::new(SOCKET_DIR).join(format!("X{}", self.display))
    }

    fn lock_path(&self) -> PathBuf {
        Path::new(LOCK_DIR).join(format!(".X{}-lock", self.display))
    }

    pub fn run_command(
        &mut self,
        program: &OsStr,
        arguments: &[OsString],
        stdout_path: &Path,
        stderr_path: &Path,
        timeout: Duration,
    ) -> Result<CommandOutcome, NestedError> {
        let stdout_file = fs::File::create(stdout_path)?;
        let stderr_file = fs::File::create(stderr_path)?;
        let mut child = Command::new(program)
            .args(arguments)
            .env("DISPLAY", self.display_string())
            .stdout(stdout_file)
            .stderr(stderr_file)
            .spawn()?;
        let started = Instant::now();
        loop {
            match child.try_wait()? {
                Some(status) => {
                    return Ok(CommandOutcome::Completed {
                        success: status.success(),
                    });
                }
                None => {
                    if started.elapsed() >= timeout {
                        send_signal(child.id(), Signal::KILL);
                        let _ = child.wait();
                        return Ok(CommandOutcome::TimedOut);
                    }
                    thread::sleep(POLL_INTERVAL);
                }
            }
        }
    }

    pub fn stop(mut self) -> Result<(), NestedError> {
        self.terminate()
    }

    fn abort(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        send_signal(self.child.id(), Signal::KILL);
        let _ = self.child.wait();
    }

    fn terminate(&mut self) -> Result<(), NestedError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        if let Some(status) = self.child.try_wait()? {
            self.cleanup_after_unclean_exit(status.success());
            return Ok(());
        }
        send_signal(self.child.id(), Signal::TERM);
        let started = Instant::now();
        let mut final_status = None;
        while started.elapsed() < STOP_TIMEOUT {
            if let Some(status) = self.child.try_wait()? {
                final_status = Some(status);
                break;
            }
            thread::sleep(POLL_INTERVAL);
        }
        let clean = match final_status {
            Some(status) => status.success(),
            None => {
                send_signal(self.child.id(), Signal::KILL);
                let status = self.child.wait()?;
                status.success()
            }
        };
        self.cleanup_after_unclean_exit(clean);
        Ok(())
    }

    fn cleanup_after_unclean_exit(&self, clean_exit: bool) {
        if clean_exit || !self.socket_created {
            return;
        }
        let socket = self.socket_path();
        let lock = self.lock_path();
        if !socket.exists() && !lock.exists() {
            return;
        }
        let owns_lock = match fs::read_to_string(&lock) {
            Ok(content) => content.trim().parse::<i32>().ok() == Some(self.child.id() as i32),
            Err(_) => false,
        };
        if owns_lock {
            let _ = fs::remove_file(&socket);
            let _ = fs::remove_file(&lock);
        }
    }
}

impl Drop for NestedServer {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.terminate();
        }
    }
}

pub fn find_free_display() -> Option<u32> {
    (FIRST_DISPLAY..=LAST_DISPLAY).find(|display| display_is_free(*display))
}

fn accepts_connections(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}

fn display_is_free(display: u32) -> bool {
    let socket = Path::new(SOCKET_DIR).join(format!("X{display}"));
    let lock = Path::new(LOCK_DIR).join(format!(".X{display}-lock"));
    !socket.exists() && !lock.exists()
}

pub struct HarnessLock {
    file: fs::File,
}

impl HarnessLock {
    pub fn acquire(path: &Path, timeout: Duration) -> Option<HarnessLock> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(path)
            .ok()?;
        let deadline = Instant::now() + timeout;
        loop {
            match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Some(HarnessLock { file }),
                Err(_) => {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
            }
        }
    }
}

impl Drop for HarnessLock {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self.file, rustix::fs::FlockOperation::Unlock);
    }
}

pub fn xvfb_available() -> bool {
    Command::new("Xvfb")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

fn send_signal(pid: u32, signal: Signal) {
    if let Some(parsed) = Pid::from_raw(pid as i32) {
        let _ = kill_process(parsed, signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_display_search_stays_above_two_hundred() {
        if !xvfb_available() {
            return;
        }
        let display = find_free_display().expect("a free display exists");
        assert!(display >= 200);
        assert!(display_is_free(display));
        let socket = Path::new(SOCKET_DIR).join(format!("X{display}"));
        assert!(!socket.exists());
    }

    #[test]
    fn known_occupied_displays_are_not_free() {
        if !xvfb_available() {
            return;
        }
        let lock = HarnessLock::acquire(
            &std::env::temp_dir().join("satuk-qa-nested-tests.lock"),
            Duration::from_secs(120),
        );
        let Some(lock) = lock else {
            return;
        };
        let server = NestedServer::start(640, 480).expect("start Xvfb");
        let occupied = server.display_number();
        assert!(!display_is_free(occupied));
        if let Some(free) = find_free_display() {
            assert_ne!(free, occupied);
        }
        server.stop().expect("stop Xvfb");
        drop(lock);
        assert!(display_is_free(occupied));
    }

    #[test]
    fn outcome_success_reflects_completion() {
        assert!(CommandOutcome::Completed { success: true }.success());
        assert!(!CommandOutcome::Completed { success: false }.success());
        assert!(!CommandOutcome::TimedOut.success());
    }

    #[test]
    fn errors_render_without_private_details() {
        let text = NestedError::NoFreeDisplay.to_string();
        assert!(text.contains("200"));
        assert!(text.contains("399"));
    }
}
