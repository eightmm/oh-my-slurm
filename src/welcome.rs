use crate::{
    Result,
    host::{self, Volume},
    job_view::Entry,
    model::{Job, Node, Partition, PendingJob, Snapshot, json_number},
    rules, runtime,
    terminal::{self, ColorMode},
};
use serde::Deserialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    io::Write,
    os::unix::fs::MetadataExt,
    path::PathBuf,
};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, clap::ValueEnum, PartialEq, Eq)]
pub enum Scope {
    All,
    Cluster,
    Personal,
}

#[derive(clap::Args)]
pub struct Options {
    #[arg(
        long,
        value_enum,
        default_value = "all",
        help = "Shared MOTD must use cluster; personal information is for the user's own shell"
    )]
    pub scope: Scope,
    #[arg(long, value_enum, default_value = "auto")]
    pub color: ColorMode,
    #[arg(long, value_parser = clap::value_parser!(u16).range(16..=240))]
    pub width: Option<u16>,
    #[arg(
        long,
        default_value = "/etc/sgpu/welcome.json",
        help = "Optional public, administrator-owned login display settings"
    )]
    pub config: PathBuf,
    #[arg(
        long,
        help = "Login hook mode: print nothing when disabled or when another login screen is active"
    )]
    pub login: bool,
}

#[derive(Deserialize)]
#[serde(default)]
pub(crate) struct Config {
    pub title: String,
    pub notice_file: Option<PathBuf>,
    pub guide: String,
    pub hints: Vec<String>,
    /// Filesystems to show, in order; empty chooses them automatically.
    pub storage: Vec<String>,
    pub usage_ranking: bool,
    pub rules: Vec<String>,
    pub submit: Vec<String>,
    pub contact: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            title: String::new(),
            notice_file: None,
            guide: String::new(),
            hints: Vec::new(),
            storage: Vec::new(),
            usage_ranking: true,
            rules: Vec::new(),
            submit: Vec::new(),
            contact: String::new(),
        }
    }
}

fn public_file(path: &std::path::Path, limit: u64) -> Result<Vec<u8>> {
    let (bytes, st) = runtime::read_regular(path, limit, Some(0))?;
    // A root-run shared MOTD may publish only explicitly public admin text.
    if st.mode() & 0o022 != 0 || st.mode() & 0o004 == 0 {
        return Err("login text must be public and not writable by other accounts".into());
    }
    Ok(bytes)
}

/// Missing settings use defaults; `None` means the file exists but is unusable.
pub(crate) fn load_config(path: &std::path::Path) -> Option<Config> {
    match public_file(path, 8192) {
        Ok(bytes) => serde_json::from_slice::<Config>(&bytes).ok(),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Some(Config::default())
        }
        Err(_) => None,
    }
}

pub fn run(options: Options) -> Result<i32> {
    if options.login && crate::login::silenced(&Default::default()).is_some() {
        return Ok(0);
    }
    let config = load_config(&options.config);
    let notices = if options.scope == Scope::Personal {
        None
    } else {
        config
            .as_ref()
            .and_then(|c| c.notice_file.as_ref())
            .map(|path| public_file(path, 8192))
    };
    let width = options
        .width
        .or_else(|| {
            crossterm::terminal::size()
                .ok()
                .map(|s| s.0)
                .filter(|w| *w > 0)
        })
        .unwrap_or(80)
        .clamp(16, 240) as usize;
    let mut lines = Lines {
        text: String::new(),
        width,
        color: options.color.stdout(),
    };
    let config_bad = config.is_none();
    let config = config.unwrap_or_default();
    let snapshot = if options.login {
        runtime::read_trusted_snapshot(Some(30.0))
    } else {
        runtime::read_snapshot(Some(30.0))
    };
    let data = snapshot.and_then(|data| {
        let stamp = chrono::DateTime::parse_from_rfc3339(&data.ts)?;
        if !(-5.0..=30.0).contains(&(runtime::now() - stamp.timestamp_millis() as f64 / 1000.0)) {
            return Err("collector snapshot is stale".into());
        }
        Ok(data)
    });
    let identity = if options.scope == Scope::Cluster {
        None
    } else {
        runtime::user(runtime::euid()).map(|u| (runtime::euid(), u.name))
    };
    let host = data
        .as_ref()
        .ok()
        .and_then(|data| data.controller["hostname"].as_str().map(str::to_string))
        .or_else(|| runtime::hostname().ok())
        .unwrap_or_else(|| "cluster".into());
    let mut warnings = Vec::new();
    let mut active = Vec::new();
    if options.scope != Scope::Personal {
        if config_bad {
            warnings.push("  ! Login display settings unavailable");
        }
        match notices {
            Some(Ok(bytes)) => {
                active = notice_lines(
                    &String::from_utf8_lossy(&bytes),
                    chrono::Local::now().date_naive(),
                );
            }
            Some(Err(error))
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_none_or(|e| e.kind() != std::io::ErrorKind::NotFound) =>
            {
                warnings.push("  ! Administrator notice unavailable");
            }
            _ => (),
        }
    }
    render(
        &mut lines,
        &View {
            data: data.as_ref().ok(),
            config: &config,
            scope: options.scope,
            identity: identity.as_ref().map(|(uid, name)| (*uid, name.as_str())),
            host: host.split('.').next().unwrap_or(&host),
            notices: active,
            now: runtime::now(),
        },
    );
    for warning in warnings {
        lines.push(&[span(WARN, warning)]);
    }
    let _ = std::io::stdout().write_all(lines.text.as_bytes());
    // An unavailable collector must never prevent a login or start a query.
    Ok(0)
}

