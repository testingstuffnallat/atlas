//! Debug resource monitor: system/process CPU, memory, GPU, and disk usage.
//!
//! Sampling runs on a background thread (started only while enabled) using OS
//! files and commands only; there are no extra dependencies. The UI thread
//! never runs a command, it only drains finished samples from a channel.
//!
//! Platform sources:
//! - Linux: `/proc/stat`, `/proc/meminfo`, `/proc/self/*`, `df`, and for GPU
//!   `nvidia-smi` or AMD sysfs counters when present.
//! - macOS: `top` (two samples, so CPU is an interval value), `vm_stat`,
//!   `sysctl hw.memsize`, `ps`, `df`, and `ioreg` IOAccelerator statistics.
//! - Windows: one PowerShell invocation per sample using CIM
//!   (`Win32_OperatingSystem`, `Win32_Processor`, `Win32_LogicalDisk`),
//!   `Get-Process`, and `Get-Counter` GPU Engine / GPU Adapter Memory.
//!
//! Anything a platform cannot report stays `None` and is shown as not
//! available; values are never estimated or faked. Process CPU is expressed
//! as a percentage of one core, so a multithreaded process can exceed 100%.

// Some parsers are only used on other platforms; they are unit-tested
// everywhere so a format change is caught on any CI runner.

use eframe::egui;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

/// How often the background thread aims to produce a sample. A slow OS
/// command (for example `top` on macOS or PowerShell on Windows) can make
/// the real interval longer; the next sample then starts immediately.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// One point-in-time reading. `None` means the platform did not provide the
/// value for this sample; see `notes` for the reason where known.
#[derive(Clone, Debug)]
pub(crate) struct ResourceSample {
    /// Whole-system CPU use, 0-100%.
    pub cpu_percent: Option<f32>,
    /// This process's CPU use, as a percentage of one core (can exceed 100).
    pub process_cpu_percent: Option<f32>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    /// Resident/working-set memory of this process.
    pub process_memory_bytes: Option<u64>,
    /// GPU use, 0-100%. With several GPUs this is the busiest one on
    /// Linux/macOS and the capped sum of engines on Windows.
    pub gpu_percent: Option<f32>,
    pub gpu_memory_used_bytes: Option<u64>,
    /// `None` on unified-memory systems (Apple Silicon) even when GPU use
    /// and GPU memory used are known.
    pub gpu_memory_total_bytes: Option<u64>,
    /// Used bytes on the volume containing `disk_path`
    /// (total minus available, so `used + free == total`).
    pub disk_used_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
    /// The app directory whose volume the disk figures describe.
    pub disk_path: PathBuf,
    /// Caveats for this sample, for example why GPU data is missing.
    pub notes: Vec<String>,
    pub sampled_at: Instant,
}

/// Owns the sampler thread and the most recent sample.
///
/// Typical integration: keep one in the app state, call
/// `set_enabled(open, ctx)` when the debug toggle changes, and call
/// `ui(ctx, &mut open)` every frame while it may be shown. `ui` (or
/// `poll`) drains the sampler channel, which is what refreshes `latest`.
pub(crate) struct ResourceMonitor {
    app_dir: PathBuf,
    enabled: bool,
    latest: Option<ResourceSample>,
    receiver: Option<Receiver<ResourceSample>>,
    stop: Option<Arc<AtomicBool>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ResourceMonitor {
    pub(crate) fn new(app_dir: PathBuf) -> Self {
        Self {
            app_dir,
            enabled: false,
            latest: None,
            receiver: None,
            stop: None,
            handle: None,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Start or stop the 1s background sampler. Enabling spawns the thread;
    /// disabling signals it to stop and drops the channel. The thread is
    /// not joined, so disabling never blocks the UI on a slow OS command;
    /// it exits after its current sample (commands have timeouts).
    pub(crate) fn set_enabled(&mut self, enabled: bool, ctx: &egui::Context) {
        if enabled {
            let running = self
                .handle
                .as_ref()
                .is_some_and(|handle| !handle.is_finished());
            if self.enabled && running {
                return;
            }
            self.stop_sampler();
            let stop = Arc::new(AtomicBool::new(false));
            let (sender, receiver) = std::sync::mpsc::channel();
            let app_dir = self.app_dir.clone();
            let thread_stop = Arc::clone(&stop);
            let thread_ctx = ctx.clone();
            let handle = std::thread::Builder::new()
                .name("atlas-resource-monitor".to_owned())
                .spawn(move || sampler_loop(app_dir, thread_stop, sender, thread_ctx));
            match handle {
                Ok(handle) => {
                    self.receiver = Some(receiver);
                    self.stop = Some(stop);
                    self.handle = Some(handle);
                    self.enabled = true;
                }
                Err(_) => {
                    self.enabled = false;
                }
            }
        } else {
            self.stop_sampler();
            self.enabled = false;
            self.latest = None;
        }
    }

    fn stop_sampler(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        // Dropping the receiver also makes the thread's next send fail, and
        // dropping the handle detaches it; see `set_enabled`.
        self.receiver = None;
        self.handle = None;
    }

    /// Drain any finished samples, keeping only the newest. `ui` calls this
    /// itself; call it directly if `latest` is read without showing the UI.
    pub(crate) fn poll(&mut self) {
        if let Some(receiver) = &self.receiver {
            while let Ok(sample) = receiver.try_recv() {
                self.latest = Some(sample);
            }
        }
    }

    /// The most recent sample drained by `poll`/`ui`, if any.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn latest(&self) -> Option<&ResourceSample> {
        self.latest.as_ref()
    }

    /// Floating, movable, resizable "Resource Monitor" window. Does nothing
    /// while `open` is false; the close button writes back through `open`.
    /// Sampling itself is controlled separately by `set_enabled`.
    pub(crate) fn ui(&mut self, ctx: &egui::Context, open: &mut bool) {
        self.poll();
        if !*open {
            return;
        }
        // Keep the "last updated" age ticking even between samples. The
        // sampler thread also requests a repaint for each new sample.
        ctx.request_repaint_after(SAMPLE_INTERVAL);
        let enabled = self.enabled;
        let latest = self.latest.as_ref();
        egui::Window::new("Resource Monitor")
            .open(open)
            .movable(true)
            .resizable(true)
            .collapsible(true)
            .default_size([380.0, 560.0])
            .min_width(300.0)
            .show(ctx, |ui| {
                if !enabled {
                    ui.label("Sampling is disabled.");
                    ui.small("Enable the resource monitor to start sampling.");
                    return;
                }
                let Some(sample) = latest else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Waiting for first sample…");
                    });
                    return;
                };
                sample_ui(ui, sample);
            });
    }
}

