use crate::evidence::Metric;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Compositor,
    Shell,
    Xserver,
    Xwayland,
    Helper,
}

impl Group {
    pub fn name(self) -> &'static str {
        match self {
            Group::Compositor => "compositor",
            Group::Shell => "shell",
            Group::Xserver => "xserver",
            Group::Xwayland => "xwayland",
            Group::Helper => "helper",
        }
    }

    pub fn from_process_name(name: &str) -> Group {
        match name {
            "Xwayland" => Group::Xwayland,
            "X" | "Xorg" | "Xvfb" => Group::Xserver,
            "satuk" | "sway" | "weston" | "labwc" | "mutter" | "kwin_wayland" | "kwin_x11"
            | "niri" | "river" | "hyprland" | "wayfire" | "cage" | "cosmic-comp" => {
                Group::Compositor
            }
            "satuk-shell" | "plasmashell" | "gnome-shell" | "shell" => Group::Shell,
            _ => Group::Helper,
        }
    }
}

pub fn clock_ticks_per_second() -> u64 {
    let ticks = rustix::param::clock_ticks_per_second();
    if ticks == 0 { 100 } else { ticks }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StatInfo {
    pub name: String,
    pub parent: i32,
    pub cpu_ticks: u64,
}

pub fn parse_stat(content: &str) -> Option<StatInfo> {
    let open = content.find('(')?;
    let close = content.rfind(')')?;
    if close < open {
        return None;
    }
    let name = content[open + 1..close].to_string();
    let fields: Vec<&str> = content[close + 1..].split_whitespace().collect();
    if fields.len() < 13 {
        return None;
    }
    let parent = fields[1].parse::<i32>().ok()?;
    let utime = fields[11].parse::<u64>().ok()?;
    let stime = fields[12].parse::<u64>().ok()?;
    Some(StatInfo {
        name,
        parent,
        cpu_ticks: utime + stime,
    })
}

pub fn read_stat(pid: i32) -> Option<StatInfo> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_stat(&text)
}

pub fn read_pss_kib(pid: i32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            let value = rest.split_whitespace().next()?;
            return value.parse::<u64>().ok();
        }
    }
    None
}

pub fn read_context_switches(pid: i32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let mut total = 0u64;
    let mut seen = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
            if let Ok(value) = rest.trim().parse::<u64>() {
                total += value;
                seen = true;
            }
        } else if let Some(rest) = line.strip_prefix("nonvoluntary_ctxt_switches:")
            && let Ok(value) = rest.trim().parse::<u64>()
        {
            total += value;
            seen = true;
        }
    }
    if seen { Some(total) } else { None }
}