/// Text with an SGR code; an empty code is plain.
type Span = (&'static str, String);

const PLAIN: &str = "";
const BOLD: &str = "1";
const GREEN: &str = "32";
const YELLOW: &str = "33";
const PATH: &str = "35";
const GREY: &str = "90";
const LABEL: &str = "94";
const TITLE: &str = "1;36";
const OK: &str = "1;32";
const WARN: &str = "1;33";
const BAD: &str = "1;31";
/// Column where values start, and the width of rules and the usage box.
const INDENT: usize = 13;
const BOX: usize = 62;

fn span(code: &'static str, text: impl Into<String>) -> Span {
    (code, text.into())
}

fn cells(spans: &[Span]) -> usize {
    spans.iter().map(|(_, text)| text.width()).sum()
}

struct Lines {
    text: String,
    width: usize,
    color: bool,
}
impl Lines {
    fn push(&mut self, spans: &[Span]) {
        let safe: Vec<Span> = spans
            .iter()
            .map(|(code, text)| (*code, text.chars().filter(|c| !c.is_control()).collect()))
            .collect();
        let clip = cells(&safe) > self.width;
        let mut left = self.width;
        for (code, text) in safe {
            let last = clip && text.width() >= left;
            // The added blanks force the ellipsis when this span fits exactly.
            let shown = if last {
                terminal::cell(&(text + "  "), left, false)
            } else {
                text
            };
            left -= shown.width();
            if self.color && !code.is_empty() && !shown.is_empty() {
                self.text.push_str(&format!("\x1b[{code}m{shown}\x1b[0m"));
            } else {
                self.text.push_str(&shown);
            }
            if last {
                break;
            }
        }
        self.text.truncate(self.text.trim_end_matches(' ').len());
        self.text.push('\n');
    }
    fn blank(&mut self) {
        self.text.push('\n');
    }
    fn section(&mut self, title: &str) {
        let rule = "─".repeat(61usize.saturating_sub(title.width()).max(3));
        self.push(&[
            span(GREY, " ── "),
            span(TITLE, title),
            span(GREY, format!(" {rule}")),
        ]);
    }
    fn row(&mut self, label: &str, spans: Vec<Span>) {
        let gap = (INDENT - 2).saturating_sub(label.width()).max(1);
        let mut line = vec![
            span(PLAIN, "  "),
            span(LABEL, label),
            span(PLAIN, " ".repeat(gap)),
        ];
        line.extend(spans);
        self.push(&line);
    }
    /// Joins items with a grey dot and wraps them under the same label.
    fn list(&mut self, label: &str, lead: &[Span], items: Vec<Vec<Span>>) {
        let room = self.width.min(80).saturating_sub(INDENT);
        let indent = cells(lead);
        let mut line = lead.to_vec();
        let mut label = label;
        let mut used = false;
        for item in items {
            if used && cells(&line) + 3 + cells(&item) > room {
                self.row(label, std::mem::take(&mut line));
                line.push(span(PLAIN, " ".repeat(indent)));
                (label, used) = ("", false);
            }
            if used {
                line.push(span(GREY, " · "));
            }
            line.extend(item);
            used = true;
        }
        if used {
            self.row(label, line);
        }
    }
}

/// `30d`, `1d12h`, `1h35m` or `7m`.
pub(crate) fn dur(seconds: u64) -> String {
    let (d, h, m) = (seconds / 86400, seconds % 86400 / 3600, seconds % 3600 / 60);
    match (d, h, m) {
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h{m:02}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d{h:02}h"),
    }
}

fn bytes(value: f64, units: &[(&str, i32)]) -> String {
    let (unit, power) = units
        .iter()
        .find(|(_, power)| value >= 1024f64.powi(*power))
        .unwrap_or(&units[units.len() - 1]);
    format!("{:.1}{unit}", value / 1024f64.powi(*power))
}

fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn mine(job: &Job, uid: u32, user: &str) -> bool {
    if job.uid >= 0 {
        job.uid == i64::from(uid)
    } else {
        job.user == user
    }
}

/// Plain words for Slurm's pending reasons; 1 needs attention, 2 never starts.
fn hint(reason: &str) -> (String, u8) {
    let (text, level) = match reason {
        "Priority" => ("in queue", 0),
        "Resources" => ("no free GPU/CPU", 0),
        "Dependency" => ("after another job", 0),
        "BeginTime" => ("starts later", 0),
        "JobArrayTaskLimit" => ("array task limit", 0),
        "JobHeldUser" => ("held by you (scontrol release)", 1),
        "JobHeldAdmin" => ("held by admin", 1),
        "DependencyNeverSatisfied" => ("will never start: scancel it", 2),
        "PartitionTimeLimit" => ("time limit too long for partition", 2),
        "BadConstraints" => ("impossible request: check options", 2),
        r if r.starts_with("ReqNodeNotAvail") => ("requested node is down/reserved", 1),
        r if r.starts_with("QOSMax") || r.starts_with("QOSGrp") => ("over your QoS limit", 1),
        r if r.starts_with("AssocGrp") || r.starts_with("AssocMax") => {
            ("over your group/user limit", 1)
        }
        r => (r, 0),
    };
    (text.into(), level)
}

/// `/boot` matters to administrators only; their alerts still cover it.
fn everyday(volume: &Volume) -> bool {
    volume.mount != "/boot" && !volume.mount.starts_with("/boot/")
}

fn disks(data: &Snapshot, config: &Config, now: f64) -> Vec<Volume> {
    let mut found = host::volumes(&data.controller, now);
    if config.storage.is_empty() {
        found.retain(everyday);
        found.sort_by_key(|d| (d.mount != "/home", d.mount == "/"));
        found.truncate(4);
    } else {
        found.retain(|d| config.storage.contains(&d.mount));
        found.sort_by_key(|d| config.storage.iter().position(|m| *m == d.mount));
    }
    found
}

/// Load of the disk behind the first shown filesystem that has one.
fn busy(data: &Snapshot, disks: &[Volume]) -> Option<(String, f64, Option<f64>, f64)> {
    let filesystems = data.controller["filesystems"].as_array()?;
    let devices = data.controller["disks"].as_array()?;
    disks.iter().find_map(|disk| {
        let fs = filesystems
            .iter()
            .find(|fs| fs["mount"].as_str() == Some(&disk.mount))?;
        let name = fs["disk"].as_str()?;
        let device = devices.iter().find(|d| d["name"].as_str() == Some(name))?;
        let rate = |key: &str| json_number(&device[key]).unwrap_or(0.0);
        Some((
            disk.mount.clone(),
            json_number(&device["busy_pct"])?,
            json_number(&device["await_ms"]),
            (rate("read_bps") + rate("write_bps")) / 1048576.0,
        ))
    })
}

fn level(value: f64, busy: f64, alert: f64) -> usize {
    usize::from(value >= busy) + usize::from(value >= alert)
}

fn server(
    out: &mut Lines,
    data: &Snapshot,
    config: &Config,
    now: f64,
    free: Option<&rules::Capacity>,
) {
    let host = &data.controller;
    let metric = |key: &str| {
        json_number(&host[key])
            .filter(|_| json_number(&host["observed_at"]).is_some_and(|t| (now - t).abs() <= 45.0))
    };
    let load = metric("load1").zip(metric("cpu_online").filter(|v| *v > 0.0));
    let memory = metric("mem_used_bytes").zip(metric("mem_total_bytes").filter(|v| *v > 0.0));
    let disks = disks(data, config, now);
    let io = busy(data, &disks).filter(|_| metric("load1").is_some());
    let load_level = load.map(|(l, n)| level(l / n, 0.8, 1.5));
    let memory_level = memory.map(|(used, total)| level(used / total, 0.75, 0.9));
    let io_level = io.as_ref().map(|io| level(io.1, 70.0, 90.0));
    let io_word = |lv: usize| ["OK", "MODERATE", "BUSY"][lv];
    // A full system disk hurts everyone even where the site does not list it.
    let mut full = host::volumes(&data.controller, now);
    full.retain(|d| everyday(d) && d.fullest() >= 85.0);
    full.sort_by(|a, b| b.fullest().total_cmp(&a.fullest()));
    let fullest = disks
        .iter()
        .chain(&full)
        .map(|d| d.percent)
        .reduce(f64::max);
    let disk_level = fullest.map(|p| level(p, 80.0, 90.0));

    let mut badges: Vec<(String, usize)> = Vec::new();
    if let (Some((l, n)), Some(lv)) = (load, load_level) {
        badges.push((format!("LOAD {l:.0}/{n:.0}"), lv));
    }
    if let (Some((used, total)), Some(lv)) = (memory, memory_level) {
        badges.push((format!("MEM {:.0}%", 100.0 * used / total), lv));
    }
    if let (Some(io), Some(lv)) = (&io, io_level) {
        badges.push((format!("{} {}", io.0, io_word(lv)), lv));
    }
    if let (Some(p), Some(lv)) = (fullest, disk_level) {
        badges.push((format!("DISK {p:.0}%"), lv));
    }
    if let Some(free) = free {
        if !free.cpus.is_empty() {
            let cores: u32 = free.cpus.iter().map(|c| c.free).sum();
            let largest = free.cpus.iter().map(|c| c.largest).max().unwrap_or(0);
            let lv = usize::from(largest < 8) + usize::from(cores == 0);
            badges.push((format!("CPU {cores} free"), lv));
        }
        if !free.gpus.is_empty() && free.unknown.is_empty() {
            let count = free.startable;
            let lv = usize::from(count < 4) + usize::from(count == 0);
            badges.push((format!("GPU {count} free"), lv));
        }
    }
    let mut bar = vec![span(PLAIN, "  ")];
    for (index, (text, lv)) in badges.into_iter().enumerate() {
        if index > 0 {
            bar.push(span(PLAIN, "  "));
        }
        bar.push(if out.color {
            span(["1;97;42", "1;30;43", "1;97;41"][lv], format!(" {text} "))
        } else {
            span(PLAIN, format!("[{text}]"))
        });
    }
    if bar.len() > 1 {
        out.push(&bar);
    }
    let worst = [load_level, memory_level, io_level, disk_level]
        .into_iter()
        .flatten()
        .max();
    if let Some(io) = io.as_ref().filter(|_| io_level == Some(2)) {
        out.push(&[
            span(BAD, format!("  ▲ {} is overloaded: ", io.0)),
            span(
                YELLOW,
                "please avoid mass deletes / many small files for now.",
            ),
        ]);
    } else if load_level == Some(2) || memory_level == Some(2) {
        out.push(&[span(BAD, "  ▲ The server is under heavy load right now.")]);
    } else if worst == Some(0) && full.is_empty() {
        out.push(&[span(GREEN, "  ● Everything looks normal.")]);
    }
    let units = [("P", 5), ("T", 4), ("G", 3), ("M", 2)];
    for disk in full.iter().take(3) {
        let used = disk.fullest().floor();
        out.push(&[
            span(
                if used >= 95.0 { BAD } else { WARN },
                format!("  ▲ {} is {used:.0}% full", disk.mount),
            ),
            span(
                YELLOW,
                if disk.files.is_some_and(|files| files > disk.percent) {
                    " by number of files: please delete files you no longer need.".into()
                } else {
                    format!(
                        " ({} left): please delete files you no longer need.",
                        bytes(disk.available, &units)
                    )
                },
            ),
        ]);
    }
    if worst.is_none() {
        return;
    }
    out.blank();

    const TONE: [&str; 3] = [OK, WARN, BAD];
    out.section("Server");
    if let (Some((l, n)), Some(lv)) = (load, load_level) {
        let mut line = vec![
            span(TONE[lv], format!("{l:.0}")),
            span(GREY, format!(" on {n:.0} cores")),
        ];
        if let Some(up) = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|raw| raw.split('.').next()?.parse::<u64>().ok())
        {
            let (d, h) = (up / 86400, up % 86400 / 3600);
            let days = if d > 0 {
                format!("{d}d ")
            } else {
                String::new()
            };
            line.push(span(GREY, format!("   ·   up {days}{h}h")));
        }
        out.row("Load", line);
    }
    if let (Some((used, total)), Some(lv)) = (memory, memory_level) {
        let gib = |v: f64| format!("{:.0}", v / 1073741824.0);
        let mut line = vec![
            span(TONE[lv], gib(used)),
            span(PLAIN, format!(" / {} GB used", gib(total))),
        ];
        if let Some(swap) = metric("swap_used_bytes") {
            line.push(span(GREY, "   ·   "));
            line.push(span(PLAIN, "swap "));
            line.push(span(BOLD, gib(swap)));
            line.push(span(PLAIN, " GB"));
        }
        out.row("Memory", line);
    }
    if let (Some((mount, percent, wait, rate)), Some(lv)) = (&io, io_level) {
        let mut line = vec![
            span(TONE[lv], io_word(lv)),
            span(GREY, "   disk "),
            span(BOLD, format!("{percent:.0}%")),
            span(GREY, " busy · "),
        ];
        if let Some(wait) = wait {
            line.push(span(GREY, " wait "));
            line.push(span(BOLD, format!("{wait:.0}")));
            line.push(span(GREY, " ms · "));
        }
        line.push(span(BOLD, format!("{rate:.0}")));
        line.push(span(GREY, " MB/s"));
        out.row(&format!("{mount} I/O"), line);
    }
    let column = disks
        .iter()
        .map(|d| d.mount.width().min(20))
        .max()
        .unwrap_or(0)
        .max(6)
        + 1;
    for (index, disk) in disks.iter().enumerate() {
        let tone = [GREEN, WARN, BAD][level(disk.percent, 80.0, 90.0)];
        let filled = (disk.percent / 10.0).round() as usize;
        out.row(
            if index == 0 { "Storage" } else { "" },
            vec![
                span(PATH, terminal::cell(&disk.mount, column - 1, false) + " "),
                span(tone, "■".repeat(filled)),
                span(GREY, "·".repeat(10 - filled)),
                span(BOLD, format!("  {:>6}", bytes(disk.available, &units))),
                span(GREY, " / "),
                span(PLAIN, format!("{:>6}  free  ", bytes(disk.total, &units))),
                span(GREY, "("),
                span(tone, format!("{:.0}%", disk.percent)),
                span(GREY, " used)"),
            ],
        );
    }
    out.blank();
}