impl Drop for ResourceMonitor {
    fn drop(&mut self) {
        self.stop_sampler();
    }
}

fn sample_ui(ui: &mut egui::Ui, sample: &ResourceSample) {
    metric_row(
        ui,
        "System CPU",
        sample.cpu_percent.map(|percent| format!("{percent:.1}%")),
        sample.cpu_percent.map(|percent| percent / 100.0),
        "Sampling…",
    );
    metric_row(
        ui,
        "Process CPU",
        sample
            .process_cpu_percent
            .map(|percent| format!("{percent:.1}% of one core")),
        sample.process_cpu_percent.map(|percent| percent / 100.0),
        "Sampling…",
    );
    ui.separator();
    metric_row(
        ui,
        "Memory",
        match (sample.memory_used_bytes, sample.memory_total_bytes) {
            (Some(used), Some(total)) => Some(format!(
                "{} of {} used",
                format_bytes(used),
                format_bytes(total)
            )),
            (Some(used), None) => Some(format!("{} used", format_bytes(used))),
            _ => None,
        },
        fraction(sample.memory_used_bytes, sample.memory_total_bytes),
        "Not available on this system",
    );
    metric_row(
        ui,
        "Process Memory",
        sample.process_memory_bytes.map(format_bytes),
        fraction(sample.process_memory_bytes, sample.memory_total_bytes),
        "Not available on this system",
    );
    ui.separator();
    if sample.gpu_percent.is_none() && sample.gpu_memory_used_bytes.is_none() {
        metric_row(ui, "GPU", None, None, "Not available on this system");
    } else {
        metric_row(
            ui,
            "GPU",
            sample.gpu_percent.map(|percent| format!("{percent:.1}%")),
            sample.gpu_percent.map(|percent| percent / 100.0),
            "Not available on this system",
        );
        metric_row(
            ui,
            "GPU Memory",
            match (sample.gpu_memory_used_bytes, sample.gpu_memory_total_bytes) {
                (Some(used), Some(total)) => Some(format!(
                    "{} of {} used",
                    format_bytes(used),
                    format_bytes(total)
                )),
                (Some(used), None) => Some(format!("{} used", format_bytes(used))),
                _ => None,
            },
            fraction(sample.gpu_memory_used_bytes, sample.gpu_memory_total_bytes),
            "Not available on this system",
        );
    }
    ui.separator();
    metric_row(
        ui,
        "Disk",
        match (sample.disk_used_bytes, sample.disk_total_bytes) {
            (Some(used), Some(total)) => Some(format!(
                "{} of {} used, {} free",
                format_bytes(used),
                format_bytes(total),
                format_bytes(total.saturating_sub(used))
            )),
            (Some(used), None) => Some(format!("{} used", format_bytes(used))),
            _ => None,
        },
        fraction(sample.disk_used_bytes, sample.disk_total_bytes),
        "Not available on this system",
    );
    ui.add(
        egui::Label::new(
            egui::RichText::new(format!("App folder volume: {}", sample.disk_path.display()))
                .small()
                .weak(),
        )
        .truncate(),
    )
    .on_hover_text(sample.disk_path.display().to_string());
    ui.separator();
    let age = sample.sampled_at.elapsed().as_secs();
    ui.small(if age == 0 {
        "Last updated: just now".to_owned()
    } else {
        format!("Last updated: {age}s ago")
    });
    for note in &sample.notes {
        ui.small(egui::RichText::new(note).weak());
    }
}

/// One labelled metric: label and value on a line, bar underneath when a
/// fraction is known. `missing_text` is shown when there is no value.
fn metric_row(
    ui: &mut egui::Ui,
    label: &str,
    value: Option<String>,
    fraction: Option<f32>,
    missing_text: &str,
) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).strong());
        ui.with_layout(
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| match &value {
                Some(value) => ui.label(value),
                None => ui.label(egui::RichText::new(missing_text).weak()),
            },
        );
    });
    if let Some(fraction) = fraction {
        ui.add(
            egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
                .desired_width(ui.available_width())
                .desired_height(10.0),
        );
    }
    ui.add_space(4.0);
}

fn fraction(used: Option<u64>, total: Option<u64>) -> Option<f32> {
    match (used, total) {
        (Some(used), Some(total)) if total > 0 => Some(used as f32 / total as f32),
        _ => None,
    }
}

/// Human-readable byte count, for example `512 B`, `12.3 MiB`, `1.0 GiB`.
fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn sampler_loop(
    app_dir: PathBuf,
    stop: Arc<AtomicBool>,
    sender: Sender<ResourceSample>,
    ctx: egui::Context,
) {
    let mut state = SamplerState::default();
    while !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        let sample = sample_once(&app_dir, &mut state);
        if stop.load(Ordering::Relaxed) || sender.send(sample).is_err() {
            break;
        }
        ctx.request_repaint();
        // Wait out the rest of the interval in small steps so disabling
        // stops the thread promptly instead of after a full second.
        while started.elapsed() < SAMPLE_INTERVAL && !stop.load(Ordering::Relaxed) {
            let remaining = SAMPLE_INTERVAL.saturating_sub(started.elapsed());
            std::thread::sleep(remaining.min(Duration::from_millis(25)));
        }
    }
}

/// Cross-sample state for delta-based CPU figures and cached constants.
/// Fields are only read on the platform that uses them.
#[derive(Default)]
struct SamplerState {
    /// Linux `/proc/stat` aggregate (total, idle) jiffies.
    prev_system_cpu: Option<(u64, u64)>,
    /// Process CPU time in seconds and when it was read (Linux, Windows).
    prev_process_cpu: Option<(f64, Instant)>,
    /// Linux clock ticks per second (`getconf CLK_TCK`, cached).
    clk_tck: Option<f64>,
    /// macOS total memory (`sysctl hw.memsize`, cached; it cannot change).
    memory_total_bytes: Option<u64>,
}

fn blank_sample(app_dir: &Path) -> ResourceSample {
    ResourceSample {
        cpu_percent: None,
        process_cpu_percent: None,
        memory_used_bytes: None,
        memory_total_bytes: None,
        process_memory_bytes: None,
        gpu_percent: None,
        gpu_memory_used_bytes: None,
        gpu_memory_total_bytes: None,
        disk_used_bytes: None,
        disk_total_bytes: None,
        disk_path: app_dir.to_path_buf(),
        notes: Vec::new(),
        sampled_at: Instant::now(),
    }
}