pub fn descendant_pids(roots: &[i32]) -> Vec<i32> {
    let mut children: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
                continue;
            };
            let Some(info) = read_stat(pid) else {
                continue;
            };
            children.entry(info.parent).or_default().push(pid);
        }
    }
    let mut seen = BTreeMap::new();
    let mut queue: Vec<i32> = roots.to_vec();
    while let Some(pid) = queue.pop() {
        if seen.insert(pid, true).is_some() {
            continue;
        }
        if let Some(kids) = children.get(&pid) {
            for kid in kids {
                if !seen.contains_key(kid) {
                    queue.push(*kid);
                }
            }
        }
    }
    seen.into_keys().collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sample {
    pub pid: i32,
    pub name: String,
    pub cpu_ticks: u64,
    pub pss_kib: Option<u64>,
    pub context_switches: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SampleTick {
    pub elapsed_ms: u64,
    pub samples: Vec<Sample>,
}

pub struct Sampler {
    pub roots: Vec<i32>,
    pub interval: Duration,
}

impl Sampler {
    pub fn new(roots: Vec<i32>, interval: Duration) -> Self {
        Sampler { roots, interval }
    }

    pub fn sample_once(&self) -> Vec<Sample> {
        let mut samples = Vec::new();
        for pid in descendant_pids(&self.roots) {
            let Some(info) = read_stat(pid) else {
                continue;
            };
            samples.push(Sample {
                pid,
                name: info.name,
                cpu_ticks: info.cpu_ticks,
                pss_kib: read_pss_kib(pid),
                context_switches: read_context_switches(pid),
            });
        }
        samples
    }

    pub fn run_bounded(&self, stop: &AtomicBool, max_duration: Duration) -> Vec<SampleTick> {
        let started = Instant::now();
        let mut ticks = Vec::new();
        loop {
            let elapsed = started.elapsed().as_millis() as u64;
            ticks.push(SampleTick {
                elapsed_ms: elapsed,
                samples: self.sample_once(),
            });
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= max_duration {
                break;
            }
            thread::sleep(self.interval.min(max_duration - elapsed));
        }
        ticks
    }
}

#[derive(Debug, Default, Clone)]
struct ProcessAccumulation {
    name: String,
    first_cpu: Option<u64>,
    last_cpu: u64,
    first_switches: Option<u64>,
    last_switches: u64,
    last_pss: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub interval_ms: u64,
    pub wall_seconds: f64,
    pub total: GroupReport,
    pub groups: Vec<GroupReport>,
    pub processes: Vec<ProcessReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GroupReport {
    pub group: String,
    pub cpu_percent: f64,
    pub pss_kib: u64,
    pub wakeups_per_second: f64,
    pub process_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProcessReport {
    pub pid: i32,
    pub name: String,
    pub group: String,
    pub cpu_percent: f64,
    pub pss_kib: u64,
    pub wakeups_per_second: f64,
}

pub fn build_report(interval_ms: u64, ticks: &[SampleTick], ticks_per_second: u64) -> Report {
    let wall_seconds = if ticks.len() < 2 {
        ticks.last().map(|tick| tick.elapsed_ms).unwrap_or(0) as f64 / 1000.0
    } else {
        let first = ticks.first().map(|tick| tick.elapsed_ms).unwrap_or(0);
        let last = ticks.last().map(|tick| tick.elapsed_ms).unwrap_or(0);
        last.saturating_sub(first) as f64 / 1000.0
    };
    let mut processes: BTreeMap<i32, ProcessAccumulation> = BTreeMap::new();
    for tick in ticks {
        for sample in &tick.samples {
            let entry = processes.entry(sample.pid).or_default();
            entry.name = sample.name.clone();
            if entry.first_cpu.is_none() {
                entry.first_cpu = Some(sample.cpu_ticks);
                entry.first_switches = sample.context_switches;
            }
            entry.last_cpu = sample.cpu_ticks;
            entry.last_switches = sample.context_switches.unwrap_or(entry.last_switches);
            if let Some(pss) = sample.pss_kib {
                entry.last_pss = pss;
            }
        }
    }
    let ticks_per_second = ticks_per_second.max(1) as f64;
    let mut reports: Vec<ProcessReport> = Vec::new();
    for (pid, entry) in &processes {
        let first_cpu = entry.first_cpu.unwrap_or(entry.last_cpu);
        let cpu_seconds = entry.last_cpu.saturating_sub(first_cpu) as f64 / ticks_per_second;
        let cpu_percent = if wall_seconds > 0.0 {
            cpu_seconds / wall_seconds * 100.0
        } else {
            0.0
        };
        let first_switches = entry.first_switches.unwrap_or(entry.last_switches);
        let wakeups_per_second = if wall_seconds > 0.0 {
            entry.last_switches.saturating_sub(first_switches) as f64 / wall_seconds
        } else {
            0.0
        };
        let group = Group::from_process_name(&entry.name);
        reports.push(ProcessReport {
            pid: *pid,
            name: entry.name.clone(),
            group: group.name().to_string(),
            cpu_percent,
            pss_kib: entry.last_pss,
            wakeups_per_second,
        });
    }
    reports.sort_by_key(|report| report.pid);
    let mut groups: Vec<GroupReport> = Vec::new();
    for group in [
        Group::Compositor,
        Group::Shell,
        Group::Xserver,
        Group::Xwayland,
        Group::Helper,
    ] {
        let members: Vec<&ProcessReport> = reports
            .iter()
            .filter(|report| report.group == group.name())
            .collect();
        if members.is_empty() {
            continue;
        }
        groups.push(GroupReport {
            group: group.name().to_string(),
            cpu_percent: members.iter().map(|report| report.cpu_percent).sum(),
            pss_kib: members.iter().map(|report| report.pss_kib).sum(),
            wakeups_per_second: members.iter().map(|report| report.wakeups_per_second).sum(),
            process_count: members.len() as u32,
        });
    }
    let total = GroupReport {
        group: "total".to_string(),
        cpu_percent: reports.iter().map(|report| report.cpu_percent).sum(),
        pss_kib: reports.iter().map(|report| report.pss_kib).sum(),
        wakeups_per_second: reports.iter().map(|report| report.wakeups_per_second).sum(),
        process_count: reports.len() as u32,
    };
    Report {
        interval_ms,
        wall_seconds,
        total,
        groups,
        processes: reports,
    }
}

pub fn metrics_from_report(report: &Report) -> Vec<Metric> {
    let mut metrics = Vec::new();
    metrics.push(group_metric(
        "cpu-percent",
        &report.total,
        "percent",
        MetricField::Cpu,
    ));
    metrics.push(group_metric("pss", &report.total, "KiB", MetricField::Pss));
    metrics.push(group_metric(
        "wakeups",
        &report.total,
        "1/s",
        MetricField::Wakeups,
    ));
    for group in &report.groups {
        metrics.push(group_metric(
            &format!("cpu-percent-{}", group.group),
            group,
            "percent",
            MetricField::Cpu,
        ));
        metrics.push(group_metric(
            &format!("pss-{}", group.group),
            group,
            "KiB",
            MetricField::Pss,
        ));
        metrics.push(group_metric(
            &format!("wakeups-{}", group.group),
            group,
            "1/s",
            MetricField::Wakeups,
        ));
    }
    metrics
}

enum MetricField {
    Cpu,
    Pss,
    Wakeups,
}

fn group_metric(name: &str, report: &GroupReport, unit: &str, field: MetricField) -> Metric {
    let (value, method) = match field {
        MetricField::Cpu => (
            report.cpu_percent,
            "proc stat utime plus stime delta over wall seconds".to_string(),
        ),
        MetricField::Pss => (
            report.pss_kib as f64,
            "proc smaps_rollup Pss lines aggregated per process".to_string(),
        ),
        MetricField::Wakeups => (
            report.wakeups_per_second,
            "proc status context switch delta over wall seconds".to_string(),
        ),
    };
    Metric {
        name: name.to_string(),
        value,
        unit: unit.to_string(),
        method,
        uncertainty: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::{Pid, Signal, kill_process};
    use std::process::{Child, Command};

    fn kill_test_process(pid: u32) {
        if let Some(parsed) = Pid::from_raw(pid as i32) {
            let _ = kill_process(parsed, Signal::KILL);
        }
    }

    fn finish_child(child: &mut Child) {
        kill_test_process(child.id());
        let _ = child.wait();
    }

    #[test]
    fn stat_fields_with_spaces_and_parentheses_parse() {
        let line =
            " 123  (threaded (app) name) S 1 0 0 0 0 0 0 0 0 0 250 100 0 0 0 0 0 0 0 0 0 0 0 0 0";
        let info = parse_stat(line).expect("parse stat");
        assert_eq!(info.name, "threaded (app) name");
        assert_eq!(info.parent, 1);
        assert_eq!(info.cpu_ticks, 350);
    }

    #[test]
    fn broken_stat_lines_are_rejected() {
        assert!(parse_stat("").is_none());
        assert!(parse_stat("garbage without parens").is_none());
        assert!(parse_stat("1 (name) S 1 0 0").is_none());
    }

    #[test]
    fn clock_tick_value_is_positive() {
        assert!(clock_ticks_per_second() >= 1);
    }

    #[test]
    fn pss_of_own_process_is_available() {
        let pss = read_pss_kib(std::process::id() as i32);
        assert!(pss.is_some_and(|value| value > 0));
    }

    #[test]
    fn context_switches_of_own_process_are_available() {
        let switches = read_context_switches(std::process::id() as i32);
        assert!(switches.is_some_and(|value| value > 0));
    }

    #[test]
    fn sleeping_child_stays_under_one_percent_cpu() {
        let mut child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let sampler = Sampler::new(vec![child.id() as i32], Duration::from_millis(250));
        let stop = AtomicBool::new(false);
        let ticks = sampler.run_bounded(&stop, Duration::from_millis(2000));
        let report = build_report(250, &ticks, clock_ticks_per_second());
        finish_child(&mut child);
        assert!(
            report.total.cpu_percent < 1.0,
            "{}",
            report.total.cpu_percent
        );
        assert!(report.total.pss_kib > 0);
        assert_eq!(report.total.process_count, 1);
        assert_eq!(report.groups[0].group, "helper");
    }

    #[test]
    fn busy_child_exceeds_fifty_percent_cpu() {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("while :; do :; done")
            .spawn()
            .expect("spawn busy loop");
        let sampler = Sampler::new(vec![child.id() as i32], Duration::from_millis(250));
        let stop = AtomicBool::new(false);
        let ticks = sampler.run_bounded(&stop, Duration::from_millis(2000));
        let report = build_report(250, &ticks, clock_ticks_per_second());
        finish_child(&mut child);
        assert!(
            report.total.cpu_percent > 50.0,
            "{}",
            report.total.cpu_percent
        );
    }

    #[test]
    fn tree_discovery_finds_a_grandchild() {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("sleep 30 & wait")
            .spawn()
            .expect("spawn shell tree");
        thread::sleep(Duration::from_millis(300));
        let root = child.id() as i32;
        let pids = descendant_pids(&[root]);
        assert!(pids.len() >= 2, "pids {pids:?}");
        let grandchild = pids
            .iter()
            .filter(|pid| **pid != root)
            .find(|pid| read_stat(**pid).is_some_and(|info| info.parent == root));
        let discovered: Vec<i32> = pids.clone();
        finish_child(&mut child);
        for pid in discovered {
            kill_test_process(pid as u32);
        }
        assert!(grandchild.is_some(), "no grandchild under root {root}");
    }

    #[test]
    fn groups_are_separated_by_process_name() {
        assert_eq!(Group::from_process_name("Xwayland"), Group::Xwayland);
        assert_eq!(Group::from_process_name("Xvfb"), Group::Xserver);
        assert_eq!(Group::from_process_name("sway"), Group::Compositor);
        assert_eq!(Group::from_process_name("satuk-shell"), Group::Shell);
        assert_eq!(Group::from_process_name("sleep"), Group::Helper);
        assert_eq!(Group::from_process_name("sh"), Group::Helper);
    }

    #[test]
    fn report_metrics_cover_totals_and_groups() {
        let ticks = vec![
            SampleTick {
                elapsed_ms: 0,
                samples: vec![Sample {
                    pid: 100,
                    name: "Xvfb".to_string(),
                    cpu_ticks: 0,
                    pss_kib: Some(1000),
                    context_switches: Some(10),
                }],
            },
            SampleTick {
                elapsed_ms: 2000,
                samples: vec![Sample {
                    pid: 100,
                    name: "Xvfb".to_string(),
                    cpu_ticks: 100,
                    pss_kib: Some(1500),
                    context_switches: Some(30),
                }],
            },
        ];
        let report = build_report(500, &ticks, 100);
        assert!((report.wall_seconds - 2.0).abs() < 1e-9);
        assert!((report.total.cpu_percent - 50.0).abs() < 1e-9);
        assert_eq!(report.total.pss_kib, 1500);
        assert!((report.total.wakeups_per_second - 10.0).abs() < 1e-9);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].group, "xserver");
        let metrics = metrics_from_report(&report);
        assert!(metrics.iter().any(|metric| metric.name == "cpu-percent"));
        assert!(
            metrics
                .iter()
                .any(|metric| metric.name == "cpu-percent-xserver")
        );
        assert!(metrics.iter().any(|metric| metric.name == "pss-xserver"));
    }
}