fn unavailable(node: &Node) -> bool {
    node.state.contains('*')
        || ["down", "drain", "fail", "maint", "unknown", "boot"]
            .iter()
            .any(|s| node.state.to_lowercase().contains(s))
}

fn capacity(out: &mut Lines, data: &Snapshot, free: Option<&rules::Capacity>) {
    let down: Vec<_> = data
        .nodes
        .iter()
        .filter(|node| unavailable(node))
        .map(|node| format!("{}({})", node.name, node.state))
        .collect();
    out.section("Free now on compute nodes");
    let Some(free) = free else {
        out.row(
            "",
            vec![span(
                WARN,
                "partition limits are not published yet: see sgpu",
            )],
        );
        if !down.is_empty() {
            out.row("Down", vec![span(WARN, down.join(", "))]);
        }
        out.blank();
        return;
    };
    for (index, cpu) in free.cpus.iter().take(3).enumerate() {
        let mut line = vec![
            span(if cpu.free > 0 { OK } else { BAD }, cpu.free.to_string()),
            span(PLAIN, format!(" / {} cores free ", cpu.total)),
            span(GREY, "· max "),
            span(BOLD, cpu.largest.to_string()),
            span(GREY, " on one node"),
        ];
        if free.cpus.len() > 1 {
            line.push(span(GREY, format!("  ({})", cpu.partition)));
        }
        out.row(if index == 0 { "CPU only" } else { "" }, line);
    }
    // One row per model: partitions matter for submission, not for what is free.
    let mut models = BTreeMap::<&str, (u32, u32, Option<u32>)>::new();
    for gpu in &free.gpus {
        let row = models.entry(gpu.model.as_str()).or_default();
        row.0 += gpu.free;
        row.1 += gpu.total;
        row.2 = row.2.max(gpu.vram_gib);
    }
    let mut models: Vec<_> = models.into_iter().collect();
    models.sort_by_key(|(name, row)| (Reverse(row.0), *name));
    for (index, pair) in models.chunks(2).enumerate() {
        let mut line = Vec::new();
        for (column, (name, (count, total, vram))) in pair.iter().enumerate() {
            if column > 0 {
                line.push(span(PLAIN, "   "));
            }
            let name = if name.is_empty() { "gpu" } else { name };
            let vram = vram.map(|v| format!("{v}G")).unwrap_or_default();
            line.push(span(PLAIN, terminal::cell(name, 13, false)));
            line.push(span(GREY, format!("{vram:>4}")));
            line.push(span(
                if *count > 0 { OK } else { GREY },
                format!("  {count:>2}"),
            ));
            line.push(span(GREY, format!(" / {total:<3}")));
        }
        out.row(if index == 0 { "GPUs" } else { "" }, line);
    }
    let note = |out: &mut Lines, text: String| out.row("", vec![span(GREY, text)]);
    if !free.gpus.is_empty() {
        note(
            out,
            "free = can start right now (CPUs + RAM included)".into(),
        );
    }
    let blocked: u32 = free.blocked.values().sum();
    if blocked > 0 {
        let nodes: Vec<_> = free.blocked.keys().cloned().collect();
        note(
            out,
            format!(
                "+ {blocked} idle GPU{} not startable: node out of CPUs/RAM ({})",
                if blocked == 1 { "" } else { "s" },
                nodes.join(", ")
            ),
        );
    }
    for (node, fits) in &free.shared {
        note(
            out,
            format!("{node}: only {fits} more GPU in total fit its CPUs/RAM"),
        );
    }
    let restricted: BTreeSet<_> = free
        .gpus
        .iter()
        .filter(|gpu| gpu.restricted && gpu.free > 0)
        .map(|gpu| gpu.partition.as_str())
        .collect();
    if !restricted.is_empty() {
        let names: Vec<_> = restricted.into_iter().collect();
        note(out, format!("restricted access: {}", names.join(", ")));
    }
    if !free.unknown.is_empty() {
        out.row(
            "",
            vec![span(
                WARN,
                format!("GPU use unknown on {}", free.unknown.join(", ")),
            )],
        );
    }
    if !down.is_empty() {
        out.row(
            "Down",
            vec![
                span(WARN, down.join(", ")),
                span(GREY, "  (not counted above)"),
            ],
        );
    }
    out.blank();
}