#[cfg(target_os = "linux")]
fn sample_once(app_dir: &Path, state: &mut SamplerState) -> ResourceSample {
    let mut sample = blank_sample(app_dir);

    if let Ok(stat) = std::fs::read_to_string("/proc/stat")
        && let Some(current) = parse_proc_stat_cpu(&stat)
    {
        match state.prev_system_cpu {
            Some(previous) => sample.cpu_percent = cpu_percent_between(previous, current),
            None => sample
                .notes
                .push("CPU percent needs a second sample.".to_owned()),
        }
        state.prev_system_cpu = Some(current);
    }
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        let (total, available) = parse_meminfo(&meminfo);
        sample.memory_total_bytes = total;
        sample.memory_used_bytes = match (total, available) {
            (Some(total), Some(available)) => Some(total.saturating_sub(available)),
            _ => None,
        };
    }
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        sample.process_memory_bytes = parse_vm_rss(&status);
    }
    if let Ok(stat) = std::fs::read_to_string("/proc/self/stat")
        && let Some(ticks) = parse_proc_self_stat_ticks(&stat)
    {
        let clk_tck = *state.clk_tck.get_or_insert_with(|| {
            run_command("getconf", &["CLK_TCK"], &[], Duration::from_secs(1))
                .and_then(|out| parse_trimmed_f64(&out))
                .filter(|ticks| *ticks > 0.0)
                .unwrap_or(100.0)
        });
        sample.process_cpu_percent =
            process_cpu_percent(state, ticks as f64 / clk_tck, &mut sample.notes);
    }

    sample_linux_gpu(&mut sample);
    sample_unix_disk(app_dir, &mut sample);
    sample.sampled_at = Instant::now();
    sample
}

#[cfg(target_os = "linux")]
fn sample_linux_gpu(sample: &mut ResourceSample) {
    let nvidia = run_command(
        "nvidia-smi",
        &[
            "--query-gpu=utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ],
        &[],
        Duration::from_secs(3),
    )
    .and_then(|out| parse_nvidia_smi(&out));
    if let Some(gpu) = nvidia {
        sample.gpu_percent = gpu.percent;
        sample.gpu_memory_used_bytes = gpu.memory_used_bytes;
        sample.gpu_memory_total_bytes = gpu.memory_total_bytes;
        if gpu.count > 1 {
            sample.notes.push(format!(
                "GPU percent is the busiest of {} GPUs; memory is summed.",
                gpu.count
            ));
        }
        return;
    }
    if let Some(gpu) = sample_amd_sysfs() {
        sample.gpu_percent = gpu.percent;
        sample.gpu_memory_used_bytes = gpu.memory_used_bytes;
        sample.gpu_memory_total_bytes = gpu.memory_total_bytes;
        if gpu.count > 1 {
            sample.notes.push(format!(
                "GPU percent is the busiest of {} GPUs; memory is summed.",
                gpu.count
            ));
        }
        return;
    }
    sample
        .notes
        .push("No GPU counter found (tried nvidia-smi and AMD sysfs gpu_busy_percent).".to_owned());
}

/// AMD GPUs expose `gpu_busy_percent` and VRAM counters under
/// `/sys/class/drm/card*/device`. Intel GPUs generally expose neither, in
/// which case this returns `None` rather than guessing.
#[cfg(target_os = "linux")]
fn sample_amd_sysfs() -> Option<GpuReading> {
    let mut reading = GpuReading::default();
    for entry in std::fs::read_dir("/sys/class/drm").ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Cards are `card0`, `card1`, ...; connectors look like `card0-DP-1`.
        let is_card = name
            .strip_prefix("card")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
        if !is_card {
            continue;
        }
        let device = entry.path().join("device");
        let Some(busy) = read_trimmed_file(&device.join("gpu_busy_percent"))
            .and_then(|text| parse_trimmed_f64(&text))
        else {
            continue;
        };
        reading.count += 1;
        let busy = sanitize_percent(busy as f32, 100.0);
        reading.percent = Some(reading.percent.map_or(busy, |prev: f32| prev.max(busy)));
        if let Some(used) = read_trimmed_file(&device.join("mem_info_vram_used"))
            .and_then(|t| parse_trimmed_u64(&t))
        {
            reading.memory_used_bytes = Some(reading.memory_used_bytes.unwrap_or(0) + used);
        }
        if let Some(total) = read_trimmed_file(&device.join("mem_info_vram_total"))
            .and_then(|t| parse_trimmed_u64(&t))
        {
            reading.memory_total_bytes = Some(reading.memory_total_bytes.unwrap_or(0) + total);
        }
    }
    (reading.count > 0).then_some(reading)
}

