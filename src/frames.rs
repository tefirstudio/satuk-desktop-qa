use crate::catalog;
use crate::demo::scenario::{self, ScenarioSummary, write_checksums};
use crate::evidence::{
    self, Artifact, ArtifactKind, Evidence, GraphicsMode, Metric, Outcome, ResultEntry, Run,
    SessionType, Status, Tier, artifact_for_file,
};
use crate::nested::NestedServer;
use crate::redact;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::process::Command as SystemCommand;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat, ImageOrder};
use x11rb::rust_connection::RustConnection;

pub const DEFAULT_INTERVAL_MS: u64 = 100;
pub const DEFAULT_DARK_THRESHOLD: f64 = 0.5;
pub const DEFAULT_MIXED_BAND: f64 = 0.15;
pub const DEFAULT_BRIGHT_SECONDS: u64 = 2;
pub const DEFAULT_DARK_SECONDS: u64 = 2;
pub const DEFAULT_TAIL_SECONDS: u64 = 1;
pub const TARGET_LUMINANCE_PIXELS: usize = 4096;
pub const MIN_SAMPLES: usize = 4;
pub const SAMPLER_NOTE: &str = "a camera or a sparse sampler can miss shorter interruptions, so absence of dark samples is reported as no dark samples observed and never as zero dark time";
const SCENARIO_ID: &str = "frame-x11";
const LOCK_WAIT: Duration = Duration::from_secs(120);
const MAP_WAIT: Duration = Duration::from_secs(10);
const EXIT_WAIT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug)]
pub enum FrameError {
    Connection(String),
    Protocol(String),
    Layout { depth: u8 },
}

impl fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Connection(error) => {
                write!(formatter, "cannot connect to the X display: {error}")
            }
            FrameError::Protocol(error) => {
                write!(formatter, "X protocol error while sampling: {error}")
            }
            FrameError::Layout { depth } => write!(
                formatter,
                "root window depth {depth} has no supported pixel layout"
            ),
        }
    }
}

impl std::error::Error for FrameError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrightnessClass {
    Bright,
    Dark,
    Mixed,
}

impl BrightnessClass {
    pub fn label(self) -> &'static str {
        match self {
            BrightnessClass::Bright => "bright",
            BrightnessClass::Dark => "dark",
            BrightnessClass::Mixed => "mixed",
        }
    }
}