/// Processes of the executing account on this host, and their resident memory.
fn own_processes() -> (usize, f64) {
    let uid = runtime::euid();
    let mut count = 0;
    let mut pages = 0u64;
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let named = entry.file_name();
        if !named.as_encoded_bytes().iter().all(u8::is_ascii_digit)
            || !entry.metadata().is_ok_and(|st| st.uid() == uid)
        {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(entry.path().join("statm")) {
            count += 1;
            pages += raw
                .split(' ')
                .nth(1)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
        }
    }
    // SAFETY: sysconf reads one constant.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as f64;
    (count, pages as f64 * page / 1073741824.0)
}

fn tres(raw: &str, key: &str) -> Option<u64> {
    raw.split(',')
        .filter_map(|item| item.split_once('='))
        .find(|(name, _)| *name == key)
        .and_then(|(_, value)| value.parse().ok())
}

fn requested(job: &PendingJob) -> String {
    let raw = crate::scheduler::detail_field(&job.detail, "TresPerNode");
    match raw.strip_prefix("gres/").unwrap_or(&raw) {
        "" if job.gpu_count > 0 => format!("gpu:{}", job.gpu_count),
        "" if job.cpu_count > 0 => format!("{} CPU", job.cpu_count),
        gres => gres.into(),
    }
}

fn personal(out: &mut Lines, data: &Snapshot, uid: u32, user: &str, host: &str, now: f64) {
    out.section(&format!("You ({user})"));
    let mut running: Vec<_> = data.jobs.iter().filter(|j| mine(j, uid, user)).collect();
    let mut pending: Vec<_> = data.pending.iter().filter(|j| j.user == user).collect();
    // gpu_count is per node, and zero for some per-job requests.
    let asked: usize = running
        .iter()
        .map(|job| {
            let nodes = crate::scheduler::expand_nodes(&job.node).map_or(1, |n| n.len().max(1));
            job.gpu_count as usize * nodes
        })
        .sum();
    let held = data
        .nodes
        .iter()
        .flat_map(|node| &node.gpus)
        .filter(|gpu| gpu.has_user(user))
        .count();
    let gpus = asked.max(held);
    out.row(
        "Jobs",
        vec![
            span(
                if running.is_empty() { BOLD } else { OK },
                running.len().to_string(),
            ),
            span(PLAIN, " running "),
            span(GREY, format!("({gpus} GPU) · ")),
            span(
                if pending.is_empty() { BOLD } else { WARN },
                pending.len().to_string(),
            ),
            span(PLAIN, " pending"),
        ],
    );
    const SHOW: usize = 3;
    running.sort_by_key(|job| Entry::Running(job).left().unwrap_or(u64::MAX));
    pending.sort_by(|a, b| {
        hint(&b.reason)
            .1
            .cmp(&hint(&a.reason).1)
            .then_with(|| crate::quickview::natural(&a.jobid, &b.jobid))
    });
    let id = running
        .iter()
        .take(SHOW)
        .map(|j| j.jobid.width())
        .chain(pending.iter().take(SHOW).map(|j| j.jobid.width()))
        .max()
        .unwrap_or(0)
        .clamp(8, 17);
    let text = |raw: &str, width: usize| terminal::cell(raw, width, false) + " ";
    for (index, job) in running.iter().take(SHOW).enumerate() {
        let used = rules::duration(&job.elapsed);
        let limit = rules::duration(&job.time_limit);
        let left = Entry::Running(job).left();
        let near = left
            .zip(limit)
            .is_some_and(|(left, limit)| left < 3600 || left * 10 < limit);
        let time = format!(
            "{} / {}",
            used.map_or("?".into(), dur),
            limit.map_or("∞".into(), dur)
        );
        let mut line = vec![
            span(GREY, text(&job.jobid, id)),
            span(PLAIN, text(&job.jobname, 20)),
            span(PATH, text(&job.node, 8)),
            span(if near { WARN } else { PLAIN }, time),
        ];
        if near && let Some(left) = left {
            line.push(span(YELLOW, format!("  ends in {}", dur(left))));
        }
        out.row(if index == 0 { "Running" } else { "" }, line);
    }
    let more = |out: &mut Lines, count: usize, command: &str| {
        if count > SHOW {
            out.row(
                "",
                vec![span(GREY, format!("+ {} more   ({command})", count - SHOW))],
            );
        }
    };
    more(out, running.len(), "sgpu me");
    // The reason matters more than the end of a long name.
    let name = out
        .width
        .saturating_sub(INDENT + id + 1 + 17 + 31)
        .clamp(8, 20);
    for (index, job) in pending.iter().take(SHOW).enumerate() {
        let (reason, lv) = hint(&job.reason);
        let mut line = vec![
            span(GREY, text(&job.jobid, id)),
            span(PLAIN, text(&job.jobname, name)),
            span(YELLOW, text(&requested(job), 16)),
            span([GREY, YELLOW, BAD][usize::from(lv)], reason),
        ];
        if let Some(start) = rules::parse_timestamp(&job.start_time)
            .filter(|start| *start > now)
            .and_then(|start| chrono::DateTime::from_timestamp(start as i64, 0))
        {
            let start = start.with_timezone(&chrono::Local);
            let far = start.timestamp() as f64 - now > 86400.0;
            let shape = if far { " · ~%a %H:%M" } else { " · ~%H:%M" };
            line.push(span(GREY, start.format(shape).to_string()));
        }
        out.row(if index == 0 { "Pending" } else { "" }, line);
    }
    more(out, pending.len(), "chkqueue --mine");

    let policy = &data.policy;
    if policy.failures_fresh(now)
        && let Some(row) = policy.failures.iter().find(|r| r.uid == i64::from(uid))
    {
        let count =
            |names: &[&str]| -> u32 { names.iter().filter_map(|n| row.outcomes.get(*n)).sum() };
        let done = count(&["COMPLETED"]);
        let mut items = vec![vec![
            span(if done > 0 { OK } else { BOLD }, done.to_string()),
            span(PLAIN, " completed"),
        ]];
        for (names, label, tone) in [
            (
                &["FAILED", "NONZERO_EXIT", "BOOT_FAIL", "DEADLINE"][..],
                "failed",
                BAD,
            ),
            (&["TIMEOUT"], "timeout", BAD),
            (&["OUT_OF_MEMORY"], "out of memory", BAD),
            (&["NODE_FAIL"], "node fail", BAD),
            (&["CANCELLED", "PREEMPTED"], "cancelled", GREY),
        ] {
            let count = count(names);
            if count > 0 {
                items.push(vec![
                    span(tone, count.to_string()),
                    span(PLAIN, format!(" {label}")),
                ]);
            }
        }
        out.list("Last 24h", &[], items);
        if row.count > 0 {
            out.row(
                "",
                vec![
                    span(GREY, "latest problem: "),
                    span(PLAIN, format!("{} ", row.jobid)),
                    span(PLAIN, terminal::cell(&row.name, 20, false).trim_end()),
                    span(BAD, format!(" {}", row.outcome)),
                    span(GREY, "   → "),
                    span(YELLOW, "chkfail"),
                ],
            );
        }
    }
    if let Some(limits) = policy.limits.iter().find(|row| row.user == user) {
        let amounts = |raw: &str, units: &[(&str, &str)]| {
            units
                .iter()
                .filter_map(|(key, unit)| Some(format!("{} {unit}", tres(raw, key)?)))
                .collect::<Vec<_>>()
                .join(" · ")
        };
        let jobs = [
            (limits.max_jobs, "running"),
            (limits.max_submit, "submitted"),
        ];
        let jobs: Vec<_> = jobs
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, word)| format!("{count} {word}"))
            .collect();
        let all = [("cpu", "CPU"), ("gres/gpu", "GPU"), ("node", "node")];
        let mut label = "Limits";
        for (name, value) in [
            ("per job ", amounts(&limits.per_job, &all)),
            ("total   ", amounts(&limits.total, &all)),
            ("jobs    ", jobs.join(" / ")),
        ] {
            if !value.is_empty() {
                out.row(label, vec![span(GREY, name), span(BOLD, value)]);
                label = "";
            }
        }
    }
    let (count, memory) = own_processes();
    let heavy = memory >= 8.0;
    let place = format!("On {host}");
    out.row(
        if place.width() <= INDENT - 3 {
            &place
        } else {
            "On here"
        },
        vec![
            span(BOLD, count.to_string()),
            span(PLAIN, " processes "),
            span(GREY, "· "),
            span(if heavy { WARN } else { BOLD }, format!("{memory:.1}")),
            span(PLAIN, " GB RAM"),
        ],
    );
    if heavy && login_only(data, host) {
        out.row(
            "",
            vec![
                span(WARN, "→ "),
                span(
                    YELLOW,
                    format!("Do not compute on {host}: use sbatch / srun"),
                ),
            ],
        );
    }
    out.blank();
}