#[cfg(target_os = "linux")]
fn read_trimmed_file(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

#[cfg(target_os = "macos")]
fn sample_once(app_dir: &Path, state: &mut SamplerState) -> ResourceSample {
    let mut sample = blank_sample(app_dir);
    let pid = std::process::id().to_string();

    if state.memory_total_bytes.is_none() {
        state.memory_total_bytes =
            run_command("sysctl", &["-n", "hw.memsize"], &[], Duration::from_secs(2))
                .and_then(|out| parse_trimmed_u64(&out));
    }
    sample.memory_total_bytes = state.memory_total_bytes;
    if let Some(vm_stat) = run_command("vm_stat", &[], &[], Duration::from_secs(2)) {
        sample.memory_used_bytes = parse_vm_stat_used(&vm_stat);
    }

    // Two `top` samples one second apart: the second sample's CPU figures
    // are interval values, unlike `ps` %cpu which is a lifetime average.
    if let Some(top) = run_command(
        "top",
        &[
            "-l",
            "2",
            "-s",
            "1",
            "-pid",
            &pid,
            "-stats",
            "pid,cpu,rsize",
        ],
        &[],
        Duration::from_secs(4),
    ) {
        sample.cpu_percent = parse_top_cpu_usage(&top);
        if let Some((percent, rsize)) = parse_top_process(&top, std::process::id()) {
            sample.process_cpu_percent = Some(sanitize_percent(percent, 100_000.0));
            sample.process_memory_bytes = rsize;
        }
    }
    // `ps` RSS is exact where `top` rsize is rounded to a unit suffix.
    if let Some(rss_kb) = run_command(
        "ps",
        &["-p", &pid, "-o", "rss="],
        &[],
        Duration::from_secs(2),
    )
    .and_then(|out| parse_trimmed_u64(&out))
    {
        sample.process_memory_bytes = Some(rss_kb.saturating_mul(1024));
    }

    match run_command(
        "ioreg",
        &["-r", "-c", "IOAccelerator", "-d", "1"],
        &[],
        Duration::from_secs(3),
    )
    .and_then(|out| parse_ioreg_gpu(&out))
    {
        Some(gpu) => {
            sample.gpu_percent = gpu.percent;
            sample.gpu_memory_used_bytes = gpu.memory_used_bytes;
            sample.gpu_memory_total_bytes = gpu.memory_total_bytes;
            if gpu.count > 1 {
                sample.notes.push(format!(
                    "GPU percent is the busiest of {} accelerators; memory is summed.",
                    gpu.count
                ));
            }
            if gpu.memory_total_bytes.is_none() && gpu.memory_used_bytes.is_some() {
                sample.notes.push(
                    "GPU memory total is not reported (unified memory on Apple Silicon)."
                        .to_owned(),
                );
            }
        }
        None => sample
            .notes
            .push("No IOAccelerator GPU statistics reported by ioreg.".to_owned()),
    }

    sample_unix_disk(app_dir, &mut sample);
    sample.sampled_at = Instant::now();
    sample
}

#[cfg(target_os = "windows")]
fn sample_once(app_dir: &Path, state: &mut SamplerState) -> ResourceSample {
    let mut sample = blank_sample(app_dir);
    let pid = std::process::id().to_string();
    let drive = drive_letter_from_path(app_dir);
    let mut env: Vec<(&str, &str)> = vec![("ATLAS_RESOURCE_MONITOR_PID", &pid)];
    if let Some(drive) = &drive {
        env.push(("ATLAS_RESOURCE_MONITOR_DRIVE", drive));
    }
    let output = run_command(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", WINDOWS_SCRIPT],
        &env,
        Duration::from_secs(6),
    );
    let Some(output) = output else {
        sample
            .notes
            .push("PowerShell sampling failed or timed out.".to_owned());
        sample.sampled_at = Instant::now();
        return sample;
    };
    let raw = parse_windows_output(&output);
    sample.cpu_percent = raw.cpu_percent;
    sample.memory_used_bytes = raw.memory_used_bytes;
    sample.memory_total_bytes = raw.memory_total_bytes;
    sample.process_memory_bytes = raw.process_memory_bytes;
    if let Some(cpu_seconds) = raw.process_cpu_seconds {
        sample.process_cpu_percent = process_cpu_percent(state, cpu_seconds, &mut sample.notes);
    }
    sample.gpu_percent = raw.gpu_percent;
    sample.gpu_memory_used_bytes = raw.gpu_memory_used_bytes;
    sample.gpu_memory_total_bytes = raw.gpu_memory_total_bytes;
    if sample.gpu_percent.is_none() && sample.gpu_memory_used_bytes.is_none() {
        sample
            .notes
            .push("Windows GPU performance counters returned no data.".to_owned());
    }
    sample.disk_used_bytes = raw.disk_used_bytes;
    sample.disk_total_bytes = raw.disk_total_bytes;
    if sample.disk_total_bytes.is_none() {
        sample.notes.push(match &drive {
            Some(drive) => format!("Disk figures for {drive} were not reported."),
            None => "App folder has no drive letter, so disk figures are unavailable.".to_owned(),
        });
    }
    sample.sampled_at = Instant::now();
    sample
}

/// Other Unixes: disk figures only, everything else honestly unavailable.
#[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
fn sample_once(app_dir: &Path, _state: &mut SamplerState) -> ResourceSample {
    let mut sample = blank_sample(app_dir);
    sample
        .notes
        .push("CPU, memory, and GPU sampling is not supported on this platform.".to_owned());
    sample_unix_disk(app_dir, &mut sample);
    sample.sampled_at = Instant::now();
    sample
}

#[cfg(not(any(unix, target_os = "windows")))]
fn sample_once(app_dir: &Path, _state: &mut SamplerState) -> ResourceSample {
    let mut sample = blank_sample(app_dir);
    sample
        .notes
        .push("Resource sampling is not supported on this platform.".to_owned());
    sample.sampled_at = Instant::now();
    sample
}

/// Disk usage of the volume containing `app_dir`, via `df -kP`.
#[cfg(unix)]
fn sample_unix_disk(app_dir: &Path, sample: &mut ResourceSample) {
    let target = existing_ancestor(app_dir);
    let parsed = run_command(
        "df",
        &["-kP", &target.to_string_lossy()],
        &[],
        Duration::from_secs(3),
    )
    .and_then(|out| parse_df_kp(&out));
    match parsed {
        Some((used, total)) => {
            sample.disk_used_bytes = Some(used);
            sample.disk_total_bytes = Some(total);
        }
        None => sample
            .notes
            .push("Disk figures were not reported by df.".to_owned()),
    }
}

/// The path itself if it exists, else its nearest existing ancestor, so
/// `df` still reports the right volume before the app folder is created.
#[cfg(unix)]
fn existing_ancestor(path: &Path) -> PathBuf {
    let mut current = path;
    loop {
        if current.exists() {
            return current.to_path_buf();
        }
        match current.parent() {
            Some(parent) => current = parent,
            None => return PathBuf::from("/"),
        }
    }
}

/// Process CPU percent of one core from cumulative CPU seconds, using the
/// previous sample held in `state`. The first sample has no delta yet.
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn process_cpu_percent(
    state: &mut SamplerState,
    cpu_seconds: f64,
    notes: &mut Vec<String>,
) -> Option<f32> {
    let now = Instant::now();
    let percent = match state.prev_process_cpu {
        Some((previous_seconds, previous_at)) => {
            let elapsed = now.duration_since(previous_at).as_secs_f64();
            if elapsed > 0.0 && cpu_seconds >= previous_seconds {
                Some(sanitize_percent(
                    ((cpu_seconds - previous_seconds) / elapsed * 100.0) as f32,
                    100_000.0,
                ))
            } else {
                None
            }
        }
        None => {
            notes.push("Process CPU percent needs a second sample.".to_owned());
            None
        }
    };
    state.prev_process_cpu = Some((cpu_seconds, now));
    percent
}

/// Run a command in the sampler thread, returning stdout on success.
/// Returns `None` on spawn failure, non-zero exit, or timeout (the child
/// is killed), so a hung OS tool can never stall sampling for long.
fn run_command(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Option<String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: never flash a console from the GUI app.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().ok()?;
    // Drain stdout on a helper thread so a chatty command cannot deadlock
    // against a full pipe while we poll for exit.
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        let _ = sender.send(buffer);
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    };
    if !status.success() {
        return None;
    }
    let bytes = receiver.recv_timeout(Duration::from_secs(1)).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Aggregated GPU figures from a platform source. Kept compiled on every
/// platform so its parsers are unit-tested everywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct GpuReading {
    percent: Option<f32>,
    memory_used_bytes: Option<u64>,
    memory_total_bytes: Option<u64>,
    count: usize,
}

