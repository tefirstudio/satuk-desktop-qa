use crate::catalog::{Catalog, active_locale};
use crate::evidence::{
    self, ArtifactKind, Evidence, ResultEntry, Run, Status, Tier, artifact_for_file,
    verify_document,
};
use crate::frames;
use crate::measure::{self, Sampler};
use crate::nested::NestedServer;
use crate::redact;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::process::Command as SystemCommand;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub fn run<I>(arguments: I) -> i32
where
    I: IntoIterator<Item = String>,
{
    let arguments: Vec<String> = arguments.into_iter().collect();
    let catalog = Catalog::detect();
    let Some(command) = arguments.first() else {
        println!("{}", catalog.usage());
        return 2;
    };
    let rest = &arguments[1..];
    match command.as_str() {
        "run" => command_run(rest, &catalog),
        "scenario" => command_scenario(rest, &catalog),
        "measure" => command_measure(rest, &catalog),
        "classify" => command_classify(rest, &catalog),
        "verify" => command_verify(rest, &catalog),
        "version" => command_version(),
        "help" | "--help" | "-h" => {
            println!("{}", catalog.usage());
            0
        }
        other => {
            eprintln!("{}", catalog.unknown_command(other));
            eprintln!("{}", catalog.usage());
            2
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunOptions {
    pub scenario: String,
    pub resolution: (u32, u32),
    pub out: PathBuf,
    pub tier: Tier,
    pub interval: Duration,
    pub timeout: Duration,
    pub refresh_rate_hz: Option<f64>,
    pub scale: Option<f64>,
    pub profile: Option<String>,
    pub lockfile: PathBuf,
    pub command: Vec<OsString>,
}

pub struct RunSummary {
    pub evidence_path: PathBuf,
    pub passed: usize,
    pub total: usize,
    pub exit_code: i32,
}

fn command_run(rest: &[String], catalog: &Catalog) -> i32 {
    let options = match parse_run_options(rest, catalog) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{}", catalog.error_prefix(&message));
            return 2;
        }
    };
    match execute_run(&options) {
        Ok(summary) => {
            println!("{}", catalog.run_finished(summary.passed, summary.total));
            println!(
                "{}",
                catalog.evidence_written(&summary.evidence_path.to_string_lossy())
            );
            summary.exit_code
        }
        Err(message) => {
            eprintln!("{}", catalog.error_prefix(&message));
            1
        }
    }
}

pub fn parse_run_options(arguments: &[String], catalog: &Catalog) -> Result<RunOptions, String> {
    let mut scenario: Option<String> = None;
    let mut resolution: Option<(u32, u32)> = None;
    let mut out: Option<PathBuf> = None;
    let mut tier = Tier::Nested;
    let mut interval_ms: u64 = 500;
    let mut timeout_s: u64 = 60;
    let mut refresh_rate_hz: Option<f64> = None;
    let mut scale: Option<f64> = None;
    let mut profile: Option<String> = None;
    let mut lockfile = PathBuf::from("Cargo.lock");
    let mut command: Vec<OsString> = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let argument = arguments[index].as_str();
        if argument == "--" {
            command = arguments[index + 1..].iter().map(OsString::from).collect();
            break;
        }
        let value = match argument {
            "--scenario" | "--resolution" | "--out" | "--tier" | "--interval-ms"
            | "--timeout-s" | "--refresh-hz" | "--scale" | "--profile" | "--lockfile" => {
                index += 1;
                let Some(value) = arguments.get(index) else {
                    return Err(catalog.missing_argument(argument));
                };
                value.as_str()
            }
            other => {
                return Err(catalog.unknown_command(other));
            }
        };
        match argument {
            "--scenario" => scenario = Some(value.to_string()),
            "--resolution" => resolution = Some(parse_resolution(value, catalog)?),
            "--out" => out = Some(PathBuf::from(value)),
            "--tier" => tier = parse_tier(value)?,
            "--interval-ms" => {
                interval_ms = value
                    .parse()
                    .map_err(|_| format!("invalid interval: {value}"))?;
                if interval_ms == 0 || interval_ms > 600_000 {
                    return Err(format!("invalid interval: {value}"));
                }
            }
            "--timeout-s" => {
                timeout_s = value
                    .parse()
                    .map_err(|_| format!("invalid timeout: {value}"))?;
                if timeout_s == 0 || timeout_s > 86_400 {
                    return Err(format!("invalid timeout: {value}"));
                }
            }
            "--refresh-hz" => {
                refresh_rate_hz = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid refresh rate: {value}"))?,
                );
            }
            "--scale" => {
                scale = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid scale: {value}"))?,
                );
            }
            "--profile" => profile = Some(value.to_string()),
            "--lockfile" => lockfile = PathBuf::from(value),
            _ => unreachable!("flags are matched above"),
        }
        index += 1;
    }
    let Some(scenario) = scenario else {
        return Err(catalog.missing_argument("--scenario"));
    };
    let Some(resolution) = resolution else {
        return Err(catalog.missing_argument("--resolution"));
    };
    let Some(out) = out else {
        return Err(catalog.missing_argument("--out"));
    };
    if command.is_empty() {
        return Err(catalog.missing_command().to_string());
    }
    Ok(RunOptions {
        scenario,
        resolution,
        out,
        tier,
        interval: Duration::from_millis(interval_ms),
        timeout: Duration::from_secs(timeout_s),
        refresh_rate_hz,
        scale,
        profile,
        lockfile,
        command,
    })
}