fn login_only(data: &Snapshot, host: &str) -> bool {
    !data.nodes.is_empty() && data.nodes.iter().all(|node| node.name != host)
}

/// Per-account use of one filesystem, from its quota accounting.
fn usage(out: &mut Lines, data: &Snapshot, config: &Config, user: &str, now: f64) {
    if !config.usage_ranking || out.width < BOX + 4 {
        return;
    }
    let shown = disks(data, config, now);
    let filesystems = data.controller["filesystems"].as_array();
    let Some((mount, mut people)) = shown.iter().find_map(|disk| {
        let fs = filesystems?
            .iter()
            .find(|fs| fs["mount"].as_str() == Some(&disk.mount))?;
        let people: Vec<_> = fs["quotas"]
            .as_object()?
            .iter()
            .filter(|(name, _)| !matches!(name.as_str(), "root" | "nobody"))
            .map(|(name, quota)| {
                let read = |key: &str| json_number(&quota[key]).unwrap_or(0.0).max(0.0) as u64;
                (name.as_str(), read("used_bytes"), read("files"))
            })
            .filter(|(_, size, files)| *size > 0 || *files > 0)
            .collect();
        (people.len() > 1).then_some((disk.mount.clone(), people))
    }) else {
        return;
    };
    let size = |v: u64| {
        bytes(
            v as f64,
            &[
                (" PiB", 5),
                (" TiB", 4),
                (" GiB", 3),
                (" MiB", 2),
                (" KiB", 1),
            ],
        )
    };
    let total = people.len();
    let cell = |spans: Vec<Span>, width: usize| {
        let mut line = vec![span(PLAIN, " ")];
        let pad = (width - 1).saturating_sub(cells(&spans));
        line.extend(spans);
        line.push(span(PLAIN, " ".repeat(pad)));
        line
    };
    let framed = |parts: Vec<Vec<Span>>| {
        let mut line = vec![span(GREY, "  │")];
        for part in parts {
            line.extend(part);
            line.push(span(GREY, "│"));
        }
        line
    };
    let title = format!(" {} usage ", terminal::cell(&mount, 24, false).trim_end());
    let stamp = json_number(&data.controller["storage_observed_at"])
        .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format(" as of %H:%M ")
                .to_string()
        })
        .unwrap_or_default();
    let fill = (BOX - 2).saturating_sub(title.width() + stamp.width());
    out.push(&[
        span(GREY, "  ┌─"),
        span(TITLE, title),
        span(GREY, format!("{}{stamp}─┐", "─".repeat(fill))),
    ]);
    people.sort_by_key(|p| (Reverse(p.1), p.0));
    let by_size = people.clone();
    people.sort_by_key(|p| (Reverse(p.2), p.0));
    let by_files = people;
    let rank = |rows: &[(&str, u64, u64)]| rows.iter().position(|p| p.0 == user);
    let mut line = vec![
        span(LABEL, "You "),
        span(OK, terminal::cell(user, 16, false).trim_end()),
    ];
    if let (Some(a), Some(b)) = (rank(&by_size), rank(&by_files)) {
        line.extend([
            span(BOLD, format!("  {}", size(by_size[a].1))),
            span(GREY, format!("  #{}/{total}  ·  ", a + 1)),
            span(BOLD, thousands(by_files[b].2)),
            span(PLAIN, " files"),
            span(GREY, format!("  #{}/{total}", b + 1)),
        ]);
    } else {
        line.push(span(GREY, format!("  nothing owned on {mount}")));
    }
    out.push(&framed(vec![cell(line, BOX)]));
    let (left, right) = (30, BOX - 31);
    let rule =
        |a: &str, b: &str, c: &str| format!("  {a}{}{b}{}{c}", "─".repeat(left), "─".repeat(right));
    out.push(&[span(GREY, rule("├", "┬", "┤"))]);
    out.push(&framed(vec![
        cell(vec![span(LABEL, "Top 5 by size")], left),
        cell(vec![span(LABEL, "Top 5 by files")], right),
    ]));
    for index in 0..total.min(5) {
        let entry = |name: &str, value: String, width: usize| {
            vec![
                span(GREY, format!("{}  ", index + 1)),
                span(
                    if name == user { OK } else { PLAIN },
                    terminal::cell(name, 13, false),
                ),
                span(BOLD, format!(" {value:>width$}")),
            ]
        };
        let (a, b) = (by_size[index], by_files[index]);
        out.push(&framed(vec![
            cell(entry(a.0, size(a.1), 10), left),
            cell(entry(b.0, thousands(b.2), 11), right),
        ]));
    }
    out.push(&[span(GREY, rule("└", "┴", "┘"))]);
    out.push(&[span(GREY, "  by file owner · files = files + folders")]);
    out.blank();
}