fn sanitize_percent(percent: f32, cap: f32) -> f32 {
    if percent.is_finite() {
        percent.clamp(0.0, cap)
    } else {
        0.0
    }
}

fn parse_trimmed_u64(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

fn parse_trimmed_f64(text: &str) -> Option<f64> {
    // Some locales print decimal commas (notably Windows counters).
    text.trim().replace(',', ".").parse().ok()
}

/// `/proc/stat` aggregate line -> (total jiffies, idle+iowait jiffies).
fn parse_proc_stat_cpu(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().find(|line| {
        line.strip_prefix("cpu")
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    })?;
    let fields: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .map(|field| field.parse().ok())
        .collect::<Option<Vec<_>>>()?;
    if fields.len() < 5 {
        return None;
    }
    let total: u64 = fields.iter().sum();
    let idle = fields[3] + fields[4];
    Some((total, idle))
}

/// Busy percent between two `/proc/stat` aggregate readings.
fn cpu_percent_between(previous: (u64, u64), current: (u64, u64)) -> Option<f32> {
    let total_delta = current.0.checked_sub(previous.0)?;
    let idle_delta = current.1.checked_sub(previous.1)?;
    if total_delta == 0 || idle_delta > total_delta {
        return None;
    }
    Some(sanitize_percent(
        (total_delta - idle_delta) as f32 / total_delta as f32 * 100.0,
        100.0,
    ))
}

/// `/proc/meminfo` -> (MemTotal bytes, MemAvailable bytes).
fn parse_meminfo(text: &str) -> (Option<u64>, Option<u64>) {
    let mut total = None;
    let mut available = None;
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let kib = rest
            .split_whitespace()
            .next()
            .and_then(|value| value.parse::<u64>().ok());
        match key {
            "MemTotal" => total = kib.map(|kib| kib.saturating_mul(1024)),
            "MemAvailable" => available = kib.map(|kib| kib.saturating_mul(1024)),
            _ => {}
        }
    }
    (total, available)
}

/// `/proc/self/status` VmRSS in bytes.
fn parse_vm_rss(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse::<u64>().ok())
        .map(|kib| kib.saturating_mul(1024))
}

/// `/proc/self/stat` utime+stime in clock ticks. The comm field in
/// parentheses can contain spaces and parentheses, so fields are counted
/// from the last `)`: utime is field 14 overall, index 11 after comm.
fn parse_proc_self_stat_ticks(text: &str) -> Option<u64> {
    let after_comm = text.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some(utime + stime)
}

/// `df -kP` output -> (used bytes, total bytes), where used is total minus
/// available so reserved blocks count as used and free space is exact.
fn parse_df_kp(text: &str) -> Option<(u64, u64)> {
    // Last line is the filesystem row; the header names the columns:
    // Filesystem, 1024-blocks, Used, Available, Capacity, Mounted on.
    // A mount point containing spaces is fine because only the numeric
    // columns before it are read.
    let line = text.lines().rfind(|line| !line.trim().is_empty())?;
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 5 {
        return None;
    }
    let total_blocks: u64 = fields[1].parse().ok()?;
    let available_blocks: u64 = fields[3].parse().ok()?;
    let total = total_blocks.saturating_mul(1024);
    let used = total_blocks
        .saturating_sub(available_blocks)
        .saturating_mul(1024);
    Some((used, total))
}

/// `vm_stat` used memory: (active + wired down + compressor) pages. This
/// matches the usual approximation of macOS "memory used"; inactive and
/// speculative pages are reclaimable cache and are not counted.
fn parse_vm_stat_used(text: &str) -> Option<u64> {
    let page_size: u64 = text
        .lines()
        .next()?
        .split("page size of")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let pages = |label: &str| -> Option<u64> {
        text.lines()
            .find_map(|line| line.strip_prefix(label))
            .and_then(|rest| rest.trim().trim_end_matches('.').parse().ok())
    };
    let used_pages = pages("Pages active:")?
        + pages("Pages wired down:")?
        + pages("Pages occupied by compressor:").unwrap_or(0);
    Some(used_pages.saturating_mul(page_size))
}

/// Last `CPU usage:` line of `top` output -> busy percent (user + sys).
/// With `top -l 2` the last line is the interval sample.
fn parse_top_cpu_usage(text: &str) -> Option<f32> {
    let line = text
        .lines()
        .rfind(|line| line.trim_start().starts_with("CPU usage:"))?;
    let mut busy = 0.0f32;
    let mut found = false;
    for part in line.split(',') {
        let part = part.trim();
        if part.ends_with("user") || part.ends_with("sys") {
            // The user segment also carries the "CPU usage:" prefix, so
            // pick out the token that ends in '%' rather than trimming.
            let value = part
                .split_whitespace()
                .find_map(|token| token.strip_suffix('%'))
                .and_then(|number| number.parse::<f32>().ok())?;
            busy += value;
            found = true;
        }
    }
    found.then(|| sanitize_percent(busy, 100.0))
}

/// Last process row for `pid` in `top -stats pid,cpu,rsize` output ->
/// (CPU percent of one core, resident bytes if the size parsed).
fn parse_top_process(text: &str, pid: u32) -> Option<(f32, Option<u64>)> {
    let pid = pid.to_string();
    let mut result = None;
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 2
            && fields[0] == pid
            && let Ok(percent) = fields[1].parse::<f32>()
        {
            result = Some((percent, fields.get(2).and_then(|size| parse_top_size(size))));
        }
    }
    result
}

