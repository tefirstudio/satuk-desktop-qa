use crate::classify::SessionKind;
use crate::hash;
use crate::redact::{self, Finding};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: u32 = 1;
const UNAVAILABLE: &str = "unavailable";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub version: u32,
    pub run: Run,
    pub environment: Environment,
    pub results: Vec<ResultEntry>,
    pub metrics: Vec<Metric>,
    pub artifacts: Vec<Artifact>,
    pub reproduction: String,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub run_id: String,
    pub utc: String,
    pub scenario: String,
    pub tier: Tier,
    pub revision: String,
    pub lockfile_sha256: String,
    pub profile: String,
    pub locale: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Environment {
    pub kernel: String,
    pub distribution: String,
    pub cpu_model: String,
    pub logical_cpus: u32,
    pub total_memory_kib: u64,
    pub virtualization: Virtualization,
    pub session: SessionType,
    pub graphics: GraphicsMode,
    pub resolution: String,
    pub refresh_rate_hz: Option<f64>,
    pub scale: Option<f64>,
    pub renderer: Option<String>,
    pub driver: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Fast,
    Nested,
    Vm,
    Hardware,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Virtualization {
    None,
    Vmware,
    Kvm,
    Qemu,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionType {
    Wayland,
    X11,
    Xwayland,
    None,
}

impl From<SessionKind> for SessionType {
    fn from(kind: SessionKind) -> Self {
        match kind {
            SessionKind::Wayland => SessionType::Wayland,
            SessionKind::X11 => SessionType::X11,
            SessionKind::Xwayland => SessionType::Xwayland,
            SessionKind::Unknown => SessionType::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsMode {
    Software,
    Accelerated,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultEntry {
    pub id: String,
    pub status: Status,
    pub outcome: Outcome,
    pub detail: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Pass,
    Fail,
    Blocked,
    NotRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Measured,
    Untested,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    pub name: String,
    pub value: f64,
    pub unit: String,
    pub method: String,
    pub uncertainty: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub path: String,
    pub sha256: String,
    pub kind: ArtifactKind,
    pub proves: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    Screenshot,
    Log,
    Fixture,
    Other,
}

pub fn utc_now_string() -> String {
    format_utc(now_unix_seconds())
}

pub fn now_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn format_utc(seconds: u64) -> String {
    let days = seconds / 86_400;
    let remainder = seconds % 86_400;
    let hour = remainder / 3_600;
    let minute = (remainder % 3_600) / 60;
    let second = remainder % 60;
    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub fn compact_utc(seconds: u64) -> String {
    let days = seconds / 86_400;
    let remainder = seconds % 86_400;
    let hour = remainder / 3_600;
    let minute = (remainder % 3_600) / 60;
    let second = remainder % 60;
    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

pub fn source_revision() -> String {
    let output = match Command::new("git").args(["rev-parse", "HEAD"]).output() {
        Ok(output) => output,
        Err(_) => return UNAVAILABLE.to_string(),
    };
    if !output.status.success() {
        return UNAVAILABLE.to_string();
    }
    let revision = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if revision.is_empty() {
        UNAVAILABLE.to_string()
    } else {
        revision
    }
}

pub fn lockfile_digest(path: &Path) -> String {
    hash::sha256_file(path).unwrap_or_else(|_| UNAVAILABLE.to_string())
}

pub fn build_profile() -> String {
    if cfg!(debug_assertions) {
        "debug".to_string()
    } else {
        "release".to_string()
    }
}

pub fn local_hostname() -> Option<String> {
    let text = fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    let name = text.trim().to_string();
    if name.is_empty() { None } else { Some(name) }
}

pub fn detect_environment(
    resolution: String,
    refresh_rate_hz: Option<f64>,
    scale: Option<f64>,
    session: SessionType,
    graphics: GraphicsMode,
) -> Environment {
    Environment {
        kernel: read_kernel(),
        distribution: read_pretty_name(),
        cpu_model: read_cpu_model(),
        logical_cpus: read_cpu_count(),
        total_memory_kib: read_mem_total(),
        virtualization: detect_virtualization(),
        session,
        graphics,
        resolution,
        refresh_rate_hz,
        scale,
        renderer: None,
        driver: None,
    }
}

fn read_optional_text(path: &str) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn read_kernel() -> String {
    read_optional_text("/proc/sys/kernel/osrelease")
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| UNAVAILABLE.to_string())
}

fn read_pretty_name() -> String {
    read_optional_text("/etc/os-release")
        .and_then(|text| {
            text.lines().find_map(|line| {
                line.strip_prefix("PRETTY_NAME=")
                    .map(|value| value.trim_matches('"').to_string())
            })
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| UNAVAILABLE.to_string())
}

fn read_cpu_model() -> String {
    read_optional_text("/proc/cpuinfo")
        .and_then(|text| {
            text.lines().find_map(|line| {
                line.strip_prefix("model name")
                    .and_then(|rest| rest.trim_start().strip_prefix(':'))
                    .map(|value| value.trim().to_string())
            })
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| UNAVAILABLE.to_string())
}

fn read_cpu_count() -> u32 {
    read_optional_text("/proc/cpuinfo")
        .map(|text| {
            text.lines()
                .filter(|line| line.starts_with("processor"))
                .count() as u32
        })
        .filter(|count| *count > 0)
        .unwrap_or(1)
}

fn read_mem_total() -> u64 {
    read_optional_text("/proc/meminfo")
        .and_then(|text| {
            text.lines().find_map(|line| {
                line.strip_prefix("MemTotal:").and_then(|rest| {
                    rest.split_whitespace()
                        .next()
                        .and_then(|value| value.parse::<u64>().ok())
                })
            })
        })
        .unwrap_or(0)
}

fn detect_virtualization() -> Virtualization {
    let vendor = read_optional_text("/sys/class/dmi/id/sys_vendor")
        .unwrap_or_default()
        .to_lowercase();
    let product = read_optional_text("/sys/class/dmi/id/product_name")
        .unwrap_or_default()
        .to_lowercase();
    let combined = format!("{vendor} {product}");
    if combined.contains("vmware") {
        return Virtualization::Vmware;
    }
    if combined.contains("qemu") {
        return Virtualization::Qemu;
    }
    if combined.contains("kvm") {
        return Virtualization::Kvm;
    }
    let hypervisor = read_optional_text("/proc/cpuinfo")
        .map(|text| text.lines().any(|line| line.contains("hypervisor")))
        .unwrap_or(false);
    if hypervisor {
        Virtualization::Unknown
    } else {
        Virtualization::None
    }
}

#[derive(Debug)]
pub enum VerifyError {
    Io(std::io::Error),
    Schema(String),
    Redaction(Vec<Finding>),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::Io(error) => write!(formatter, "io error: {error}"),
            VerifyError::Schema(message) => write!(formatter, "schema error: {message}"),
            VerifyError::Redaction(findings) => {
                write!(formatter, "{} redaction finding(s)", findings.len())
            }
        }
    }
}

pub fn verify_document(path: &Path) -> Result<(), VerifyError> {
    let text = fs::read_to_string(path).map_err(VerifyError::Io)?;
    let document: Evidence =
        serde_json::from_str(&text).map_err(|error| VerifyError::Schema(error.to_string()))?;
    if document.version != SCHEMA_VERSION {
        return Err(VerifyError::Schema(format!(
            "unsupported schema version {}",
            document.version
        )));
    }
    let findings = redact::scan_text(&text, local_hostname().as_deref());
    if findings.is_empty() {
        Ok(())
    } else {
        Err(VerifyError::Redaction(findings))
    }
}

pub fn artifact_for_file(
    out_dir: &Path,
    name: &str,
    kind: ArtifactKind,
    proves: &str,
) -> Option<Artifact> {
    let full = out_dir.join(name);
    let digest = hash::sha256_file(&full).ok()?;
    Some(Artifact {
        path: name.to_string(),
        sha256: digest,
        kind,
        proves: proves.to_string(),
    })
}

pub fn relative_artifact_path(out_dir: &Path, file: &Path) -> Option<PathBuf> {
    file.strip_prefix(out_dir)
        .ok()
        .map(|rest| rest.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_formats_as_1970() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(compact_utc(0), "19700101T000000Z");
    }

    #[test]
    fn known_timestamps_format_correctly() {
        assert_eq!(format_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn environment_detection_reports_machine_facts() {
        let environment = detect_environment(
            "640x480".to_string(),
            None,
            None,
            SessionType::X11,
            GraphicsMode::Software,
        );
        assert!(!environment.kernel.is_empty());
        assert!(!environment.distribution.is_empty());
        assert!(environment.logical_cpus >= 1);
        assert!(environment.total_memory_kib > 0);
        assert_eq!(environment.session, SessionType::X11);
        assert_eq!(environment.graphics, GraphicsMode::Software);
        assert!(environment.refresh_rate_hz.is_none());
        assert!(environment.renderer.is_none());
    }

    #[test]
    fn cpu_model_parser_tolerates_tab_before_colon() {
        let parsed = read_optional_text("/proc/cpuinfo");
        assert!(parsed.is_some());
        let line = "model name\t: Intel(R) Test CPU @ 2.70GHz";
        let value = line
            .strip_prefix("model name")
            .and_then(|rest| rest.trim_start().strip_prefix(':'))
            .map(|value| value.trim().to_string())
            .expect("parse model name");
        assert_eq!(value, "Intel(R) Test CPU @ 2.70GHz");
    }

    #[test]
    fn local_hostname_is_available_without_exposing_it() {
        let name = local_hostname();
        assert!(name.is_some_and(|value| !value.is_empty()));
    }

    #[test]
    fn session_kind_maps_to_schema_names() {
        assert_eq!(
            serde_json::to_value(SessionType::from(SessionKind::Unknown)).unwrap(),
            "none"
        );
        assert_eq!(
            serde_json::to_value(SessionType::from(SessionKind::Xwayland)).unwrap(),
            "xwayland"
        );
        assert_eq!(serde_json::to_value(Status::NotRun).unwrap(), "not-run");
        assert_eq!(serde_json::to_value(Tier::Vm).unwrap(), "vm");
    }

    fn sample_evidence() -> Evidence {
        Evidence {
            version: SCHEMA_VERSION,
            run: Run {
                run_id: "smoke-19700101T000000Z".to_string(),
                utc: "1970-01-01T00:00:00Z".to_string(),
                scenario: "smoke".to_string(),
                tier: Tier::Nested,
                revision: UNAVAILABLE.to_string(),
                lockfile_sha256: UNAVAILABLE.to_string(),
                profile: "debug".to_string(),
                locale: "unspecified".to_string(),
            },
            environment: Environment {
                kernel: "6.8.0".to_string(),
                distribution: "Test Distribution 24.04".to_string(),
                cpu_model: "Test CPU".to_string(),
                logical_cpus: 8,
                total_memory_kib: 16_000_000,
                virtualization: Virtualization::None,
                session: SessionType::X11,
                graphics: GraphicsMode::Software,
                resolution: "1280x720".to_string(),
                refresh_rate_hz: None,
                scale: None,
                renderer: None,
                driver: None,
            },
            results: vec![ResultEntry {
                id: "smoke".to_string(),
                status: Status::Pass,
                outcome: Outcome::Measured,
                detail: "exit code 0".to_string(),
                duration_ms: 12,
            }],
            metrics: vec![Metric {
                name: "cpu-percent".to_string(),
                value: 0.4,
                unit: "percent".to_string(),
                method: "proc stat utime plus stime delta over wall time".to_string(),
                uncertainty: None,
            }],
            artifacts: vec![Artifact {
                path: "stdout.log".to_string(),
                sha256: "ab".repeat(32),
                kind: ArtifactKind::Log,
                proves: "Captured standard output of the scenario command.".to_string(),
            }],
            reproduction: "satuk-qa run --scenario smoke --resolution 1280x720 -- true".to_string(),
            notes: vec!["sample interval 500 ms".to_string()],
        }
    }

    #[test]
    fn evidence_round_trips_through_json() {
        let evidence = sample_evidence();
        let text = serde_json::to_string_pretty(&evidence).expect("serialize");
        let parsed: Evidence = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(parsed, evidence);
        assert!(text.contains("\"version\": 1"));
        assert!(!text.contains("\"not-run\""));
    }

    #[test]
    fn verify_document_accepts_clean_evidence() {
        let path = std::env::temp_dir().join(format!("satuk-qa-clean-{}.json", std::process::id()));
        let text = serde_json::to_string_pretty(&sample_evidence()).expect("serialize");
        fs::write(&path, text).expect("write");
        let result = verify_document(&path);
        let _ = fs::remove_file(&path);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn verify_document_rejects_schema_errors() {
        let path =
            std::env::temp_dir().join(format!("satuk-qa-schema-{}.json", std::process::id()));
        fs::write(&path, "not json at all").expect("write");
        let result = verify_document(&path);
        let _ = fs::remove_file(&path);
        assert!(matches!(result, Err(VerifyError::Schema(_))));
        let mut evidence = sample_evidence();
        evidence.version = 2;
        let text = serde_json::to_string(&evidence).expect("serialize");
        fs::write(&path, text).expect("write");
        let result = verify_document(&path);
        let _ = fs::remove_file(&path);
        assert!(matches!(result, Err(VerifyError::Schema(_))));
    }

    #[test]
    fn verify_document_rejects_injected_token() {
        let path = std::env::temp_dir().join(format!("satuk-qa-token-{}.json", std::process::id()));
        let mut evidence = sample_evidence();
        evidence
            .notes
            .push("token ghp_0123456789abcdef".to_string());
        let text = serde_json::to_string_pretty(&evidence).expect("serialize");
        fs::write(&path, text).expect("write");
        let result = verify_document(&path);
        let _ = fs::remove_file(&path);
        match result {
            Err(VerifyError::Redaction(findings)) => {
                assert!(
                    findings
                        .iter()
                        .any(|finding| finding.kind == redact::FindingKind::TokenPrefix)
                );
            }
            other => panic!("expected redaction findings, got {other:?}"),
        }
    }
}