fn reference(out: &mut Lines, data: &Snapshot, config: &Config, user: Option<&str>) {
    let policy = &data.policy;
    let open: Vec<_> = policy
        .partitions
        .iter()
        .filter(|p| p.state == "UP" && !p.restricted)
        .collect();
    out.section("Slurm quick reference");
    let gpus = |p: &Partition| rules::partition_gpus(p, &data.nodes, &policy.partitions);
    // Without a default GPU partition the command must name one.
    let partition = open
        .iter()
        .filter(|p| !gpus(p).is_empty())
        .min_by_key(|p| !p.is_default);
    if let Some(partition) = partition {
        let place = if partition.is_default {
            String::new()
        } else {
            format!("-p {} ", partition.name)
        };
        let mut line = vec![span(YELLOW, format!("{place}--gres=gpu:1"))];
        if let Some(model) = gpus(partition)
            .into_iter()
            .filter(|(model, _)| !model.is_empty())
            .max_by_key(|(_, (_, vram))| *vram)
            .map(|(model, _)| model)
        {
            line.push(span(GREY, "   (specific model: "));
            line.push(span(YELLOW, format!("--gres=gpu:{model}:1")));
            line.push(span(GREY, ")"));
        }
        out.row("GPU job", line);
    }
    for note in config
        .submit
        .iter()
        .filter(|n| !n.trim().is_empty())
        .take(4)
    {
        out.row("", vec![span(GREY, note)]);
    }
    let gigabytes = |mb: u64| {
        if mb.is_multiple_of(1000) {
            mb / 1000
        } else {
            mb.div_ceil(1024)
        }
    };
    let shares = open
        .iter()
        .filter(|p| p.cpus_per_gpu > 0 || p.mem_per_gpu > 0)
        .take(6)
        .map(|p| {
            let mut share = Vec::new();
            if p.cpus_per_gpu > 0 {
                share.push(format!("{}c", p.cpus_per_gpu));
            }
            if p.mem_per_gpu > 0 {
                share.push(format!("{}G", gigabytes(p.mem_per_gpu)));
            }
            vec![
                span(PLAIN, format!("{} ", p.name)),
                span(BOLD, share.join("/")),
            ]
        })
        .collect();
    out.list("", &[span(GREY, "per GPU: ")], shares);
    if let Some(cpu) = open
        .iter()
        .find(|p| rules::cpu_only(p, &data.nodes, &policy.partitions))
    {
        let cores = if cpu.max_cpus_per_node > 0 {
            cpu.max_cpus_per_node
        } else {
            4
        };
        let mut limits = Vec::new();
        if cpu.max_cpus_per_node > 0 {
            limits.push(format!("max {cores} cores per node"));
        }
        if cpu.max_mem_per_cpu > 0 {
            limits.push(format!(
                "{} GB RAM per core",
                gigabytes(cpu.max_mem_per_cpu)
            ));
        }
        let mut line = vec![span(YELLOW, format!("-p {} -c {cores}", cpu.name))];
        if !limits.is_empty() {
            line.push(span(GREY, format!("   ({})", limits.join(", "))));
        }
        out.row("CPU job", line);
    }
    let mut times: Vec<_> = policy
        .qos
        .iter()
        .filter_map(|q| Some((rules::duration(&q.max_wall)?, q.name.as_str())))
        .collect();
    let mut flag = "--qos ";
    if times.is_empty() {
        flag = "-p ";
        times = open
            .iter()
            .filter_map(|p| Some((rules::duration(&p.max_time)?, p.name.as_str())))
            .collect();
    }
    times.sort();
    let times = times
        .into_iter()
        .take(8)
        .map(|(limit, name)| vec![span(PLAIN, format!("{name} ")), span(BOLD, dur(limit))])
        .collect();
    out.list("Time limit", &[span(YELLOW, flag)], times);
    let own = user
        .and_then(|user| policy.limits.iter().find(|row| row.user == user))
        .and_then(|row| tres(&row.per_job, "gres/gpu"));
    let mut lower = BTreeMap::<u32, Vec<&str>>::new();
    for qos in policy.qos.iter().filter(|q| q.gpus_per_job > 0) {
        if own.is_none_or(|own| u64::from(qos.gpus_per_job) < own) {
            lower.entry(qos.gpus_per_job).or_default().push(&qos.name);
        }
    }
    let lower: Vec<_> = lower
        .iter()
        .map(|(count, names)| format!("{}: up to {count}", names.join(" / ")))
        .collect();
    if let Some(own) = own.filter(|own| *own > 1) {
        let mut line = vec![
            span(PLAIN, "up to "),
            span(BOLD, own.to_string()),
            span(GREY, " per job"),
        ];
        if !lower.is_empty() {
            line.push(span(GREY, format!(" ({})", lower.join(" · "))));
        }
        out.row("2+ GPUs", line);
    } else if own.is_none() && !lower.is_empty() {
        out.row("2+ GPUs", vec![span(GREY, lower.join(" · "))]);
    }
    let tool = |name: &str, what: &str| vec![span(YELLOW, name), span(GREY, format!(" ({what})"))];
    out.list(
        "Status",
        &[],
        vec![
            tool("sgpu", "GPU monitor"),
            tool("chkgpu", "GPUs per user"),
            tool("sgpu guide", "limits"),
        ],
    );
    for tip in config.hints.iter().filter(|h| !h.trim().is_empty()).take(3) {
        out.row("", vec![span(GREY, tip)]);
    }
    if !config.guide.is_empty() {
        out.row("Guide", vec![span(PLAIN, &config.guide)]);
    }
    out.blank();
}

struct View<'a> {
    data: Option<&'a Snapshot>,
    config: &'a Config,
    scope: Scope,
    identity: Option<(u32, &'a str)>,
    host: &'a str,
    notices: Vec<String>,
    now: f64,
}