pub fn classify(brightness: f64, dark_threshold: f64, mixed_band: f64) -> BrightnessClass {
    if brightness < dark_threshold - mixed_band {
        BrightnessClass::Dark
    } else if brightness > dark_threshold + mixed_band {
        BrightnessClass::Bright
    } else {
        BrightnessClass::Mixed
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameSample {
    pub timestamp_ns: u64,
    pub brightness: f64,
}

impl FrameSample {
    pub fn class(&self, dark_threshold: f64, mixed_band: f64) -> BrightnessClass {
        classify(self.brightness, dark_threshold, mixed_band)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub timestamp_ns: u64,
    pub from: BrightnessClass,
    pub to: BrightnessClass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DarkRun {
    pub start_ns: u64,
    pub end_ns: u64,
    pub samples: usize,
}

impl DarkRun {
    pub fn duration_ns(&self) -> u64 {
        self.end_ns.saturating_sub(self.start_ns)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameReport {
    pub sample_count: usize,
    pub bright_samples: usize,
    pub dark_samples: usize,
    pub mixed_samples: usize,
    pub period_min_ns: u64,
    pub period_max_ns: u64,
    pub period_mean_ns: u64,
    pub dark_runs: Vec<DarkRun>,
    pub longest_dark_gap_ns: u64,
    pub transitions: Vec<Transition>,
    pub observation_ns: u64,
    pub dark_threshold: f64,
    pub mixed_band: f64,
}

impl FrameReport {
    pub fn jitter_ns(&self) -> u64 {
        self.period_max_ns.saturating_sub(self.period_min_ns)
    }
}

pub fn analyze(samples: &[FrameSample], dark_threshold: f64, mixed_band: f64) -> FrameReport {
    let classes: Vec<BrightnessClass> = samples
        .iter()
        .map(|sample| sample.class(dark_threshold, mixed_band))
        .collect();
    let bright_samples = classes
        .iter()
        .filter(|class| **class == BrightnessClass::Bright)
        .count();
    let dark_samples = classes
        .iter()
        .filter(|class| **class == BrightnessClass::Dark)
        .count();
    let mixed_samples = classes
        .iter()
        .filter(|class| **class == BrightnessClass::Mixed)
        .count();
    let mut period_min_ns = u64::MAX;
    let mut period_max_ns = 0;
    let mut period_sum_ns = 0;
    let mut period_count = 0;
    for pair in samples.windows(2) {
        let delta = pair[1].timestamp_ns.saturating_sub(pair[0].timestamp_ns);
        period_min_ns = period_min_ns.min(delta);
        period_max_ns = period_max_ns.max(delta);
        period_sum_ns += delta;
        period_count += 1;
    }
    if period_count == 0 {
        period_min_ns = 0;
    }
    let period_mean_ns = if period_count == 0 {
        0
    } else {
        period_sum_ns / period_count as u64
    };
    let mut dark_runs: Vec<DarkRun> = Vec::new();
    let mut transitions: Vec<Transition> = Vec::new();
    for index in 0..classes.len() {
        if index > 0 && classes[index] != classes[index - 1] {
            transitions.push(Transition {
                timestamp_ns: samples[index].timestamp_ns,
                from: classes[index - 1],
                to: classes[index],
            });
        }
        if classes[index] != BrightnessClass::Dark {
            continue;
        }
        let extends_previous = index > 0 && classes[index - 1] == BrightnessClass::Dark;
        match dark_runs.last_mut() {
            Some(run) if extends_previous => {
                run.end_ns = samples[index].timestamp_ns;
                run.samples += 1;
            }
            _ => dark_runs.push(DarkRun {
                start_ns: samples[index].timestamp_ns,
                end_ns: samples[index].timestamp_ns,
                samples: 1,
            }),
        }
    }
    let longest_dark_gap_ns = dark_runs
        .iter()
        .map(|run| run.duration_ns())
        .max()
        .unwrap_or(0);
    let observation_ns = match (samples.first(), samples.last()) {
        (Some(first), Some(last)) => last.timestamp_ns.saturating_sub(first.timestamp_ns),
        _ => 0,
    };
    FrameReport {
        sample_count: samples.len(),
        bright_samples,
        dark_samples,
        mixed_samples,
        period_min_ns,
        period_max_ns,
        period_mean_ns,
        dark_runs,
        longest_dark_gap_ns,
        transitions,
        observation_ns,
        dark_threshold,
        mixed_band,
    }
}

pub fn statement(report: &FrameReport, interval_ms: u64) -> String {
    if report.dark_samples == 0 {
        return format!(
            "no dark samples observed in {} samples at a {} ms cadence; {SAMPLER_NOTE}",
            report.sample_count, interval_ms
        );
    }
    let runs: Vec<String> = report
        .dark_runs
        .iter()
        .map(|run| {
            format!(
                "{}..{} ms over {} samples",
                run.start_ns / 1_000_000,
                run.end_ns / 1_000_000,
                run.samples
            )
        })
        .collect();
    format!(
        "{} dark samples in {} dark runs at a {} ms cadence; longest resolved dark gap {:.1} ms; every dark boundary is known only to within one sampling period and {SAMPLER_NOTE}; runs: {}",
        report.dark_samples,
        report.dark_runs.len(),
        interval_ms,
        report.longest_dark_gap_ns as f64 / 1_000_000.0,
        if runs.is_empty() {
            "none".to_string()
        } else {
            runs.join(", ")
        }
    )
}

pub fn evidence_metrics(report: &FrameReport, interval_ms: u64, source: &str) -> Vec<Metric> {
    let mut metrics = Vec::new();
    metrics.push(Metric {
        name: "frame-sample-count".to_string(),
        value: report.sample_count as f64,
        unit: "samples".to_string(),
        method: format!(
            "root window samples on a commanded {} ms cadence",
            interval_ms
        ),
        uncertainty: None,
    });
    metrics.push(Metric {
        name: "frame-sampling-period".to_string(),
        value: report.period_mean_ns as f64 / 1_000_000.0,
        unit: "ms".to_string(),
        method: "mean monotonic nanosecond delta between consecutive samples".to_string(),
        uncertainty: Some(report.jitter_ns() as f64 / 2_000_000.0),
    });
    metrics.push(Metric {
        name: "frame-sampling-jitter".to_string(),
        value: report.jitter_ns() as f64 / 1_000_000.0,
        unit: "ms".to_string(),
        method: "difference between the slowest and the fastest observed sampling period"
            .to_string(),
        uncertainty: None,
    });
    metrics.push(Metric {
        name: "frame-dark-runs".to_string(),
        value: report.dark_runs.len() as f64,
        unit: "runs".to_string(),
        method: "count of consecutive runs of dark samples".to_string(),
        uncertainty: None,
    });
    metrics.push(Metric {
        name: "frame-longest-dark-gap".to_string(),
        value: report.longest_dark_gap_ns as f64 / 1_000_000.0,
        unit: "ms".to_string(),
        method: "time from the first to the last dark sample of the longest dark run; a sparse sampler cannot resolve gaps shorter than one period".to_string(),
        uncertainty: Some(report.period_mean_ns as f64 / 1_000_000.0),
    });
    metrics.push(Metric {
        name: "frame-dark-samples".to_string(),
        value: report.dark_samples as f64,
        unit: "samples".to_string(),
        method: format!("mean BT.709 luminance of a bounded downscaled {source} image"),
        uncertainty: None,
    });
    metrics.push(Metric {
        name: "frame-transitions".to_string(),
        value: report.transitions.len() as f64,
        unit: "transitions".to_string(),
        method:
            "count of classification changes between consecutive samples with monotonic timestamps"
                .to_string(),
        uncertainty: None,
    });
    metrics
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteOrder {
    Little,
    Big,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Channel {
    pub shift: u32,
    pub bits: u32,
}

impl Channel {
    pub fn from_mask(mask: u32) -> Channel {
        if mask == 0 {
            return Channel { shift: 0, bits: 0 };
        }
        let shift = mask.trailing_zeros();
        let bits = 32 - mask.leading_zeros() - shift;
        Channel { shift, bits }
    }

    fn mask_value(self) -> u64 {
        if self.bits == 0 || self.bits >= 64 {
            0
        } else {
            (1u64 << self.bits) - 1
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageLayout {
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub bits_per_pixel: u32,
    pub byte_order: ByteOrder,
    pub red: Channel,
    pub green: Channel,
    pub blue: Channel,
}

fn read_pixel(bytes: &[u8], order: ByteOrder) -> u64 {
    let mut value = 0u64;
    match order {
        ByteOrder::Little => {
            for (index, byte) in bytes.iter().enumerate() {
                value |= u64::from(*byte) << (8 * index);
            }
        }
        ByteOrder::Big => {
            for byte in bytes {
                value = (value << 8) | u64::from(*byte);
            }
        }
    }
    value
}

fn channel_value(pixel: u64, channel: Channel) -> f64 {
    let mask = channel.mask_value();
    if mask == 0 {
        return 0.0;
    }
    let raw = (pixel >> channel.shift) & mask;
    raw as f64 / mask as f64
}

fn pixel_luminance(pixel: u64, layout: &ImageLayout) -> f64 {
    let red = channel_value(pixel, layout.red);
    let green = channel_value(pixel, layout.green);
    let blue = channel_value(pixel, layout.blue);
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

pub fn mean_luminance(data: &[u8], layout: ImageLayout, target_pixels: usize) -> Option<f64> {
    if layout.bits_per_pixel == 0
        || !layout.bits_per_pixel.is_multiple_of(8)
        || layout.bits_per_pixel > 64
    {
        return None;
    }
    let bytes_per_pixel = (layout.bits_per_pixel / 8) as usize;
    if layout.width == 0 || layout.height == 0 {
        return None;
    }
    for channel in [layout.red, layout.green, layout.blue] {
        if channel.bits > 56 {
            return None;
        }
    }
    let stride = layout
        .stride_bytes
        .max(layout.width * bytes_per_pixel as u32) as usize;
    let needed = (layout.height as usize - 1) * stride + layout.width as usize * bytes_per_pixel;
    if data.len() < needed {
        return None;
    }
    let target = target_pixels.max(1);
    let mut scale = 1usize;
    while scale < layout.width as usize
        && scale < layout.height as usize
        && (layout.width as usize / scale) * (layout.height as usize / scale) > target
    {
        scale += 1;
    }
    let cells_x = (layout.width as usize / scale).max(1);
    let cells_y = (layout.height as usize / scale).max(1);
    let mut cells = Vec::with_capacity(cells_x * cells_y);
    for cell_y in 0..cells_y {
        let y_start = cell_y * layout.height as usize / cells_y;
        let y_end = (cell_y + 1) * layout.height as usize / cells_y;
        for cell_x in 0..cells_x {
            let x_start = cell_x * layout.width as usize / cells_x;
            let x_end = (cell_x + 1) * layout.width as usize / cells_x;
            let mut sum = 0.0f64;
            let mut count = 0u64;
            for y in y_start..y_end {
                for x in x_start..x_end {
                    let offset = y * stride + x * bytes_per_pixel;
                    let pixel =
                        read_pixel(&data[offset..offset + bytes_per_pixel], layout.byte_order);
                    sum += pixel_luminance(pixel, &layout);
                    count += 1;
                }
            }
            cells.push(sum / count as f64);
        }
    }
    if cells.is_empty() {
        return None;
    }
    Some(cells.iter().sum::<f64>() / cells.len() as f64)
}

pub struct FrameSampler {
    connection: RustConnection,
    drawable: u32,
    origin: Instant,
    width: u16,
    height: u16,
    depth: u8,
    bits_per_pixel: u32,
    layout: ImageLayout,
}

fn channels_for_screen(
    allowed_depths: &[x11rb::protocol::xproto::Depth],
    visual_id: u32,
) -> (Channel, Channel, Channel) {
    for depth in allowed_depths {
        for visual in &depth.visuals {
            if visual.visual_id == visual_id {
                return (
                    Channel::from_mask(visual.red_mask),
                    Channel::from_mask(visual.green_mask),
                    Channel::from_mask(visual.blue_mask),
                );
            }
        }
    }
    (
        Channel { shift: 16, bits: 8 },
        Channel { shift: 8, bits: 8 },
        Channel { shift: 0, bits: 8 },
    )
}

fn bits_per_pixel_for_depth(depth: u8) -> Option<u32> {
    match depth {
        24 | 32 => Some(32),
        15 | 16 => Some(16),
        8 => Some(8),
        _ => None,
    }
}

impl FrameSampler {
    pub fn connect_root(display: Option<&str>) -> Result<FrameSampler, FrameError> {
        Self::connect(DrawableRequest::Root, display)
    }

    pub fn connect_window(display: Option<&str>, window: u32) -> Result<FrameSampler, FrameError> {
        Self::connect(DrawableRequest::Window(window), display)
    }

    fn connect(
        request: DrawableRequest,
        display: Option<&str>,
    ) -> Result<FrameSampler, FrameError> {
        let (connection, screen_index) = RustConnection::connect(display)
            .map_err(|error| FrameError::Connection(error.to_string()))?;
        let setup = connection.setup();
        let screen = setup.roots.get(screen_index).ok_or_else(|| {
            FrameError::Protocol("the requested screen does not exist".to_string())
        })?;
        let byte_order = match setup.image_byte_order {
            ImageOrder::LSB_FIRST => ByteOrder::Little,
            ImageOrder::MSB_FIRST => ByteOrder::Big,
            other => {
                return Err(FrameError::Protocol(format!(
                    "unsupported image byte order {other:?}"
                )));
            }
        };
        let (drawable, width, height, depth, visual_id) = match request {
            DrawableRequest::Root => (
                screen.root,
                screen.width_in_pixels,
                screen.height_in_pixels,
                screen.root_depth,
                screen.root_visual,
            ),
            DrawableRequest::Window(window) => {
                let geometry = connection
                    .get_geometry(window)
                    .map_err(|error| FrameError::Protocol(error.to_string()))?
                    .reply()
                    .map_err(|error| FrameError::Protocol(error.to_string()))?;
                let attributes = connection
                    .get_window_attributes(window)
                    .map_err(|error| FrameError::Protocol(error.to_string()))?
                    .reply()
                    .map_err(|error| FrameError::Protocol(error.to_string()))?;
                (
                    window,
                    geometry.width,
                    geometry.height,
                    geometry.depth,
                    attributes.visual,
                )
            }
        };
        let bits_per_pixel = bits_per_pixel_for_depth(depth).ok_or(FrameError::Layout { depth })?;
        let (red, green, blue) = channels_for_screen(&screen.allowed_depths, visual_id);
        let bytes_per_pixel = (bits_per_pixel / 8) as usize;
        let unpadded = width as usize * bytes_per_pixel;
        let padded = unpadded.div_ceil(4) * 4;
        let layout = ImageLayout {
            width: u32::from(width),
            height: u32::from(height),
            stride_bytes: padded as u32,
            bits_per_pixel,
            byte_order,
            red,
            green,
            blue,
        };
        Ok(FrameSampler {
            connection,
            drawable,
            origin: Instant::now(),
            width,
            height,
            depth,
            bits_per_pixel,
            layout,
        })
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    pub fn depth(&self) -> u8 {
        self.depth
    }

    pub fn bits_per_pixel(&self) -> u32 {
        self.bits_per_pixel
    }

    pub fn capture(&self) -> Result<FrameSample, FrameError> {
        let cookie = self
            .connection
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.drawable,
                0,
                0,
                self.width,
                self.height,
                !0u32,
            )
            .map_err(|error| FrameError::Protocol(error.to_string()))?;
        let reply = cookie
            .reply()
            .map_err(|error| FrameError::Protocol(error.to_string()))?;
        let bytes_per_pixel = (self.bits_per_pixel / 8) as usize;
        let unpadded = self.width as usize * bytes_per_pixel;
        let padded = unpadded.div_ceil(4) * 4;
        let mut layout = self.layout;
        layout.stride_bytes = if reply.data.len() >= self.height as usize * padded {
            padded as u32
        } else {
            unpadded as u32
        };
        let brightness = mean_luminance(&reply.data, layout, TARGET_LUMINANCE_PIXELS).ok_or(
            FrameError::Protocol("the captured image does not match its layout".to_string()),
        )?;
        Ok(FrameSample {
            timestamp_ns: self.origin.elapsed().as_nanos() as u64,
            brightness,
        })
    }

    pub fn run_bounded(
        &self,
        stop: &AtomicBool,
        interval: Duration,
        max_duration: Duration,
    ) -> Vec<FrameSample> {
        let started = Instant::now();
        let mut samples = Vec::new();
        while let Ok(sample) = self.capture() {
            samples.push(sample);
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= max_duration {
                break;
            }
            thread::sleep(interval.min(max_duration - elapsed));
        }
        samples
    }
}

enum DrawableRequest {
    Root,
    Window(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameOptions {
    pub out: PathBuf,
    pub resolution: (u32, u32),
    pub interval: Duration,
    pub expect_dark: bool,
    pub bright_seconds: u64,
    pub dark_seconds: u64,
    pub tail_seconds: u64,
    pub dark_threshold: f64,
    pub mixed_band: f64,
}

impl Default for FrameOptions {
    fn default() -> Self {
        FrameOptions {
            out: PathBuf::new(),
            resolution: (1366, 768),
            interval: Duration::from_millis(DEFAULT_INTERVAL_MS),
            expect_dark: false,
            bright_seconds: DEFAULT_BRIGHT_SECONDS,
            dark_seconds: DEFAULT_DARK_SECONDS,
            tail_seconds: DEFAULT_TAIL_SECONDS,
            dark_threshold: DEFAULT_DARK_THRESHOLD,
            mixed_band: DEFAULT_MIXED_BAND,
        }
    }
}

fn result(
    id: &str,
    status: Status,
    outcome: Outcome,
    detail: String,
    duration_ms: u64,
) -> ResultEntry {
    ResultEntry {
        id: id.to_string(),
        status,
        outcome,
        detail,
        duration_ms,
    }
}

fn kill_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_demo(
    demo_binary: &Path,
    arguments: &[String],
    display: &str,
    out: &Path,
    stem: &str,
) -> Result<Child, String> {
    let stdout_file = fs::File::create(out.join(format!("{stem}-stdout.log")))
        .map_err(|error| format!("cannot create stdout log: {error}"))?;
    let stderr_file = fs::File::create(out.join(format!("{stem}-stderr.log")))
        .map_err(|error| format!("cannot create stderr log: {error}"))?;
    SystemCommand::new(demo_binary)
        .args(arguments)
        .env("DISPLAY", display)
        .stdout(stdout_file)
        .stderr(stderr_file)
        .spawn()
        .map_err(|error| format!("cannot start satuk-demo: {error}"))
}

fn has_map_event(path: &Path) -> bool {
    fs::read_to_string(path)
        .map(|text| {
            text.lines().any(|line| {
                serde_json::from_str::<serde_json::Value>(line)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("event")
                            .and_then(|event| event.as_str())
                            .map(str::to_string)
                    })
                    .as_deref()
                    == Some("map")
            })
        })
        .unwrap_or(false)
}

fn wait_for_map(path: &Path) -> bool {
    let deadline = Instant::now() + MAP_WAIT;
    loop {
        if has_map_event(path) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn wait_for_exit(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_child(child);
                    return false;
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => return false,
        }
    }
}

pub fn run_frame_x11(options: &FrameOptions) -> Result<ScenarioSummary, String> {
    let started = Instant::now();
    fs::create_dir_all(&options.out)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    let lock_path = std::env::temp_dir().join("satuk-qa-nested-tests.lock");
    let lock = crate::nested::HarnessLock::acquire(&lock_path, LOCK_WAIT);
    let Some(lock) = lock else {
        return Err(format!(
            "the harness lock stayed busy for {} s",
            LOCK_WAIT.as_secs()
        ));
    };
    let server = NestedServer::start(options.resolution.0, options.resolution.1)
        .map_err(|error| format!("cannot start nested Xvfb: {error}"))?;
    let display = server.display_string();
    let demo_binary = scenario::demo_binary_path();
    let bright_size = format!("{}x{}", options.resolution.0, options.resolution.1);
    let white_seconds = options.bright_seconds + options.dark_seconds + options.tail_seconds + 60;
    let bright_arguments = vec![
        "x11".to_string(),
        "--bright".to_string(),
        "--color".to_string(),
        "white".to_string(),
        "--seconds".to_string(),
        white_seconds.to_string(),
        "--log".to_string(),
        options
            .out
            .join("bright-events.jsonl")
            .to_string_lossy()
            .to_string(),
        "--title".to_string(),
        "Satuk bright reference".to_string(),
        "--size".to_string(),
        bright_size,
    ];
    let mut white = match spawn_demo(
        &demo_binary,
        &bright_arguments,
        &display,
        &options.out,
        "bright",
    ) {
        Ok(child) => child,
        Err(message) => {
            let _ = server.stop();
            return Err(format!("cannot start the bright demo client: {message}"));
        }
    };
    let bright_events = options.out.join("bright-events.jsonl");
    let mut results: Vec<ResultEntry> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    if !wait_for_map(&bright_events) {
        kill_child(&mut white);
        let _ = server.stop();
        drop(lock);
        results.push(result(
            "frame-bright-window",
            Status::Fail,
            Outcome::Measured,
            format!(
                "the bright demo window did not map within {} s on display {display}",
                MAP_WAIT.as_secs()
            ),
            started.elapsed().as_millis() as u64,
        ));
        return finish_frame(options, results, Vec::new(), Vec::new(), notes);
    }
    let sampler = match FrameSampler::connect_root(Some(&display)) {
        Ok(sampler) => Arc::new(sampler),
        Err(error) => {
            kill_child(&mut white);
            let _ = server.stop();
            drop(lock);
            results.push(result(
                "frame-bright-window",
                Status::Pass,
                Outcome::Measured,
                format!("the bright demo window mapped on display {display}"),
                started.elapsed().as_millis() as u64,
            ));
            results.push(result(
                "frame-sampler",
                Status::Fail,
                Outcome::Measured,
                format!("cannot sample the root window: {error}"),
                started.elapsed().as_millis() as u64,
            ));
            return finish_frame(options, results, Vec::new(), Vec::new(), notes);
        }
    };
    results.push(result(
        "frame-bright-window",
        Status::Pass,
        Outcome::Measured,
        format!("the bright demo window mapped on display {display}"),
        started.elapsed().as_millis() as u64,
    ));
    results.push(result(
        "frame-sampler",
        Status::Pass,
        Outcome::Measured,
        format!(
            "the root window was sampled as {}x{} at depth {} with {} bits per pixel",
            sampler.width(),
            sampler.height(),
            sampler.depth(),
            sampler.bits_per_pixel()
        ),
        started.elapsed().as_millis() as u64,
    ));

    let interval = options.interval;
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker_sampler = Arc::clone(&sampler);
    let sample_budget = Duration::from_secs(
        options.bright_seconds + options.dark_seconds + options.tail_seconds + 20,
    );
    let worker =
        thread::spawn(move || worker_sampler.run_bounded(&worker_stop, interval, sample_budget));

    let bright_sample = sampler.capture();
    thread::sleep(Duration::from_secs(options.bright_seconds));

    let dark_width = (options.resolution.0 * 7 / 8).max(80);
    let dark_height = (options.resolution.1 * 7 / 8).max(60);
    let dark_arguments = vec![
        "x11".to_string(),
        "--color".to_string(),
        "black".to_string(),
        "--seconds".to_string(),
        options.dark_seconds.to_string(),
        "--log".to_string(),
        options
            .out
            .join("dark-events.jsonl")
            .to_string_lossy()
            .to_string(),
        "--title".to_string(),
        "Satuk dark gap".to_string(),
        "--size".to_string(),
        format!("{dark_width}x{dark_height}"),
    ];
    let mut black = match spawn_demo(
        &demo_binary,
        &dark_arguments,
        &display,
        &options.out,
        "dark",
    ) {
        Ok(child) => child,
        Err(message) => {
            stop.store(true, Ordering::Relaxed);
            let _ = worker.join();
            kill_child(&mut white);
            let _ = server.stop();
            drop(lock);
            results.push(result(
                "frame-dark-run",
                Status::Fail,
                Outcome::Measured,
                format!("cannot start the dark demo window: {message}"),
                started.elapsed().as_millis() as u64,
            ));
            return finish_frame(options, results, Vec::new(), Vec::new(), notes);
        }
    };
    let dark_events = options.out.join("dark-events.jsonl");
    let dark_mapped = wait_for_map(&dark_events);
    let dark_sample = if dark_mapped {
        thread::sleep(Duration::from_millis(options.dark_seconds * 500));
        sampler.capture().ok()
    } else {
        None
    };
    let black_exited = wait_for_exit(&mut black, EXIT_WAIT);
    thread::sleep(Duration::from_secs(options.tail_seconds));
    let tail_sample = sampler.capture();

    stop.store(true, Ordering::Relaxed);
    let samples = worker.join().unwrap_or_default();
    kill_child(&mut white);
    let _ = server.stop();
    drop(lock);

    let mut metrics: Vec<Metric> = Vec::new();
    let report = analyze(&samples, options.dark_threshold, options.mixed_band);
    let interval_ms = options.interval.as_millis() as u64;
    let source = format!("root window of display {display}");

    let bright_reference = bright_sample
        .as_ref()
        .map(|sample| sample.brightness)
        .unwrap_or(0.0);
    let bright_ok = bright_reference > options.dark_threshold + options.mixed_band;
    results.push(result(
        "frame-bright-reference",
        if bright_ok {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        format!(
            "one direct sample of the bright reference read brightness {bright_reference:.3} against the dark threshold {}",
            options.dark_threshold
        ),
        started.elapsed().as_millis() as u64,
    ));
    metrics.push(Metric {
        name: "frame-brightness-reference".to_string(),
        value: bright_reference,
        unit: "luminance".to_string(),
        method: format!("one direct {source} capture during the bright phase"),
        uncertainty: None,
    });

    let expected_dark_ns = options.dark_seconds * 1_000_000_000;
    let dark_ok = if !dark_mapped {
        false
    } else if options.expect_dark {
        report.dark_samples >= 1
    } else {
        report.dark_runs.len() == 1
            && report.dark_runs[0].duration_ns() >= expected_dark_ns / 2
            && report.dark_runs[0].duration_ns() <= expected_dark_ns * 2
    };
    let dark_detail = if !dark_mapped {
        format!(
            "the dark demo window did not map within {} s, so no controlled dark interval was created",
            MAP_WAIT.as_secs()
        )
    } else if options.expect_dark {
        format!(
            "expect-dark mode: {} dark samples appeared against the commanded {} s dark interval; {}",
            report.dark_samples,
            options.dark_seconds,
            statement(&report, interval_ms)
        )
    } else {
        format!(
            "{} dark runs against the commanded {} s dark interval; {}",
            report.dark_runs.len(),
            options.dark_seconds,
            statement(&report, interval_ms)
        )
    };
    results.push(result(
        "frame-dark-run",
        if dark_ok { Status::Pass } else { Status::Fail },
        Outcome::Measured,
        dark_detail,
        started.elapsed().as_millis() as u64,
    ));

    let dark_trigger = dark_sample
        .as_ref()
        .map(|sample| sample.brightness)
        .unwrap_or(1.0);
    let trigger_ok = dark_mapped && dark_trigger < options.dark_threshold - options.mixed_band;
    results.push(result(
        "frame-dark-trigger",
        if trigger_ok {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        if dark_mapped {
            format!(
                "one direct sample during the commanded dark interval read brightness {dark_trigger:.3}"
            )
        } else {
            "the dark window never mapped, so no direct dark sample could be taken".to_string()
        },
        started.elapsed().as_millis() as u64,
    ));
    metrics.push(Metric {
        name: "frame-brightness-dark-trigger".to_string(),
        value: dark_trigger,
        unit: "luminance".to_string(),
        method: format!("one direct {source} capture during the commanded dark interval"),
        uncertainty: None,
    });

    let tail_value = tail_sample
        .as_ref()
        .map(|sample| sample.brightness)
        .unwrap_or(0.0);
    let after_dark: Vec<&FrameSample> = report
        .dark_runs
        .last()
        .map(|run| {
            samples
                .iter()
                .filter(|sample| sample.timestamp_ns > run.end_ns)
                .collect()
        })
        .unwrap_or_default();
    let recovery_clean = after_dark.iter().all(|sample| {
        sample.class(options.dark_threshold, options.mixed_band) != BrightnessClass::Dark
    });
    let recovery_ok = tail_value > options.dark_threshold + options.mixed_band && recovery_clean;
    results.push(result(
        "frame-recovery",
        if recovery_ok {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        format!(
            "one direct sample after the dark window exited read brightness {tail_value:.3} and {} of the {} samples after the last dark run are dark",
            after_dark
                .iter()
                .filter(|sample| sample.class(options.dark_threshold, options.mixed_band) == BrightnessClass::Dark)
                .count(),
            after_dark.len()
        ),
        started.elapsed().as_millis() as u64,
    ));

    let window_ns =
        (options.bright_seconds + options.dark_seconds + options.tail_seconds) * 1_000_000_000;
    let coverage_ok = report.sample_count >= MIN_SAMPLES && report.observation_ns >= window_ns / 2;
    results.push(result(
        "frame-coverage",
        if coverage_ok {
            Status::Pass
        } else {
            Status::Fail
        },
        Outcome::Measured,
        format!(
            "{} samples over {:.1} ms of observation against a commanded window of {} ms at a {} ms cadence",
            report.sample_count,
            report.observation_ns as f64 / 1_000_000.0,
            window_ns / 1_000_000,
            interval_ms
        ),
        started.elapsed().as_millis() as u64,
    ));

    metrics.extend(evidence_metrics(&report, interval_ms, &source));
    let black_exit_note = if black_exited {
        "the dark demo window exited by itself".to_string()
    } else {
        "the dark demo window had to be killed at the bounded deadline".to_string()
    };
    notes.push(format!(
        "sampling interval {} ms, dark threshold {}, mixed band {}",
        interval_ms, options.dark_threshold, options.mixed_band
    ));
    notes.push(format!(
        "the commanded dark interval of {} s was produced by a black demo window drawn over a white one on display {display}; {black_exit_note}",
        options.dark_seconds
    ));
    notes.push(statement(&report, interval_ms));
    notes.push(SAMPLER_NOTE.to_string());
    if options.expect_dark {
        notes.push(
            "expect-dark mode asserts only that dark samples appear, proving the sampler is not blind".to_string(),
        );
    }

    let mut artifacts = Vec::new();
    for (name, proves) in [
        (
            "bright-events.jsonl",
            "JSON Lines event log of the bright reference window",
        ),
        (
            "dark-events.jsonl",
            "JSON Lines event log of the dark gap window",
        ),
        (
            "bright-stdout.log",
            "Captured standard output of the bright demo client",
        ),
        (
            "bright-stderr.log",
            "Captured standard error of the bright demo client",
        ),
        (
            "dark-stdout.log",
            "Captured standard output of the dark demo client",
        ),
        (
            "dark-stderr.log",
            "Captured standard error of the dark demo client",
        ),
    ] {
        if let Some(entry) = artifact_for_file(&options.out, name, ArtifactKind::Log, proves) {
            artifacts.push(entry);
        }
    }
    finish_frame(options, results, metrics, artifacts, notes)
}

fn scan_frame_corpus(out: &Path, document: &Evidence) -> String {
    let mut corpus = String::new();
    corpus.push_str(&document.reproduction);
    corpus.push('\n');
    for note in &document.notes {
        corpus.push_str(note);
        corpus.push('\n');
    }
    for entry in &document.results {
        corpus.push_str(&entry.detail);
        corpus.push('\n');
    }
    for metric in &document.metrics {
        corpus.push_str(&metric.name);
        corpus.push('\n');
        corpus.push_str(&metric.method);
        corpus.push('\n');
    }
    for name in [
        "bright-events.jsonl",
        "dark-events.jsonl",
        "bright-stdout.log",
        "bright-stderr.log",
        "dark-stdout.log",
        "dark-stderr.log",
    ] {
        if let Ok(text) = fs::read_to_string(out.join(name)) {
            corpus.push_str(&text);
            corpus.push('\n');
        }
    }
    let findings = redact::scan_text(&corpus, evidence::local_hostname().as_deref());
    if findings.is_empty() {
        String::new()
    } else {
        let mut labels: Vec<&str> = findings
            .iter()
            .map(|finding| finding.kind.label())
            .collect();
        labels.sort();
        labels.dedup();
        labels.join(", ")
    }
}

fn finish_frame(
    options: &FrameOptions,
    results: Vec<ResultEntry>,
    metrics: Vec<Metric>,
    artifacts: Vec<Artifact>,
    notes: Vec<String>,
) -> Result<ScenarioSummary, String> {
    let expect_dark_suffix = if options.expect_dark {
        " --expect-dark".to_string()
    } else {
        String::new()
    };
    let reproduction = format!(
        "satuk-qa scenario frame-x11 --out <dir> --resolution {}x{} --interval-ms {}{expect_dark_suffix}",
        options.resolution.0,
        options.resolution.1,
        options.interval.as_millis(),
    );
    let seconds = evidence::now_unix_seconds();
    let mut document = Evidence {
        version: evidence::SCHEMA_VERSION,
        run: Run {
            run_id: format!("{SCENARIO_ID}-{}", evidence::compact_utc(seconds)),
            utc: evidence::format_utc(seconds),
            scenario: SCENARIO_ID.to_string(),
            tier: Tier::Nested,
            revision: evidence::source_revision(),
            lockfile_sha256: evidence::lockfile_digest(Path::new("Cargo.lock")),
            profile: evidence::build_profile(),
            locale: catalog::active_locale(),
        },
        environment: evidence::detect_environment(
            format!("{}x{}", options.resolution.0, options.resolution.1),
            None,
            None,
            SessionType::X11,
            GraphicsMode::Software,
        ),
        results,
        metrics,
        artifacts,
        reproduction,
        notes,
    };
    let findings_label = scan_frame_corpus(&options.out, &document);
    if findings_label.is_empty() {
        document.results.push(result(
            "evidence-redaction",
            Status::Pass,
            Outcome::Measured,
            "no secret patterns found in scenario details, notes or captured logs".to_string(),
            0,
        ));
    } else {
        document.results.push(result(
            "evidence-redaction",
            Status::Fail,
            Outcome::Measured,
            format!("redaction findings: {findings_label}"),
            0,
        ));
    }
    let evidence_path = options.out.join("evidence.json");
    let text = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("cannot serialize evidence: {error}"))?;
    fs::write(&evidence_path, text).map_err(|error| format!("cannot write evidence: {error}"))?;
    write_checksums(&options.out)?;
    let passed = document
        .results
        .iter()
        .filter(|entry| entry.status == Status::Pass)
        .count();
    let total = document.results.len();
    Ok(ScenarioSummary {
        evidence_path,
        passed,
        total,
        exit_code: if passed == total { 0 } else { 1 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const THRESHOLD: f64 = DEFAULT_DARK_THRESHOLD;
    const BAND: f64 = DEFAULT_MIXED_BAND;

    fn sample_ms(milliseconds: u64, brightness: f64) -> FrameSample {
        FrameSample {
            timestamp_ns: milliseconds * 1_000_000,
            brightness,
        }
    }

    #[test]
    fn classification_uses_threshold_and_band() {
        assert_eq!(classify(1.0, THRESHOLD, BAND), BrightnessClass::Bright);
        assert_eq!(classify(0.9, THRESHOLD, BAND), BrightnessClass::Bright);
        assert_eq!(classify(0.0, THRESHOLD, BAND), BrightnessClass::Dark);
        assert_eq!(classify(0.2, THRESHOLD, BAND), BrightnessClass::Dark);
        assert_eq!(classify(0.5, THRESHOLD, BAND), BrightnessClass::Mixed);
        assert_eq!(classify(0.4, THRESHOLD, BAND), BrightnessClass::Mixed);
        assert_eq!(classify(0.6, THRESHOLD, BAND), BrightnessClass::Mixed);
    }

    #[test]
    fn all_bright_window_reports_no_dark_samples() {
        let samples: Vec<FrameSample> = (0..20).map(|index| sample_ms(index * 100, 1.0)).collect();
        let report = analyze(&samples, THRESHOLD, BAND);
        assert_eq!(report.sample_count, 20);
        assert_eq!(report.bright_samples, 20);
        assert_eq!(report.dark_samples, 0);
        assert_eq!(report.mixed_samples, 0);
        assert!(report.dark_runs.is_empty());
        assert_eq!(report.longest_dark_gap_ns, 0);
        assert!(report.transitions.is_empty());
        assert_eq!(report.period_mean_ns, 100_000_000);
        assert_eq!(report.jitter_ns(), 0);
        assert_eq!(report.observation_ns, 1_900_000_000);
        let text = statement(&report, 100);
        assert!(text.starts_with("no dark samples observed"));
        assert!(!text.contains("observed zero dark time"));
        assert!(text.contains(SAMPLER_NOTE));
    }

    #[test]
    fn one_missed_frame_forms_a_single_zero_length_run() {
        let mut samples: Vec<FrameSample> =
            (0..5).map(|index| sample_ms(index * 100, 1.0)).collect();
        samples.push(sample_ms(500, 0.0));
        for index in 6..11 {
            samples.push(sample_ms(index * 100, 1.0));
        }
        let report = analyze(&samples, THRESHOLD, BAND);
        assert_eq!(report.dark_samples, 1);
        assert_eq!(report.dark_runs.len(), 1);
        let run = report.dark_runs[0];
        assert_eq!(run.samples, 1);
        assert_eq!(run.duration_ns(), 0);
        assert_eq!(report.longest_dark_gap_ns, 0);
        assert_eq!(report.transitions.len(), 2);
        assert_eq!(report.transitions[0].from, BrightnessClass::Bright);
        assert_eq!(report.transitions[0].to, BrightnessClass::Dark);
        assert_eq!(report.transitions[0].timestamp_ns, 500_000_000);
        assert_eq!(report.transitions[1].to, BrightnessClass::Bright);
        let text = statement(&report, 100);
        assert!(text.contains("1 dark samples in 1 dark runs"));
        assert!(text.contains("shorter than one period") || text.contains(SAMPLER_NOTE));
    }

    #[test]
    fn alternating_samples_make_many_runs() {
        let brightness = [1.0, 0.0, 1.0, 0.0, 1.0];
        let samples: Vec<FrameSample> = brightness
            .iter()
            .enumerate()
            .map(|(index, value)| sample_ms(index as u64 * 100, *value))
            .collect();
        let report = analyze(&samples, THRESHOLD, BAND);
        assert_eq!(report.dark_samples, 2);
        assert_eq!(report.dark_runs.len(), 2);
        assert_eq!(report.longest_dark_gap_ns, 0);
        assert_eq!(report.transitions.len(), 4);
    }

    #[test]
    fn mixed_samples_split_dark_runs() {
        let brightness = [0.0, 0.5, 0.0];
        let samples: Vec<FrameSample> = brightness
            .iter()
            .enumerate()
            .map(|(index, value)| sample_ms(index as u64 * 100, *value))
            .collect();
        let report = analyze(&samples, THRESHOLD, BAND);
        assert_eq!(report.dark_runs.len(), 2);
        assert_eq!(report.mixed_samples, 1);
        assert_eq!(report.transitions.len(), 2);
    }

    #[test]
    fn a_sampling_stall_shows_up_as_jitter() {
        let timestamps_ms = [0, 100, 200, 300, 1300, 1400];
        let samples: Vec<FrameSample> = timestamps_ms
            .iter()
            .map(|value| sample_ms(*value, 1.0))
            .collect();
        let report = analyze(&samples, THRESHOLD, BAND);
        assert_eq!(report.period_min_ns, 100_000_000);
        assert_eq!(report.period_max_ns, 1_000_000_000);
        assert_eq!(report.jitter_ns(), 900_000_000);
        assert!(report.period_mean_ns > 100_000_000);
    }

    fn zimage(
        width: u32,
        height: u32,
        order: ByteOrder,
        bits_per_pixel: u32,
        painter: impl Fn(u32, u32) -> (u8, u8, u8),
    ) -> (Vec<u8>, ImageLayout) {
        let bytes_per_pixel = (bits_per_pixel / 8) as usize;
        let unpadded = width as usize * bytes_per_pixel;
        let stride = unpadded.div_ceil(4) * 4;
        let mut data = vec![0u8; stride * height as usize];
        for y in 0..height {
            for x in 0..width {
                let (red, green, blue) = painter(x, y);
                let offset = y as usize * stride + x as usize * bytes_per_pixel;
                let bytes: [u8; 4] = match (order, bytes_per_pixel) {
                    (ByteOrder::Little, _) => [blue, green, red, 0],
                    (ByteOrder::Big, 3) => [red, green, blue, 0],
                    (ByteOrder::Big, _) => [0, red, green, blue],
                };
                data[offset..offset + bytes_per_pixel].copy_from_slice(&bytes[..bytes_per_pixel]);
            }
        }
        let layout = ImageLayout {
            width,
            height,
            stride_bytes: stride as u32,
            bits_per_pixel,
            byte_order: order,
            red: Channel { shift: 16, bits: 8 },
            green: Channel { shift: 8, bits: 8 },
            blue: Channel { shift: 0, bits: 8 },
        };
        (data, layout)
    }

    #[test]
    fn mean_luminance_reads_truecolor_bytes_in_both_byte_orders() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let (white, layout) = zimage(8, 8, order, 32, |_, _| (255, 255, 255));
            let value = mean_luminance(&white, layout, TARGET_LUMINANCE_PIXELS).expect("white");
            assert!((value - 1.0).abs() < 1e-9, "{order:?} -> {value}");
            let (black, layout) = zimage(8, 8, order, 32, |_, _| (0, 0, 0));
            let value = mean_luminance(&black, layout, TARGET_LUMINANCE_PIXELS).expect("black");
            assert!(value.abs() < 1e-9, "{order:?} -> {value}");
            let (mixed, layout) = zimage(8, 8, order, 32, |x, _| {
                if x < 4 { (255, 255, 255) } else { (0, 0, 0) }
            });
            let value = mean_luminance(&mixed, layout, TARGET_LUMINANCE_PIXELS).expect("mixed");
            assert!((value - 0.5).abs() < 1e-9, "{order:?} -> {value}");
        }
    }

    #[test]
    fn mean_luminance_honors_24_bit_packing() {
        let (data, layout) = zimage(8, 8, ByteOrder::Little, 24, |_, _| (255, 255, 255));
        let value = mean_luminance(&data, layout, TARGET_LUMINANCE_PIXELS).expect("white");
        assert!((value - 1.0).abs() < 1e-9);
        let (dark, layout) = zimage(8, 8, ByteOrder::Little, 24, |_, _| (8, 8, 8));
        let value = mean_luminance(&dark, layout, TARGET_LUMINANCE_PIXELS).expect("dark");
        assert!((value - 8.0 / 255.0).abs() < 1e-9);
    }

    #[test]
    fn weighted_luminance_reflects_channel_weights() {
        let (data, layout) = zimage(4, 4, ByteOrder::Little, 32, |_, _| (0, 0, 255));
        let blue = mean_luminance(&data, layout, TARGET_LUMINANCE_PIXELS).expect("blue");
        let (data, layout) = zimage(4, 4, ByteOrder::Little, 32, |_, _| (0, 255, 0));
        let green = mean_luminance(&data, layout, TARGET_LUMINANCE_PIXELS).expect("green");
        assert!((blue - 0.0722).abs() < 1e-9);
        assert!((green - 0.7152).abs() < 1e-9);
    }

    #[test]
    fn downsampling_bounds_the_cell_count() {
        let (data, layout) = zimage(64, 64, ByteOrder::Little, 32, |_, y| {
            if y < 32 { (255, 255, 255) } else { (0, 0, 0) }
        });
        let value = mean_luminance(&data, layout, 4).expect("half and half");
        assert!((value - 0.5).abs() < 1e-9, "{value}");
    }

    #[test]
    fn broken_images_are_rejected() {
        let (data, layout) = zimage(8, 8, ByteOrder::Little, 32, |_, _| (255, 255, 255));
        assert!(mean_luminance(&data[..10], layout, 64).is_none());
        let mut broken = layout;
        broken.bits_per_pixel = 7;
        assert!(mean_luminance(&data, broken, 64).is_none());
        let mut empty = layout;
        empty.width = 0;
        assert!(mean_luminance(&data, empty, 64).is_none());
        let mut wide = layout;
        wide.red = Channel { shift: 0, bits: 60 };
        assert!(mean_luminance(&data, wide, 64).is_none());
    }

    #[test]
    fn channel_masks_derive_shift_and_width() {
        let channel = Channel::from_mask(0x00ff_0000);
        assert_eq!(channel.shift, 16);
        assert_eq!(channel.bits, 8);
        let absent = Channel::from_mask(0);
        assert_eq!(absent.bits, 0);
        assert_eq!(channel_value(0x0012_3400, channel), 0x12 as f64 / 255.0);
    }

    #[test]
    fn frame_metrics_and_statements_are_redaction_safe() {
        let samples: Vec<FrameSample> = (0..12)
            .map(|index| {
                if index == 7 {
                    sample_ms(index * 100, 0.1)
                } else {
                    sample_ms(index * 100, 1.0)
                }
            })
            .collect();
        let report = analyze(&samples, THRESHOLD, BAND);
        let metrics = evidence_metrics(&report, 100, "root window of display :250");
        let text = serde_json::to_string(&metrics).expect("metrics serialize");
        let everything = format!("{text}\n{}\n", statement(&report, 100));
        let findings = redact::scan_text(&everything, Some("buildhost"));
        assert!(findings.is_empty(), "{findings:?}");
        assert!(serde_json::from_str::<Vec<Metric>>(&text).is_ok());
    }
}