fn parse_resolution(value: &str, catalog: &Catalog) -> Result<(u32, u32), String> {
    let invalid = || catalog.invalid_resolution(value);
    let Some((width, height)) = value.split_once('x') else {
        return Err(invalid());
    };
    let width = width.parse::<u32>().map_err(|_| invalid())?;
    let height = height.parse::<u32>().map_err(|_| invalid())?;
    if width == 0 || height == 0 {
        return Err(invalid());
    }
    Ok((width, height))
}

fn parse_tier(value: &str) -> Result<Tier, String> {
    match value {
        "fast" => Ok(Tier::Fast),
        "nested" => Ok(Tier::Nested),
        "vm" => Ok(Tier::Vm),
        "hardware" => Ok(Tier::Hardware),
        other => Err(format!("invalid tier: {other}")),
    }
}

fn tier_name(tier: Tier) -> &'static str {
    match tier {
        Tier::Fast => "fast",
        Tier::Nested => "nested",
        Tier::Vm => "vm",
        Tier::Hardware => "hardware",
    }
}

pub fn execute_run(options: &RunOptions) -> Result<RunSummary, String> {
    let started = Instant::now();
    fs::create_dir_all(&options.out)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    let stdout_path = options.out.join("stdout.log");
    let stderr_path = options.out.join("stderr.log");
    let server = NestedServer::start(options.resolution.0, options.resolution.1)
        .map_err(|error| format!("cannot start nested Xvfb: {error}"))?;
    let display_number = server.display_number();
    let stdout_file =
        fs::File::create(&stdout_path).map_err(|error| format!("cannot create log: {error}"))?;
    let stderr_file =
        fs::File::create(&stderr_path).map_err(|error| format!("cannot create log: {error}"))?;
    let mut child = match SystemCommand::new(&options.command[0])
        .args(&options.command[1..])
        .env("DISPLAY", server.display_string())
        .stdout(stdout_file)
        .stderr(stderr_file)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let message = format!("cannot start scenario command: {error}");
            drop(server);
            return Err(message);
        }
    };
    let root_pid = child.id() as i32;
    let stop = Arc::new(AtomicBool::new(false));
    let sampler = Sampler::new(vec![root_pid], options.interval);
    let sampler_stop = Arc::clone(&stop);
    let max_sample_duration = options.timeout + Duration::from_secs(5);
    let sampler_handle =
        thread::spawn(move || sampler.run_bounded(&sampler_stop, max_sample_duration));
    let deadline = Instant::now() + options.timeout;
    let mut timed_out = false;
    let mut status = None;
    loop {
        match child.try_wait() {
            Ok(Some(finished)) => {
                status = Some(finished);
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                timed_out = true;
                break;
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    let ticks = sampler_handle.join().unwrap_or_default();
    if timed_out {
        let _ = child.kill();
        let _ = child.wait();
    } else {
        reap(&mut child);
    }
    let _ = server.stop();
    let duration_ms = started.elapsed().as_millis() as u64;
    let report = measure::build_report(
        options.interval.as_millis() as u64,
        &ticks,
        measure::clock_ticks_per_second(),
    );
    let scenario_result = build_scenario_result(options, status, timed_out, duration_ms);
    let mut results = vec![scenario_result];
    let metrics = if ticks.is_empty() {
        Vec::new()
    } else {
        measure::metrics_from_report(&report)
    };
    let mut artifacts = Vec::new();
    for (name, proves) in [
        (
            "stdout.log",
            "Captured standard output of the scenario command on the nested X server.",
        ),
        (
            "stderr.log",
            "Captured standard error of the scenario command; failure details appear here.",
        ),
    ] {
        if let Some(artifact) = artifact_for_file(&options.out, name, ArtifactKind::Log, proves) {
            artifacts.push(artifact);
        }
    }
    let notes = vec![
        format!("sample interval {} ms", options.interval.as_millis()),
        format!("command timeout {} s", options.timeout.as_secs()),
        format!("scenario ran on nested Xvfb display :{display_number} with software rendering"),
    ];
    let reproduction = build_reproduction(options);
    let findings = scan_run_corpus(options, &reproduction, &notes, &results, &metrics);
    if findings.is_empty() {
        results.push(ResultEntry {
            id: "evidence-redaction".to_string(),
            status: Status::Pass,
            outcome: evidence::Outcome::Measured,
            detail: "no secret patterns found in scenario details, notes or captured logs"
                .to_string(),
            duration_ms: 0,
        });
    } else {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for finding in &findings {
            *counts.entry(finding.kind.label()).or_default() += 1;
        }
        let parts: Vec<String> = counts
            .iter()
            .map(|(label, count)| format!("{label} x{count}"))
            .collect();
        results.push(ResultEntry {
            id: "evidence-redaction".to_string(),
            status: Status::Fail,
            outcome: evidence::Outcome::Measured,
            detail: format!("redaction findings: {}", parts.join(", ")),
            duration_ms: 0,
        });
    }
    let seconds = evidence::now_unix_seconds();
    let document = Evidence {
        version: evidence::SCHEMA_VERSION,
        run: Run {
            run_id: format!("{}-{}", options.scenario, evidence::compact_utc(seconds)),
            utc: evidence::format_utc(seconds),
            scenario: options.scenario.clone(),
            tier: options.tier,
            revision: evidence::source_revision(),
            lockfile_sha256: evidence::lockfile_digest(&options.lockfile),
            profile: options
                .profile
                .clone()
                .unwrap_or_else(evidence::build_profile),
            locale: active_locale(),
        },
        environment: evidence::detect_environment(
            format!("{}x{}", options.resolution.0, options.resolution.1),
            options.refresh_rate_hz,
            options.scale,
            evidence::SessionType::X11,
            evidence::GraphicsMode::Software,
        ),
        results,
        metrics,
        artifacts,
        reproduction,
        notes,
    };
    let evidence_path = options.out.join("evidence.json");
    let text = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("cannot serialize evidence: {error}"))?;
    fs::write(&evidence_path, text).map_err(|error| format!("cannot write evidence: {error}"))?;
    write_checksums(&options.out)?;
    let passed = document
        .results
        .iter()
        .filter(|result| result.status == Status::Pass)
        .count();
    let total = document.results.len();
    let exit_code = if passed == total { 0 } else { 1 };
    Ok(RunSummary {
        evidence_path,
        passed,
        total,
        exit_code,
    })
}

fn reap(child: &mut Child) {
    if child.try_wait().is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn build_scenario_result(
    options: &RunOptions,
    status: Option<std::process::ExitStatus>,
    timed_out: bool,
    duration_ms: u64,
) -> ResultEntry {
    if timed_out {
        return ResultEntry {
            id: options.scenario.clone(),
            status: Status::Fail,
            outcome: evidence::Outcome::Measured,
            detail: format!(
                "command exceeded the timeout of {} s and was killed",
                options.timeout.as_secs()
            ),
            duration_ms,
        };
    }
    let Some(status) = status else {
        return ResultEntry {
            id: options.scenario.clone(),
            status: Status::Fail,
            outcome: evidence::Outcome::Measured,
            detail: "command status was lost".to_string(),
            duration_ms,
        };
    };
    let (success, detail) = if let Some(code) = status.code() {
        (code == 0, format!("exit code {code}"))
    } else if let Some(signal) = status.signal() {
        (false, format!("terminated by signal {signal}"))
    } else {
        (false, "non-zero exit".to_string())
    };
    ResultEntry {
        id: options.scenario.clone(),
        status: if success { Status::Pass } else { Status::Fail },
        outcome: evidence::Outcome::Measured,
        detail,
        duration_ms,
    }
}

fn build_reproduction(options: &RunOptions) -> String {
    let mut reproduction = format!(
        "satuk-qa run --scenario {} --resolution {}x{} --tier {} --",
        options.scenario,
        options.resolution.0,
        options.resolution.1,
        tier_name(options.tier),
    );
    for argument in &options.command {
        reproduction.push(' ');
        reproduction.push_str(&quote_argument(&argument.to_string_lossy()));
    }
    reproduction
}

fn quote_argument(argument: &str) -> String {
    if argument.is_empty() || argument.chars().any(|c| c.is_whitespace() || c == '\'') {
        format!("'{}'", argument.replace('\'', "'\\''"))
    } else {
        argument.to_string()
    }
}

fn scan_run_corpus(
    options: &RunOptions,
    reproduction: &str,
    notes: &[String],
    results: &[ResultEntry],
    metrics: &[evidence::Metric],
) -> Vec<redact::Finding> {
    let mut corpus = String::new();
    corpus.push_str(reproduction);
    corpus.push('\n');
    for note in notes {
        corpus.push_str(note);
        corpus.push('\n');
    }
    for result in results {
        corpus.push_str(&result.detail);
        corpus.push('\n');
    }
    for metric in metrics {
        corpus.push_str(&metric.name);
        corpus.push('\n');
        corpus.push_str(&metric.method);
        corpus.push('\n');
    }
    for name in ["stdout.log", "stderr.log"] {
        if let Ok(text) = fs::read_to_string(options.out.join(name)) {
            corpus.push_str(&text);
            corpus.push('\n');
        }
    }
    redact::scan_text(&corpus, evidence::local_hostname().as_deref())
}

fn write_checksums(out_dir: &Path) -> Result<(), String> {
    let mut names: Vec<String> = Vec::new();
    let entries =
        fs::read_dir(out_dir).map_err(|error| format!("cannot list output directory: {error}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "SHA256SUMS" {
            continue;
        }
        if entry.path().is_file() {
            names.push(name);
        }
    }
    names.sort();
    let mut lines = Vec::new();
    for name in names {
        let digest = crate::hash::sha256_file(&out_dir.join(&name))
            .map_err(|error| format!("cannot hash {name}: {error}"))?;
        lines.push(format!("{digest}  {name}"));
    }
    fs::write(out_dir.join("SHA256SUMS"), lines.join("\n") + "\n")
        .map_err(|error| format!("cannot write SHA256SUMS: {error}"))?;
    Ok(())
}

pub struct ScenarioInvocation {
    pub scenario: String,
    pub out: PathBuf,
    pub resolution: (u32, u32),
    pub timeout_s: u64,
    pub client_seconds: u64,
    pub interval_ms: u64,
    pub expect_dark: bool,
    pub compositor: Option<Vec<OsString>>,
    pub trace: Option<PathBuf>,
}

pub fn parse_scenario_options(
    arguments: &[String],
    catalog: &Catalog,
) -> Result<ScenarioInvocation, String> {
    let Some(scenario) = arguments.first() else {
        return Err(catalog.message("usage.scenario", &[]));
    };
    let valid_scenario = matches!(
        scenario.as_str(),
        "demo-x11" | "demo-wayland" | "frame-x11" | "record-x11" | "replay-x11"
    );
    if !valid_scenario {
        return Err(catalog.message("scenario.unknown", &[("id", scenario)]));
    }
    let mut out: Option<PathBuf> = None;
    let mut resolution: Option<(u32, u32)> = None;
    let mut timeout_s: u64 = 90;
    let mut client_seconds: u64 = 20;
    let mut interval_ms = frames::DEFAULT_INTERVAL_MS;
    let mut expect_dark = false;
    let mut compositor: Option<Vec<OsString>> = None;
    let mut trace: Option<PathBuf> = None;
    let mut index = 1;
    while index < arguments.len() {
        let argument = arguments[index].as_str();
        if argument == "--expect-dark" {
            expect_dark = true;
            index += 1;
            continue;
        }
        if argument == "--compositor" {
            index += 1;
            let Some(program) = arguments.get(index) else {
                return Err(catalog.missing_argument("--compositor"));
            };
            let mut vector = vec![OsString::from(program.as_str())];
            vector.extend(arguments[index + 1..].iter().map(OsString::from));
            compositor = Some(vector);
            break;
        }
        let value = match argument {
            "--out" | "--resolution" | "--timeout-s" | "--seconds" | "--interval-ms"
            | "--trace" => {
                index += 1;
                let Some(value) = arguments.get(index) else {
                    return Err(catalog.missing_argument(argument));
                };
                value.as_str()
            }
            other => {
                return Err(catalog.unknown_command(other));
            }
        };
        match argument {
            "--out" => out = Some(PathBuf::from(value)),
            "--resolution" => resolution = Some(parse_resolution(value, catalog)?),
            "--timeout-s" => {
                timeout_s = value
                    .parse()
                    .map_err(|_| format!("invalid timeout: {value}"))?;
                if timeout_s == 0 || timeout_s > 86_400 {
                    return Err(format!("invalid timeout: {value}"));
                }
            }
            "--seconds" => {
                client_seconds = value
                    .parse()
                    .map_err(|_| format!("invalid seconds: {value}"))?;
                if client_seconds == 0 || client_seconds > 600 {
                    return Err(format!("invalid seconds: {value}"));
                }
            }
            "--interval-ms" => {
                interval_ms = value
                    .parse()
                    .map_err(|_| format!("invalid interval: {value}"))?;
                if interval_ms == 0 || interval_ms > 600_000 {
                    return Err(format!("invalid interval: {value}"));
                }
            }
            "--trace" => trace = Some(PathBuf::from(value)),
            _ => unreachable!("flags are matched above"),
        }
        index += 1;
    }
    let Some(out) = out else {
        return Err(catalog.missing_argument("--out"));
    };
    Ok(ScenarioInvocation {
        scenario: scenario.clone(),
        out,
        resolution: resolution.unwrap_or((1366, 768)),
        timeout_s,
        client_seconds,
        interval_ms,
        expect_dark,
        compositor,
        trace,
    })
}

fn command_scenario(rest: &[String], catalog: &Catalog) -> i32 {
    let invocation = match parse_scenario_options(rest, catalog) {
        Ok(invocation) => invocation,
        Err(message) => {
            eprintln!("{}", catalog.error_prefix(&message));
            return 2;
        }
    };
    let options = crate::demo::scenario::ScenarioOptions {
        out: invocation.out.clone(),
        resolution: invocation.resolution,
        timeout: Duration::from_secs(invocation.timeout_s),
        client_seconds: invocation.client_seconds,
    };
    let outcome = match invocation.scenario.as_str() {
        "demo-x11" => crate::demo::scenario::run_demo_x11(&options),
        "record-x11" => crate::demo::replay::run_record_x11(&options),
        "replay-x11" => {
            let Some(trace) = invocation.trace.clone() else {
                eprintln!(
                    "{}",
                    catalog.error_prefix("the replay-x11 scenario needs --trace <file>")
                );
                return 2;
            };
            let replay_options = crate::demo::replay::ReplayOptions {
                out: invocation.out.clone(),
                resolution: invocation.resolution,
                timeout: Duration::from_secs(invocation.timeout_s),
                client_seconds: invocation.client_seconds,
                trace,
            };
            crate::demo::replay::run_replay_x11(&replay_options)
        }
        "demo-wayland" => match invocation.compositor.as_ref() {
            Some(vector) => {
                let Some(spec) = crate::demo::compositor::CompositorSpec::from_arguments(vector)
                else {
                    eprintln!(
                        "{}",
                        catalog.error_prefix("the --compositor flag needs a command to run")
                    );
                    return 2;
                };
                crate::demo::scenario::run_demo_wayland_with_compositor(&options, &spec)
            }
            None => crate::demo::scenario::run_demo_wayland(&options),
        },
        "frame-x11" => {
            let frame_options = frames::FrameOptions {
                out: invocation.out.clone(),
                resolution: invocation.resolution,
                interval: Duration::from_millis(invocation.interval_ms),
                expect_dark: invocation.expect_dark,
                ..Default::default()
            };
            frames::run_frame_x11(&frame_options)
        }
        _ => unreachable!("parse_scenario_options rejects unknown scenario ids"),
    };
    match outcome {
        Ok(summary) => {
            println!("{}", catalog.run_finished(summary.passed, summary.total));
            println!(
                "{}",
                catalog.evidence_written(&summary.evidence_path.to_string_lossy())
            );
            summary.exit_code
        }
        Err(message) => {
            eprintln!("{}", catalog.error_prefix(&message));
            1
        }
    }
}

fn command_measure(rest: &[String], catalog: &Catalog) -> i32 {
    let mut pids: Vec<i32> = Vec::new();
    let mut interval_ms: u64 = 500;
    let mut duration_s: u64 = 5;
    let mut out: Option<PathBuf> = None;
    let mut index = 0;
    while index < rest.len() {
        match rest[index].as_str() {
            "--pid" => {
                index += 1;
                let Some(value) = rest.get(index) else {
                    eprintln!("{}", catalog.missing_argument("--pid"));
                    return 2;
                };
                for part in value.split(',') {
                    match part.parse::<i32>() {
                        Ok(pid) => pids.push(pid),
                        Err(_) => {
                            eprintln!("{}", catalog.error_prefix(&format!("invalid pid: {part}")));
                            return 2;
                        }
                    }
                }
            }
            "--interval-ms" => {
                index += 1;
                let Some(value) = rest.get(index) else {
                    eprintln!("{}", catalog.missing_argument("--interval-ms"));
                    return 2;
                };
                match value.parse::<u64>() {
                    Ok(parsed) if parsed > 0 && parsed <= 600_000 => interval_ms = parsed,
                    _ => {
                        eprintln!(
                            "{}",
                            catalog.error_prefix(&format!("invalid interval: {value}"))
                        );
                        return 2;
                    }
                }
            }
            "--duration-s" => {
                index += 1;
                let Some(value) = rest.get(index) else {
                    eprintln!("{}", catalog.missing_argument("--duration-s"));
                    return 2;
                };
                match value.parse::<u64>() {
                    Ok(parsed) if parsed > 0 && parsed <= 86_400 => duration_s = parsed,
                    _ => {
                        eprintln!(
                            "{}",
                            catalog.error_prefix(&format!("invalid duration: {value}"))
                        );
                        return 2;
                    }
                }
            }
            "--out" => {
                index += 1;
                let Some(value) = rest.get(index) else {
                    eprintln!("{}", catalog.missing_argument("--out"));
                    return 2;
                };
                out = Some(PathBuf::from(value));
            }
            other => {
                eprintln!("{}", catalog.unknown_command(other));
                return 2;
            }
        }
        index += 1;
    }
    let Some(out) = out else {
        eprintln!("{}", catalog.missing_argument("--out"));
        return 2;
    };
    if pids.is_empty() {
        eprintln!("{}", catalog.missing_argument("--pid"));
        return 2;
    }
    let sampler = Sampler::new(pids, Duration::from_millis(interval_ms));
    let stop = AtomicBool::new(false);
    let ticks = sampler.run_bounded(&stop, Duration::from_secs(duration_s));
    if ticks.first().is_some_and(|tick| tick.samples.is_empty()) {
        eprintln!(
            "{}",
            catalog.error_prefix("no live processes were found under the given pids")
        );
        return 1;
    }
    let report = measure::build_report(interval_ms, &ticks, measure::clock_ticks_per_second());
    let text = match serde_json::to_string_pretty(&report) {
        Ok(text) => text,
        Err(error) => {
            eprintln!(
                "{}",
                catalog.error_prefix(&format!("cannot serialize report: {error}"))
            );
            return 1;
        }
    };
    if let Err(error) = fs::write(&out, text) {
        eprintln!(
            "{}",
            catalog.error_prefix(&format!("cannot write report: {error}"))
        );
        return 1;
    }
    println!("{}", catalog.measure_written(&out.to_string_lossy()));
    0
}

fn command_classify(rest: &[String], catalog: &Catalog) -> i32 {
    let mut pid: Option<i32> = None;
    let mut myself = false;
    let mut index = 0;
    while index < rest.len() {
        match rest[index].as_str() {
            "--pid" => {
                index += 1;
                let Some(value) = rest.get(index) else {
                    eprintln!("{}", catalog.missing_argument("--pid"));
                    return 2;
                };
                match value.parse::<i32>() {
                    Ok(parsed) => pid = Some(parsed),
                    Err(_) => {
                        eprintln!("{}", catalog.error_prefix(&format!("invalid pid: {value}")));
                        return 2;
                    }
                }
            }
            "--self" => myself = true,
            other => {
                eprintln!("{}", catalog.unknown_command(other));
                return 2;
            }
        }
        index += 1;
    }
    if !myself && pid.is_none() {
        eprintln!("{}", catalog.missing_argument("--pid"));
        return 2;
    }
    let classification = if myself {
        crate::classify::classify_self()
    } else {
        crate::classify::classify_pid(pid.unwrap_or(0))
    };
    println!(
        "{}: {}",
        catalog.session_kind(),
        classification.kind.label()
    );
    println!("{}", catalog.reasons_header());
    for reason in &classification.reasons {
        println!("- {reason}");
    }
    0
}

fn command_verify(rest: &[String], catalog: &Catalog) -> i32 {
    let Some(path) = rest.first() else {
        eprintln!("{}", catalog.missing_argument("file"));
        return 2;
    };
    match verify_document(Path::new(path)) {
        Ok(()) => {
            println!("{}", catalog.verify_ok());
            0
        }
        Err(evidence::VerifyError::Redaction(findings)) => {
            for finding in &findings {
                println!(
                    "{path}:{}:{} {}",
                    finding.line,
                    finding.column,
                    finding.kind.label()
                );
            }
            eprintln!("{}", catalog.verify_findings(findings.len()));
            1
        }
        Err(evidence::VerifyError::Schema(message)) => {
            eprintln!("{}: {}", catalog.verify_schema_invalid(), message);
            2
        }
        Err(evidence::VerifyError::Io(error)) => {
            eprintln!("{}", catalog.error_prefix(&error.to_string()));
            1
        }
    }
}

fn command_version() -> i32 {
    println!("satuk-qa {}", env!("CARGO_PKG_VERSION"));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_catalog() -> Catalog {
        Catalog::from_lookup(|_| None)
    }

    fn base_args() -> Vec<String> {
        vec![
            "--scenario".to_string(),
            "smoke".to_string(),
            "--resolution".to_string(),
            "1280x720".to_string(),
            "--out".to_string(),
            "/tmp/satuk-qa-run".to_string(),
            "--".to_string(),
            "true".to_string(),
        ]
    }

    #[test]
    fn full_option_set_parses() {
        let arguments: Vec<String> = [
            "--scenario",
            "smoke",
            "--resolution",
            "1280x720",
            "--out",
            "/tmp/satuk-qa-run",
            "--tier",
            "fast",
            "--interval-ms",
            "250",
            "--timeout-s",
            "30",
            "--refresh-hz",
            "60",
            "--scale",
            "1.5",
            "--profile",
            "release",
            "--lockfile",
            "Cargo.lock",
            "--",
            "true",
        ]
        .iter()
        .map(|value| value.to_string())
        .collect();
        let options = parse_run_options(&arguments, &plain_catalog()).expect("parse");
        assert_eq!(options.scenario, "smoke");
        assert_eq!(options.resolution, (1280, 720));
        assert_eq!(options.tier, Tier::Fast);
        assert_eq!(options.interval, Duration::from_millis(250));
        assert_eq!(options.timeout, Duration::from_secs(30));
        assert_eq!(options.refresh_rate_hz, Some(60.0));
        assert_eq!(options.scale, Some(1.5));
        assert_eq!(options.command, vec![OsString::from("true")]);
    }

    #[test]
    fn missing_required_flags_are_rejected() {
        let catalog = plain_catalog();
        let arguments = vec![
            "--scenario".to_string(),
            "smoke".to_string(),
            "--".to_string(),
            "true".to_string(),
        ];
        let error = parse_run_options(&arguments, &catalog).unwrap_err();
        assert!(error.contains("resolution") || error.contains("çözünürlük"));
    }

    #[test]
    fn command_after_separator_is_required() {
        let catalog = plain_catalog();
        let arguments = vec![
            "--scenario".to_string(),
            "smoke".to_string(),
            "--resolution".to_string(),
            "800x600".to_string(),
            "--out".to_string(),
            "/tmp/x".to_string(),
        ];
        let error = parse_run_options(&arguments, &catalog).unwrap_err();
        assert_eq!(error, catalog.missing_command());
    }

    #[test]
    fn resolutions_must_be_positive() {
        let catalog = plain_catalog();
        let mut arguments = base_args();
        arguments[3] = "0x720".to_string();
        assert!(parse_run_options(&arguments, &catalog).is_err());
        arguments[3] = "bad".to_string();
        assert!(parse_run_options(&arguments, &catalog).is_err());
    }

    #[test]
    fn unknown_flags_are_rejected() {
        let catalog = plain_catalog();
        let mut arguments = base_args();
        arguments.insert(0, "--mystery".to_string());
        assert!(parse_run_options(&arguments, &catalog).is_err());
    }

    #[test]
    fn quoting_survives_spaces_and_quotes() {
        assert_eq!(quote_argument("plain"), "plain");
        assert_eq!(quote_argument("two words"), "'two words'");
        assert_eq!(quote_argument(""), "''");
        assert_eq!(quote_argument("it's"), "'it'\\''s'");
    }

    #[test]
    fn tiers_map_to_names() {
        assert_eq!(tier_name(Tier::Fast), "fast");
        assert_eq!(tier_name(Tier::Nested), "nested");
        assert_eq!(tier_name(Tier::Vm), "vm");
        assert_eq!(tier_name(Tier::Hardware), "hardware");
    }

    #[test]
    fn version_command_succeeds() {
        assert_eq!(run(["version".to_string()]), 0);
    }

    #[test]
    fn unknown_command_exits_with_two() {
        assert_eq!(run(["mystery".to_string()]), 2);
    }

    #[test]
    fn no_command_prints_usage_and_exits_with_two() {
        assert_eq!(run([]), 2);
    }

    #[test]
    fn frame_scenario_flags_parse() {
        let arguments: Vec<String> = [
            "frame-x11",
            "--out",
            "/tmp/satuk-qa-frame",
            "--interval-ms",
            "50",
            "--expect-dark",
        ]
        .iter()
        .map(|value| value.to_string())
        .collect();
        let invocation = parse_scenario_options(&arguments, &plain_catalog()).expect("parse");
        assert_eq!(invocation.scenario, "frame-x11");
        assert_eq!(invocation.interval_ms, 50);
        assert!(invocation.expect_dark);
        assert_eq!(invocation.resolution, (1366, 768));
    }

    #[test]
    fn compositor_vector_captures_every_remaining_argument() {
        let arguments: Vec<String> = [
            "demo-wayland",
            "--out",
            "/tmp/satuk-qa-wayland",
            "--compositor",
            "weston",
            "--socket=x",
            "extra",
        ]
        .iter()
        .map(|value| value.to_string())
        .collect();
        let invocation = parse_scenario_options(&arguments, &plain_catalog()).expect("parse");
        let vector = invocation.compositor.expect("compositor vector");
        assert_eq!(
            vector,
            vec![
                OsString::from("weston"),
                OsString::from("--socket=x"),
                OsString::from("extra")
            ]
        );
    }

    #[test]
    fn compositor_without_a_program_is_rejected() {
        let arguments: Vec<String> = ["demo-wayland", "--out", "/tmp/x", "--compositor"]
            .iter()
            .map(|value| value.to_string())
            .collect();
        assert!(parse_scenario_options(&arguments, &plain_catalog()).is_err());
    }

    #[test]
    fn demo_wayland_without_the_flag_keeps_no_compositor() {
        let arguments: Vec<String> = ["demo-wayland", "--out", "/tmp/x"]
            .iter()
            .map(|value| value.to_string())
            .collect();
        let invocation = parse_scenario_options(&arguments, &plain_catalog()).expect("parse");
        assert!(invocation.compositor.is_none());
    }

    #[test]
    fn frame_scenario_interval_defaults_and_limits() {
        let arguments: Vec<String> = ["frame-x11", "--out", "/tmp/satuk-qa-frame"]
            .iter()
            .map(|value| value.to_string())
            .collect();
        let invocation = parse_scenario_options(&arguments, &plain_catalog()).expect("parse");
        assert_eq!(invocation.interval_ms, 100);
        assert!(!invocation.expect_dark);
        let invalid: Vec<String> = [
            "frame-x11",
            "--out",
            "/tmp/satuk-qa-frame",
            "--interval-ms",
            "0",
        ]
        .iter()
        .map(|value| value.to_string())
        .collect();
        assert!(parse_scenario_options(&invalid, &plain_catalog()).is_err());
    }
}