fn render(out: &mut Lines, view: &View) {
    let (config, now) = (view.config, view.now);
    let shared = view.scope != Scope::Personal;
    let user = view.identity.filter(|_| view.scope != Scope::Cluster);
    let name = if config.title.is_empty() {
        view.host
    } else {
        &config.title
    };
    let clock = chrono::DateTime::from_timestamp(now as i64, 0)
        .unwrap_or_default()
        .with_timezone(&chrono::Local);
    out.blank();
    let mut head = vec![
        span(TITLE, format!("  {name}")),
        span(GREY, "  ·  "),
        span(PLAIN, clock.format("%a %b %d  ").to_string()),
        span(BOLD, clock.format("%H:%M").to_string()),
    ];
    if let Some((_, user)) = user {
        head.push(span(GREY, "  ·  "));
        head.push(span(PLAIN, "Welcome, "));
        head.push(span(OK, user));
    }
    out.push(&head);
    out.blank();
    if let Some(data) = view.data {
        let scheduler_ok = data.errors.is_empty()
            && data.scheduler.error.is_empty()
            && data.nodes.iter().all(|n| n.scheduler_available);
        let free = (scheduler_ok && data.policy.fresh(now) && !data.policy.partitions.is_empty())
            .then(|| rules::capacity(&data.nodes, &data.policy));
        if shared {
            server(out, data, config, now, free.as_ref());
        }
        if !scheduler_ok {
            out.push(&[span(
                BAD,
                "  ▲ Scheduler unavailable: job and free GPU counts are unknown.",
            )]);
            out.blank();
        } else {
            if shared {
                capacity(out, data, free.as_ref());
            }
            match user {
                Some((uid, user)) => personal(out, data, uid, user, view.host, now),
                None if view.scope != Scope::Cluster => {
                    out.push(&[span(
                        WARN,
                        "  Personal summary unavailable: unknown account",
                    )]);
                    out.blank();
                }
                None => (),
            }
        }
        if shared {
            if let Some((_, user)) = user {
                usage(out, data, config, user, now);
            }
            reference(out, data, config, user.map(|(_, user)| user));
        }
    } else {
        out.push(&[span(
            WARN,
            "  ▲ Snapshot unavailable or older than 30s; try sgpu doctor",
        )]);
        out.blank();
    }
    if !shared {
        return;
    }
    let mut rules: Vec<_> = config
        .rules
        .iter()
        .filter(|rule| !rule.trim().is_empty())
        .cloned()
        .collect();
    if rules.is_empty() && view.data.is_some_and(|data| login_only(data, view.host)) {
        rules.push(format!(
            "{} is a login node: do not compute here. Use sbatch / srun.",
            view.host
        ));
    }
    if !rules.is_empty() {
        out.section("Rules");
        for rule in rules.iter().take(8) {
            out.push(&[span(PLAIN, format!("  {rule}"))]);
        }
        out.blank();
    }
    if !view.notices.is_empty() {
        out.section("Notice");
        for notice in &view.notices {
            out.push(&[span(WARN, format!("  {notice}"))]);
        }
        out.blank();
    }
    if !config.contact.is_empty() {
        out.section("Contact");
        let (who, note) = config
            .contact
            .split_once(" (")
            .map_or((config.contact.as_str(), String::new()), |(who, note)| {
                (who, format!("   ({note}"))
            });
        out.row("Admin", vec![span(OK, who), span(GREY, note)]);
        out.blank();
    }
}