/// `top` size values such as `512K`, `256M`, `1G`, or a plain byte count.
/// Rounded by `top` itself, so this is a fallback for exact `ps` RSS.
fn parse_top_size(text: &str) -> Option<u64> {
    let text = text.trim().trim_end_matches('+');
    let (number, multiplier) = match text.chars().last()? {
        'B' => (&text[..text.len() - 1], 1.0),
        'K' => (&text[..text.len() - 1], 1024.0),
        'M' => (&text[..text.len() - 1], 1024.0 * 1024.0),
        'G' => (&text[..text.len() - 1], 1024.0 * 1024.0 * 1024.0),
        'T' => (&text[..text.len() - 1], 1024.0 * 1024.0 * 1024.0 * 1024.0),
        _ => (text, 1.0),
    };
    let value: f64 = number.parse().ok()?;
    (value >= 0.0).then_some((value * multiplier) as u64)
}

/// Every number following `key` (with an `=` between) in ioreg output,
/// for example `"Device Utilization %"=37`.
fn ioreg_numbers_after(text: &str, key: &str) -> Vec<f64> {
    let mut numbers = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find(key) {
        rest = &rest[index + key.len()..];
        let Some(after_equals) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let after_equals = after_equals.trim_start().trim_start_matches('"');
        let number: String = after_equals
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
            .collect();
        if let Ok(value) = number.parse::<f64>() {
            numbers.push(value);
        }
        rest = after_equals;
    }
    numbers
}

/// `ioreg -r -c IOAccelerator -d 1` -> GPU reading. Percent is the busiest
/// accelerator's "Device Utilization %"; memory used sums
/// "In use system memory"; total comes from "VRAM,totalMB" on discrete
/// GPUs and is absent on Apple Silicon unified memory.
fn parse_ioreg_gpu(text: &str) -> Option<GpuReading> {
    let utilizations = ioreg_numbers_after(text, "\"Device Utilization %\"");
    if utilizations.is_empty() {
        return None;
    }
    let percent = utilizations
        .iter()
        .fold(0.0f64, |max, value| max.max(*value));
    let used: Vec<f64> = ioreg_numbers_after(text, "\"In use system memory\"");
    let total_mb: Vec<f64> = ioreg_numbers_after(text, "\"VRAM,totalMB\"");
    Some(GpuReading {
        percent: Some(sanitize_percent(percent as f32, 100.0)),
        memory_used_bytes: (!used.is_empty()).then(|| used.iter().sum::<f64>().max(0.0) as u64),
        memory_total_bytes: (!total_mb.is_empty())
            .then(|| (total_mb.iter().sum::<f64>().max(0.0) * 1024.0 * 1024.0) as u64),
        count: utilizations.len(),
    })
}

/// `nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total
/// --format=csv,noheader,nounits` (memory in MiB), one line per GPU.
/// Percent is the busiest GPU; memory is summed. `[N/A]` fields stay None.
fn parse_nvidia_smi(text: &str) -> Option<GpuReading> {
    let mut reading = GpuReading::default();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        if fields.len() < 3 {
            continue;
        }
        reading.count += 1;
        if let Ok(percent) = fields[0].parse::<f32>() {
            let percent = sanitize_percent(percent, 100.0);
            reading.percent = Some(reading.percent.map_or(percent, |prev| prev.max(percent)));
        }
        if let Ok(used_mib) = fields[1].parse::<u64>() {
            reading.memory_used_bytes =
                Some(reading.memory_used_bytes.unwrap_or(0) + used_mib * 1024 * 1024);
        }
        if let Ok(total_mib) = fields[2].parse::<u64>() {
            reading.memory_total_bytes =
                Some(reading.memory_total_bytes.unwrap_or(0) + total_mib * 1024 * 1024);
        }
    }
    (reading.count > 0).then_some(reading)
}

/// Drive letter (`C:`) for a Windows path, or `None` for UNC/relative
/// paths. Parsed from the text form so it is testable on any platform.
fn drive_letter_from_path(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let mut chars = text.chars();
    let letter = chars.next()?;
    if letter.is_ascii_alphabetic() && chars.next() == Some(':') {
        Some(format!("{}:", letter.to_ascii_uppercase()))
    } else {
        None
    }
}

/// Raw values from the Windows PowerShell sampler, before delta maths.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct WindowsRaw {
    cpu_percent: Option<f32>,
    memory_used_bytes: Option<u64>,
    memory_total_bytes: Option<u64>,
    process_memory_bytes: Option<u64>,
    process_cpu_seconds: Option<f64>,
    gpu_percent: Option<f32>,
    gpu_memory_used_bytes: Option<u64>,
    gpu_memory_total_bytes: Option<u64>,
    disk_used_bytes: Option<u64>,
    disk_total_bytes: Option<u64>,
}

/// Parse the `key=value` lines printed by `WINDOWS_SCRIPT`. Missing or
/// unparsable keys stay `None`; GPU percent (a sum over engines) is
/// capped at 100.
fn parse_windows_output(text: &str) -> WindowsRaw {
    let get = |key: &str| -> Option<&str> {
        text.lines().find_map(|line| {
            line.trim()
                .strip_prefix(key)
                .and_then(|rest| rest.strip_prefix('='))
        })
    };
    let memory_total_bytes = get("memory_total_kb")
        .and_then(parse_trimmed_u64)
        .map(|kb| kb * 1024);
    let memory_free_bytes = get("memory_free_kb")
        .and_then(parse_trimmed_u64)
        .map(|kb| kb * 1024);
    let disk_total_bytes = get("disk_total_bytes").and_then(parse_trimmed_u64);
    let disk_free_bytes = get("disk_free_bytes").and_then(parse_trimmed_u64);
    WindowsRaw {
        cpu_percent: get("cpu_percent")
            .and_then(parse_trimmed_f64)
            .map(|percent| sanitize_percent(percent as f32, 100.0)),
        memory_used_bytes: match (memory_total_bytes, memory_free_bytes) {
            (Some(total), Some(free)) => Some(total.saturating_sub(free)),
            _ => None,
        },
        memory_total_bytes,
        process_memory_bytes: get("process_memory_bytes").and_then(parse_trimmed_u64),
        process_cpu_seconds: get("process_cpu_seconds").and_then(parse_trimmed_f64),
        gpu_percent: get("gpu_percent")
            .and_then(parse_trimmed_f64)
            .map(|percent| sanitize_percent(percent as f32, 100.0)),
        gpu_memory_used_bytes: get("gpu_memory_used_bytes").and_then(parse_trimmed_u64),
        gpu_memory_total_bytes: get("gpu_memory_total_bytes").and_then(parse_trimmed_u64),
        disk_used_bytes: match (disk_total_bytes, disk_free_bytes) {
            (Some(total), Some(free)) => Some(total.saturating_sub(free)),
            _ => None,
        },
        disk_total_bytes,
    }
}