fn notice_lines(raw: &str, today: chrono::NaiveDate) -> Vec<String> {
    raw.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            if let Some(rest) = line.strip_prefix("[until ") {
                let (date, text) = rest.split_once(']')?;
                let date = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
                (date >= today && !text.trim().is_empty()).then(|| text.trim().to_string())
            } else {
                Some(line.to_string())
            }
        })
        .take(3)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountLimits, Failures, Gpu, Policy, Qos};
    use serde_json::json;

    const NOW: f64 = 9200.0;

    fn sample() -> Snapshot {
        let job = |id: &str, uid, elapsed: &str| Job {
            jobid: id.into(),
            jobname: format!("name{id}"),
            uid,
            elapsed: elapsed.into(),
            time_limit: "04:00:00".into(),
            node: "gpu1".into(),
            gpu_count: 1,
            ..Default::default()
        };
        let quota = |size: f64, files: u64| json!({"used_bytes": size, "files": files});
        let tib = 1024f64.powi(4);
        Snapshot {
            nodes: vec![Node {
                name: "gpu1".into(),
                state: "mixed".into(),
                partition: "ada,cpu".into(),
                cpus: "48".into(),
                cpu_alloc: "12".into(),
                gres: "gpu:6000ada:4".into(),
                gres_used: "gpu:6000ada:2(IDX:0-1)".into(),
                scheduler_available: true,
                ..Default::default()
            }],
            jobs: vec![
                job("1", 1001, "03:30:00"),
                job("2", 1001, "01:00:00"),
                job("3", 1002, "03:59:00"),
            ],
            pending: vec![
                PendingJob {
                    jobid: "4".into(),
                    user: "alice".into(),
                    gpu_count: 2,
                    reason: "Priority".into(),
                    ..Default::default()
                },
                PendingJob {
                    jobid: "5".into(),
                    user: "alice".into(),
                    detail: "TresPerNode=gres/gpu:6000ada:1".into(),
                    reason: "DependencyNeverSatisfied".into(),
                    ..Default::default()
                },
            ],
            controller: json!({
                "hostname": "login1", "observed_at": NOW - 5.0, "storage_observed_at": NOW - 5.0,
                "load1": 5.0, "cpu_online": 24.0,
                "mem_used_bytes": 32.0 * 1024f64.powi(3), "mem_total_bytes": 314.0 * 1024f64.powi(3),
                "swap_used_bytes": 0.0,
                "disks": [{"name": "sda", "busy_pct": 95.0, "await_ms": 5.0, "read_bps": 1048576.0, "write_bps": 1048576.0}],
                "filesystems": [
                    {"mount": "/boot", "total_bytes": tib, "available_bytes": 0.0, "quotas": {}},
                    {"mount": "/", "total_bytes": tib, "available_bytes": tib / 2.0, "quotas": {}},
                    {"mount": "/home", "disk": "sda", "total_bytes": 10.0 * tib, "available_bytes": 4.0 * tib,
                     "quotas": {"alice": quota(tib, 1234567), "bob": quota(2.0 * tib, 5), "root": quota(9.0 * tib, 9)}}
                ]
            }),
            policy: Policy {
                observed_at: 9000.0,
                failures_observed_at: 9000.0,
                partitions: vec![
                    Partition {
                        name: "ada".into(),
                        state: "UP".into(),
                        cpus_per_gpu: 6,
                        mem_per_gpu: 25000,
                        ..Default::default()
                    },
                    Partition {
                        name: "cpu".into(),
                        state: "UP".into(),
                        max_cpus_per_node: 16,
                        max_mem_per_cpu: 3000,
                        ..Default::default()
                    },
                ],
                memory_scheduled: false,
                qos: vec![
                    Qos {
                        name: "short".into(),
                        max_wall: "12:00:00".into(),
                        gpus_per_job: 4,
                        ..Default::default()
                    },
                    Qos {
                        name: "long".into(),
                        max_wall: "3-00:00:00".into(),
                        ..Default::default()
                    },
                ],
                failures: vec![Failures {
                    uid: 1001,
                    count: 3,
                    jobid: "9".into(),
                    outcome: "OUT_OF_MEMORY".into(),
                    ended: 2000.0,
                    name: "fold".into(),
                    outcomes: BTreeMap::from([
                        ("OUT_OF_MEMORY".into(), 3),
                        ("COMPLETED".into(), 7),
                    ]),
                }],
                limits: vec![AccountLimits {
                    user: "alice".into(),
                    per_job: "cpu=48,gres/gpu=8,node=1".into(),
                    total: "cpu=100".into(),
                    max_jobs: 30,
                    max_submit: 100,
                }],
            },
            ..Default::default()
        }
    }

    fn show(
        data: Option<&Snapshot>,
        config: &Config,
        scope: Scope,
        who: (u32, &str),
        width: usize,
    ) -> String {
        let mut out = Lines {
            text: String::new(),
            width,
            color: false,
        };
        render(
            &mut out,
            &View {
                data,
                config,
                scope,
                identity: Some(who),
                host: "login1",
                notices: Vec::new(),
                now: NOW,
            },
        );
        out.text
    }

    #[test]
    fn full_screen_covers_server_capacity_account_and_reference() {
        let data = sample();
        let config = Config {
            contact: "Desk (questions)".into(),
            submit: vec!["skip -c".into()],
            ..Default::default()
        };
        let text = show(Some(&data), &config, Scope::All, (1001, "alice"), 100);
        for expected in [
            "Welcome, alice",
            "[LOAD 5/24]  [MEM 10%]  [/home BUSY]  [DISK 60%]  [CPU 16 free]  [GPU 2 free]",
            "/home is overloaded",
            "  /home I/O  BUSY   disk 95% busy ·  wait 5 ms · 2 MB/s",
            "  Storage    /home  ■■■■■■····    4.0T /  10.0T  free  (60% used)",
            "  CPU only   16 / 16 cores free · max 16 on one node",
            "  GPUs       6000ada             2 / 4",
            "  Jobs       2 running (2 GPU) · 2 pending",
            "  Running    1        name1                gpu1     3h30m / 4h  ends in 30m",
            "gpu:6000ada:1    will never start: scancel it",
            "gpu:2            in queue",
            "  Last 24h   7 completed · 3 out of memory",
            "latest problem: 9 fold OUT_OF_MEMORY   → chkfail",
            "  Limits     per job 48 CPU · 8 GPU · 1 node",
            "             jobs    30 running / 100 submitted",
            "  On login1 ",
            "You alice  1.0 TiB  #2/2  ·  1,234,567 files  #1/2",
            "  GPU job    -p ada --gres=gpu:1   (specific model: --gres=gpu:6000ada:1)",
            "             skip -c",
            "             per GPU: ada 6c/25G",
            "  CPU job    -p cpu -c 16   (max 16 cores per node, 3 GB RAM per core)",
            "  Time limit --qos short 12h · long 3d",
            "  2+ GPUs    up to 8 per job (short: up to 4)",
            "login1 is a login node: do not compute here.",
            "  Admin      Desk   (questions)",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert!(
            text.find("5        ") < text.find("4        "),
            "stuck jobs come first"
        );
        assert!(!text.contains("/boot") && !text.contains("name3") && !text.contains("root"));
        let frame: BTreeSet<_> = text
            .lines()
            .filter(|l| l.contains(['│', '┐', '┘', '┤']))
            .map(|l| l.width())
            .collect();
        assert_eq!(frame, BTreeSet::from([BOX + 4]));
    }

    #[test]
    fn scopes_keep_accounts_apart_and_settings_select_host_details() {
        let mut data = sample();
        let plain = Config::default();
        let shared = show(Some(&data), &plain, Scope::Cluster, (1001, "alice"), 100);
        for private in ["alice", "name1", "Last 24h", "Limits", "usage", "bob"] {
            assert!(!shared.contains(private), "{private}\n{shared}");
        }
        assert!(shared.contains("Server") && shared.contains("6000ada"));
        let own = show(Some(&data), &plain, Scope::Personal, (1001, "alice"), 100);
        assert!(own.contains("name1") && !own.contains("Server") && !own.contains("Rules"));
        let other = show(Some(&data), &plain, Scope::All, (1003, "carol"), 100);
        assert!(other.contains("0 running (0 GPU) · 0 pending"));
        assert!(other.contains("nothing owned on /home"));
        assert!(!other.contains("OUT_OF_MEMORY") && !other.contains("per job 48"));
        let chosen = Config {
            storage: vec!["/".into()],
            usage_ranking: false,
            rules: vec!["Be kind".into()],
            ..Default::default()
        };
        let text = show(Some(&data), &chosen, Scope::All, (1001, "alice"), 100);
        assert!(!text.contains("/home") && text.contains("[DISK 50%]") && text.contains("Be kind"));
        assert!(!text.contains("login node"));
        assert!(!text.contains("full"));
        // An unlisted system disk still warns, by space or by file count.
        let chosen = Config {
            storage: vec!["/home".into()],
            ..Default::default()
        };
        let mut crowded = sample();
        let system = &mut crowded.controller["filesystems"][1];
        system["available_bytes"] = json!(1024f64.powi(4) * 0.04);
        let text = show(Some(&crowded), &chosen, Scope::All, (1001, "alice"), 100);
        assert!(text.contains("[DISK 96%]"), "{text}");
        assert!(text.contains("▲ / is 96% full (41.0G left)"), "{text}");
        let system = &mut crowded.controller["filesystems"][1];
        system["available_bytes"] = json!(1024f64.powi(4));
        system["files_total"] = json!(100);
        system["files_available"] = json!(10);
        for width in 16..=90 {
            let text = show(Some(&crowded), &chosen, Scope::All, (1001, "alice"), width);
            assert!(text.lines().all(|line| line.width() <= width), "{text}");
        }
        let text = show(Some(&crowded), &chosen, Scope::All, (1001, "alice"), 100);
        assert!(
            text.contains("▲ / is 90% full by number of files"),
            "{text}"
        );
        // A per-job request leaves gpu_count empty; the allocation still counts.
        for job in &mut data.jobs {
            job.gpu_count = 0;
        }
        data.nodes[0].gpus = vec![Gpu {
            alloc_user: "alice".into(),
            ..Default::default()
        }];
        assert!(show(Some(&data), &plain, Scope::All, (1001, "alice"), 100).contains("(1 GPU)"));
        data.nodes[0].name = "login1".into();
        assert!(
            !show(Some(&data), &plain, Scope::All, (1001, "alice"), 100).contains("login node")
        );
    }

    #[test]
    fn missing_and_old_sources_never_look_current() {
        let plain = Config::default();
        let mut data = sample();
        data.nodes[0].gres_used.clear();
        let text = show(Some(&data), &plain, Scope::All, (1001, "alice"), 100);
        assert!(text.contains("GPU use unknown on gpu1") && !text.contains("[GPU"));
        data.policy.observed_at = 0.0;
        data.policy.failures_observed_at = 0.0;
        data.controller["observed_at"] = json!(NOW - 600.0);
        data.controller["storage_observed_at"] = json!(NOW - 6000.0);
        let text = show(Some(&data), &plain, Scope::All, (1001, "alice"), 100);
        for old in ["LOAD", "Storage", "/home", "Last 24h", "cores free"] {
            assert!(!text.contains(old), "{old}\n{text}");
        }
        assert!(text.contains("not published yet"));
        data.errors = "scheduler timeout".into();
        let text = show(Some(&data), &plain, Scope::All, (1001, "alice"), 100);
        assert!(text.contains("Scheduler unavailable") && !text.contains("running"));
        let contact = Config {
            contact: "Desk".into(),
            ..Default::default()
        };
        let text = show(None, &contact, Scope::All, (1001, "alice"), 100);
        assert!(text.contains("Snapshot unavailable") && text.contains("Desk"));
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 17).unwrap();
        assert_eq!(
            notice_lines(
                "# comment\n[until 2026-01-01] expired\n[until 2026-11-17] today\n[until bad] invalid\nhello\n",
                today
            ),
            ["today", "hello"]
        );
    }

    #[test]
    fn rows_fit_any_width_and_drop_control_characters() {
        let data = sample();
        let config = Config {
            title: "한글 긴 제목\x1b\r\n".into(),
            ..Default::default()
        };
        for width in 16..=90 {
            let text = show(Some(&data), &config, Scope::All, (1001, "alice"), width);
            assert!(
                text.lines().all(|line| line.width() <= width),
                "{width}\n{text}"
            );
            assert!(!text.contains(['\x1b', '\r']));
        }
        assert_eq!(
            (dur(0), dur(5700), dur(86400), dur(129600)),
            ("0m".into(), "1h35m".into(), "1d".into(), "1d12h".into())
        );
        assert_eq!(
            (thousands(5), thousands(1234567)),
            ("5".into(), "1,234,567".into())
        );
    }
}