/// One PowerShell invocation per sample. The PID and drive letter arrive
/// via environment variables, so no values are interpolated into the
/// script text. Each block is independent: a missing counter (common for
/// GPU on older drivers) simply omits its key.
#[cfg(target_os = "windows")]
const WINDOWS_SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$os = Get-CimInstance Win32_OperatingSystem
if ($os) {
  Write-Output "memory_total_kb=$($os.TotalVisibleMemorySize)"
  Write-Output "memory_free_kb=$($os.FreePhysicalMemory)"
}
$cpu = (Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average
if ($null -ne $cpu) { Write-Output "cpu_percent=$cpu" }
$proc = Get-Process -Id ([int]$env:ATLAS_RESOURCE_MONITOR_PID)
if ($proc) {
  Write-Output "process_memory_bytes=$($proc.WorkingSet64)"
  Write-Output "process_cpu_seconds=$($proc.CPU)"
}
if ($env:ATLAS_RESOURCE_MONITOR_DRIVE) {
  $disk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$($env:ATLAS_RESOURCE_MONITOR_DRIVE)'"
  if ($disk) {
    Write-Output "disk_total_bytes=$($disk.Size)"
    Write-Output "disk_free_bytes=$($disk.FreeSpace)"
  }
}
try {
  $gpu = (Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction Stop).CounterSamples | Measure-Object -Property CookedValue -Sum
  if ($null -ne $gpu.Sum) { Write-Output "gpu_percent=$($gpu.Sum)" }
} catch {}
try {
  $used = (Get-Counter '\GPU Adapter Memory(*)\Dedicated Usage' -ErrorAction Stop).CounterSamples | Measure-Object -Property CookedValue -Sum
  if ($null -ne $used.Sum) { Write-Output "gpu_memory_used_bytes=$([uint64]$used.Sum)" }
} catch {}
try {
  $limit = (Get-Counter '\GPU Adapter Memory(*)\Dedicated Limit' -ErrorAction Stop).CounterSamples | Measure-Object -Property CookedValue -Sum
  if ($null -ne $limit.Sum) { Write-Output "gpu_memory_total_bytes=$([uint64]$limit.Sum)" }
} catch {}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.01,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn proc_stat_cpu_and_percent_between() {
        let first = "cpu  100 0 100 800 100 0 0 0 0 0\ncpu0 50 0 50 400 50 0 0 0 0 0\n";
        let second = "cpu  200 0 200 1600 100 0 0 0 0 0\ncpu0 100 0 100 800 50 0 0 0 0 0\n";
        let first = parse_proc_stat_cpu(first).unwrap();
        let second = parse_proc_stat_cpu(second).unwrap();
        assert_eq!(first, (1100, 900));
        assert_eq!(second, (2100, 1700));
        // 200 busy of 1000 total jiffies.
        assert_close(cpu_percent_between(first, second).unwrap(), 20.0);
        assert_eq!(cpu_percent_between(second, second), None);
        assert_eq!(parse_proc_stat_cpu("intr 123\n"), None);
    }

    #[test]
    fn meminfo_and_vm_rss() {
        let meminfo = "MemTotal:       16384000 kB\nMemFree:         1024000 kB\n\
                       MemAvailable:    8192000 kB\nBuffers:          512000 kB\n";
        let (total, available) = parse_meminfo(meminfo);
        assert_eq!(total, Some(16_384_000 * 1024));
        assert_eq!(available, Some(8_192_000 * 1024));
        let status = "Name:\tatlas\nVmRSS:\t  262144 kB\nThreads:\t8\n";
        assert_eq!(parse_vm_rss(status), Some(262_144 * 1024));
        assert_eq!(parse_vm_rss("Name:\tatlas\n"), None);
    }

    #[test]
    fn proc_self_stat_ticks_with_parentheses_in_comm() {
        // utime (field 14) = 300, stime (field 15) = 100.
        let stat = "4242 (atlas (dev)) R 1 4242 4242 0 -1 4194304 1000 0 0 0 \
                    300 100 0 0 20 0 8 0 12345 500000000 2000";
        assert_eq!(parse_proc_self_stat_ticks(stat), Some(400));
        assert_eq!(parse_proc_self_stat_ticks("no parens here"), None);
    }

    #[test]
    fn df_kp_used_is_total_minus_available() {
        let df = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n\
                  /dev/disk3s5     994662584 500000000 400000000    56% /System/Volumes/Data\n";
        let (used, total) = parse_df_kp(df).unwrap();
        assert_eq!(total, 994_662_584 * 1024);
        assert_eq!(used, (994_662_584 - 400_000_000) * 1024);
        assert_eq!(parse_df_kp(""), None);
        assert_eq!(
            parse_df_kp("Filesystem 1024-blocks Used Available Capacity Mounted on\n"),
            None
        );
    }

    #[test]
    fn vm_stat_used_pages() {
        let vm_stat = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
                       Pages free:                               12345.\n\
                       Pages active:                            100000.\n\
                       Pages inactive:                           50000.\n\
                       Pages speculative:                         1000.\n\
                       Pages wired down:                         40000.\n\
                       Pages occupied by compressor:             10000.\n";
        assert_eq!(
            parse_vm_stat_used(vm_stat),
            Some((100_000 + 40_000 + 10_000) * 16_384)
        );
        assert_eq!(parse_vm_stat_used("garbage"), None);
    }

    #[test]
    fn top_cpu_and_process_use_last_sample() {
        let top = "Processes: 500 total, 2 running\n\
                   CPU usage: 10.0% user, 5.0% sys, 85.0% idle\n\
                   PID  %CPU RSIZE\n\
                   4242 5.0  100M\n\
                   Processes: 500 total, 2 running\n\
                   CPU usage: 20.0% user, 10.0% sys, 70.0% idle\n\
                   PID  %CPU RSIZE\n\
                   4242 55.5 256M\n";
        assert_close(parse_top_cpu_usage(top).unwrap(), 30.0);
        let (percent, rsize) = parse_top_process(top, 4242).unwrap();
        assert_close(percent, 55.5);
        assert_eq!(rsize, Some(256 * 1024 * 1024));
        assert_eq!(parse_top_process(top, 9999), None);
        assert_eq!(parse_top_cpu_usage("no cpu line"), None);
    }

    #[test]
    fn top_size_suffixes() {
        assert_eq!(parse_top_size("512K"), Some(512 * 1024));
        assert_eq!(parse_top_size("256M"), Some(256 * 1024 * 1024));
        assert_eq!(parse_top_size("1.5G"), Some(3 * 512 * 1024 * 1024));
        assert_eq!(parse_top_size("2048"), Some(2048));
        assert_eq!(parse_top_size("0B"), Some(0));
        assert_eq!(parse_top_size("junk"), None);
    }

    #[test]
    fn ioreg_gpu_apple_silicon_and_discrete() {
        let apple = "+-o AppleGPUWrangler  <class IOAccelerator, id 0x100000abc>\n\
                     {\n\
                       \"PerformanceStatistics\" = {\"Device Utilization %\"=37,\
                       \"Renderer Utilization %\"=20,\"In use system memory\"=123456789}\n\
                     }\n";
        let gpu = parse_ioreg_gpu(apple).unwrap();
        assert_close(gpu.percent.unwrap(), 37.0);
        assert_eq!(gpu.memory_used_bytes, Some(123_456_789));
        assert_eq!(gpu.memory_total_bytes, None);
        assert_eq!(gpu.count, 1);

        let discrete = "\"PerformanceStatistics\" = {\"Device Utilization %\" = 80, \
                        \"In use system memory\" = 1000}\n\
                        \"VRAM,totalMB\" = 4096\n\
                        \"PerformanceStatistics\" = {\"Device Utilization %\"=12, \
                        \"In use system memory\" = 500}\n";
        let gpu = parse_ioreg_gpu(discrete).unwrap();
        assert_close(gpu.percent.unwrap(), 80.0);
        assert_eq!(gpu.memory_used_bytes, Some(1500));
        assert_eq!(gpu.memory_total_bytes, Some(4096 * 1024 * 1024));
        assert_eq!(gpu.count, 2);

        assert_eq!(parse_ioreg_gpu("no accelerators here"), None);
    }

    #[test]
    fn nvidia_smi_rows() {
        let out = "42, 2048, 8192\n7, 512, 8192\n";
        let gpu = parse_nvidia_smi(out).unwrap();
        assert_close(gpu.percent.unwrap(), 42.0);
        assert_eq!(gpu.memory_used_bytes, Some(2560 * 1024 * 1024));
        assert_eq!(gpu.memory_total_bytes, Some(16_384 * 1024 * 1024));
        assert_eq!(gpu.count, 2);

        let partial = parse_nvidia_smi("[N/A], [N/A], [N/A]\n").unwrap();
        assert_eq!(partial.percent, None);
        assert_eq!(partial.memory_used_bytes, None);
        assert_eq!(parse_nvidia_smi(""), None);
    }

    #[test]
    fn windows_output_key_values() {
        let out = "memory_total_kb=16777216\n\
                   memory_free_kb=8388608\n\
                   cpu_percent=25.5\n\
                   process_memory_bytes=104857600\n\
                   process_cpu_seconds=12.25\n\
                   disk_total_bytes=1000000000000\n\
                   disk_free_bytes=250000000000\n\
                   gpu_percent=123,4\n\
                   gpu_memory_used_bytes=2147483648\n\
                   gpu_memory_total_bytes=8589934592\n";
        let raw = parse_windows_output(out);
        assert_close(raw.cpu_percent.unwrap(), 25.5);
        assert_eq!(raw.memory_total_bytes, Some(16_777_216 * 1024));
        assert_eq!(raw.memory_used_bytes, Some(8_388_608 * 1024));
        assert_eq!(raw.process_memory_bytes, Some(104_857_600));
        assert_eq!(raw.process_cpu_seconds, Some(12.25));
        assert_eq!(raw.disk_total_bytes, Some(1_000_000_000_000));
        assert_eq!(raw.disk_used_bytes, Some(750_000_000_000));
        // Engine sum over 100 is capped; decimal comma is accepted.
        assert_close(raw.gpu_percent.unwrap(), 100.0);
        assert_eq!(raw.gpu_memory_used_bytes, Some(2_147_483_648));
        assert_eq!(raw.gpu_memory_total_bytes, Some(8_589_934_592));

        let empty = parse_windows_output("unrelated output\n");
        assert_eq!(empty, WindowsRaw::default());
    }

    #[test]
    fn drive_letter_parsing() {
        assert_eq!(
            drive_letter_from_path(Path::new(r"C:\Users\maddy\AppData")),
            Some("C:".to_owned())
        );
        assert_eq!(
            drive_letter_from_path(Path::new(r"d:\games")),
            Some("D:".to_owned())
        );
        assert_eq!(drive_letter_from_path(Path::new(r"\\server\share")), None);
        assert_eq!(drive_letter_from_path(Path::new("/home/maddy")), None);
    }

    #[test]
    fn format_bytes_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(12 * 1024 * 1024), "12.0 MiB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GiB");
    }

    #[test]
    fn monitor_enable_disable_lifecycle() {
        let ctx = egui::Context::default();
        let mut monitor = ResourceMonitor::new(std::env::temp_dir());
        assert!(!monitor.is_enabled());
        assert!(monitor.latest().is_none());
        monitor.set_enabled(true, &ctx);
        assert!(monitor.is_enabled());
        // Enabling again is a no-op while the sampler is running.
        monitor.set_enabled(true, &ctx);
        assert!(monitor.is_enabled());
        monitor.set_enabled(false, &ctx);
        assert!(!monitor.is_enabled());
        assert!(monitor.latest().is_none());
    }

    /// Smoke test against the real OS sources on Unix CI runners.
    #[cfg(unix)]
    #[test]
    fn sample_once_reports_memory_and_disk() {
        let mut state = SamplerState::default();
        let app_dir = std::env::temp_dir();
        let sample = sample_once(&app_dir, &mut state);
        assert_eq!(sample.disk_path, app_dir);
        assert!(
            sample.memory_total_bytes.is_some(),
            "notes: {:?}",
            sample.notes
        );
        assert!(
            sample.disk_total_bytes.is_some(),
            "notes: {:?}",
            sample.notes
        );
        assert!(sample.process_memory_bytes.is_some());
    }
}
