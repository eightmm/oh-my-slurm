use crate::{
    Result,
    job_view::Entry,
    model::{Job, Node, Snapshot, json_number},
    rules, runtime,
    terminal::{self, ColorMode, Tone},
};
use serde::Deserialize;
use std::{cmp::Reverse, io::Write, os::unix::fs::MetadataExt, path::PathBuf};
use unicode_width::UnicodeWidthStr;

const ENDING_SOON_SEC: u64 = 3600;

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

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Config {
    pub title: String,
    pub notice_file: Option<PathBuf>,
    pub guide: String,
    pub hints: Vec<String>,
    // Shown by `sgpu guide`, not at login.
    pub rules: Vec<String>,
    pub submit: Vec<String>,
    pub contact: String,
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
    render(
        &mut lines,
        data.as_ref().ok(),
        &config,
        options.scope,
        identity.as_ref().map(|(uid, name)| (*uid, name.as_str())),
        runtime::now(),
    );
    if options.scope != Scope::Personal {
        if config_bad {
            lines.push("! Login display settings unavailable", Tone::Busy);
        }
        if let Some(notices) = notices {
            match notices {
                Ok(bytes) => notice_lines(
                    &mut lines,
                    &String::from_utf8_lossy(&bytes),
                    chrono::Local::now().date_naive(),
                ),
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
                Err(_) => lines.push("! Administrator notice unavailable", Tone::Busy),
            }
        }
        if !config.guide.is_empty() {
            lines.push(&format!("Guide: {}", config.guide), Tone::Muted);
        }
        for hint in config
            .hints
            .iter()
            .filter(|hint| !hint.trim().is_empty())
            .take(3)
        {
            lines.push(hint, Tone::Muted);
        }
        lines.push(
            "Help: sgpu guide | Monitor: sgpu | Queue: chkqueue --mine",
            Tone::Value,
        );
    }
    let _ = std::io::stdout().write_all(lines.text.as_bytes());
    // An unavailable collector must never prevent a login or start a query.
    Ok(0)
}

struct Lines {
    text: String,
    width: usize,
    color: bool,
}
impl Lines {
    fn push(&mut self, raw: &str, tone: Tone) {
        let clipped = terminal::cell(raw, self.width, false);
        self.text
            .push_str(&terminal::paint(clipped.trim_end(), tone, self.color));
        self.text.push('\n');
    }
}

fn node_tone(node: &Node) -> Tone {
    if ["down", "drain", "fail", "maint", "unknown"]
        .iter()
        .any(|s| node.state.to_lowercase().contains(s))
    {
        Tone::Alert
    } else if node.stale || !node.error.is_empty() {
        Tone::Busy
    } else {
        Tone::Normal
    }
}

fn mine(job: &Job, uid: u32, user: &str) -> bool {
    if job.uid >= 0 {
        job.uid == i64::from(uid)
    } else {
        job.user == user
    }
}

/// Only problems the account owner can act on; silent when there are none.
fn attention(out: &mut Lines, data: &Snapshot, scheduler_ok: bool, uid: u32, user: &str, now: f64) {
    let policy = &data.policy;
    if policy.failures_fresh(now) {
        if let Some(row) = policy
            .failures
            .iter()
            .find(|row| row.uid == i64::from(uid) && row.count > 0)
        {
            out.push(
                &format!(
                    "! {} failed in 24h: latest #{} {} {} ago | chkfail",
                    jobs(row.count as usize),
                    row.jobid,
                    row.outcome,
                    rules::span((now - row.ended).max(0.0) as u64)
                ),
                Tone::Alert,
            );
        }
    } else if policy.failures_observed_at > 0.0 {
        out.push("Recent failures unknown | chkfail", Tone::Muted);
    }
    if !scheduler_ok {
        return;
    }
    let list = |items: &[String]| {
        let more = items.len().saturating_sub(2);
        let shown = items.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
        if more > 0 {
            format!("{shown}, +{more} more")
        } else {
            shown
        }
    };
    let mut ending: Vec<_> = data
        .jobs
        .iter()
        .filter(|job| mine(job, uid, user))
        .filter_map(|job| Some((Entry::Running(job).left()?, &job.jobid)))
        .filter(|(left, _)| *left < ENDING_SOON_SEC)
        .collect();
    ending.sort();
    if !ending.is_empty() {
        let items: Vec<_> = ending
            .iter()
            .map(|(left, id)| format!("#{id} in {}", rules::span(*left)))
            .collect();
        out.push(
            &format!(
                "! {} near the time limit: {}",
                jobs(items.len()),
                list(&items)
            ),
            Tone::Busy,
        );
    }
    let blocked: Vec<_> = data
        .pending
        .iter()
        .filter(|job| {
            job.user == user
                && [
                    "DependencyNeverSatisfied",
                    "BadConstraints",
                    "PartitionTimeLimit",
                    "JobHeldAdmin",
                ]
                .iter()
                .any(|reason| job.reason.starts_with(reason))
        })
        .map(|job| format!("#{} {}", job.jobid, job.reason))
        .collect();
    if !blocked.is_empty() {
        out.push(
            &format!(
                "! {} cannot start as submitted: {} | sgpu explain JOBID",
                jobs(blocked.len()),
                list(&blocked)
            ),
            Tone::Alert,
        );
    }
}

fn jobs(count: usize) -> String {
    format!("{count} job{}", if count == 1 { "" } else { "s" })
}

fn capacity(out: &mut Lines, data: &Snapshot) {
    let down: Vec<_> = data
        .nodes
        .iter()
        .filter(|node| matches!(node_tone(node), Tone::Alert) || node.state.contains('*'))
        .map(|node| format!("{} {}", node.name, node.state))
        .collect();
    if !down.is_empty() {
        out.push(
            &format!("! Unavailable nodes: {}", down.join(", ")),
            Tone::Alert,
        );
    }
    let capacity = rules::capacity(&data.nodes, &data.policy);
    let label = |gpu: &rules::Startable| {
        format!(
            "{}{}",
            if gpu.model.is_empty() {
                "gpu"
            } else {
                &gpu.model
            },
            gpu.vram_gib.map(|v| format!(" {v}G")).unwrap_or_default()
        )
    };
    let (free, full): (Vec<_>, Vec<_>) = capacity.gpus.iter().partition(|gpu| gpu.free > 0);
    if free.is_empty() && !full.is_empty() && capacity.unknown.is_empty() {
        out.push("No GPU can start a new job right now", Tone::Busy);
    }
    for gpu in free.iter().take(4) {
        let row = format!(
            "GPU {}: {}/{} free{}",
            label(gpu),
            gpu.free,
            gpu.total,
            if gpu.restricted {
                " (restricted partition)"
            } else {
                ""
            }
        );
        // A clipped command could still be copied and would be wrong.
        let command = crate::guide::submit(&gpu.partition, &gpu.model);
        let joined = format!("{row} | {command}");
        if joined.width() <= out.width {
            out.push(&joined, Tone::Good);
        } else {
            out.push(&row, Tone::Good);
            if command.width() + 2 <= out.width {
                out.push(&format!("  {command}"), Tone::Good);
            }
        }
    }
    let rest: Vec<_> = free
        .iter()
        .skip(4)
        .chain(&full)
        .map(|gpu| format!("{} {}/{}", label(gpu), gpu.free, gpu.total))
        .collect();
    if !rest.is_empty() {
        out.push(&format!("Other GPUs: {}", rest.join(", ")), Tone::Muted);
    }
    if !capacity.blocked.is_empty() {
        out.push(
            &format!(
                "{} idle GPU blocked by CPU/RAM on {}",
                capacity.blocked.values().sum::<u32>(),
                capacity
                    .blocked
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Tone::Muted,
        );
    }
    for (node, fits) in &capacity.shared {
        out.push(
            &format!("{node}: only {fits} more GPU in total fit its CPU/RAM"),
            Tone::Muted,
        );
    }
    if !capacity.unknown.is_empty() {
        out.push(
            &format!("! GPU use unknown on {}", capacity.unknown.join(", ")),
            Tone::Busy,
        );
    }
    for cpu in capacity.cpus.iter().take(2) {
        out.push(
            &format!(
                "CPU {}: {}/{} cores free{}",
                cpu.partition,
                cpu.free,
                cpu.total,
                if cpu.per_node > 0 {
                    format!(" | max {} per node", cpu.per_node)
                } else {
                    String::new()
                }
            ),
            Tone::Normal,
        );
    }
}

/// Used until the collector has published partition limits.
fn node_rows(out: &mut Lines, data: &Snapshot) {
    let mut nodes: Vec<_> = data.nodes.iter().collect();
    nodes.sort_by_key(|n| (!matches!(node_tone(n), Tone::Alert), !n.stale, &n.name));
    for node in nodes.iter().take(6) {
        let cpus = |raw: &str| {
            raw.parse::<u64>()
                .map(|n| n.to_string())
                .unwrap_or_else(|_| "?".into())
        };
        let gpu = if node.has_gpu {
            let count = node
                .gpus
                .len()
                .max(crate::scheduler::gpu_count(&node.gres) as usize);
            let allocated: u64 = node.jobs.iter().map(|job| u64::from(job.gpu_count)).sum();
            format!(
                " | GPU {allocated}/{} allocated",
                if count == 0 || allocated > count as u64 {
                    "?".into()
                } else {
                    count.to_string()
                }
            )
        } else {
            String::new()
        };
        out.push(
            &format!(
                "{}{} {} | CPU {}/{} allocated{}",
                if node.stale { "STALE " } else { "" },
                node.name,
                node.state,
                cpus(&node.cpu_alloc),
                cpus(&node.cpus),
                gpu
            ),
            node_tone(node),
        );
    }
    if nodes.len() > 6 {
        out.push(
            &format!("... {} more nodes: sgpu", nodes.len() - 6),
            Tone::Muted,
        );
    }
}

fn render(
    out: &mut Lines,
    data: Option<&Snapshot>,
    config: &Config,
    scope: Scope,
    identity: Option<(u32, &str)>,
    now: f64,
) {
    if scope != Scope::Personal {
        out.push(
            if config.title.is_empty() {
                "Oh My Slurm"
            } else {
                &config.title
            },
            Tone::Heading,
        );
    }
    let Some(data) = data else {
        out.push(
            "! Snapshot unavailable or older than 30s; try sgpu doctor",
            Tone::Busy,
        );
        return;
    };
    let scheduler_ok = data.errors.is_empty()
        && data.scheduler.error.is_empty()
        && data.nodes.iter().all(|n| n.scheduler_available);
    if scope != Scope::Cluster
        && let Some((uid, user)) = identity
    {
        attention(out, data, scheduler_ok, uid, user, now);
    }
    if scope != Scope::Personal {
        out.push(
            &format!(
                "{} | published {}",
                data.controller["hostname"].as_str().unwrap_or("cluster"),
                data.ts
            ),
            Tone::Muted,
        );
        if scheduler_ok {
            out.push(
                &format!(
                    "{} nodes | {} running | {} pending",
                    data.nodes.len(),
                    data.jobs.len(),
                    data.pending.len()
                ),
                Tone::Bold,
            );
            if data.policy.fresh(now) && !data.policy.partitions.is_empty() {
                capacity(out, data);
            } else {
                node_rows(out, data);
            }
        } else {
            out.push(
                "! Scheduler unavailable; current job/allocation counts are unknown",
                Tone::Alert,
            );
        }
        let fresh = data
            .nodes
            .iter()
            .filter(|n| !n.stale && n.error.is_empty())
            .count();
        out.push(
            &format!("Telemetry: {fresh}/{} nodes fresh", data.nodes.len()),
            if fresh == data.nodes.len() {
                Tone::Good
            } else {
                Tone::Busy
            },
        );
        if crate::users::storage_fresh(&data.controller, now) {
            let mut shown = 0;
            for fs in data.controller["filesystems"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if let (Some(used), Some(avail)) = (
                    json_number(&fs["used_bytes"]),
                    json_number(&fs["available_bytes"]),
                ) && used >= 0.0
                    && avail >= 0.0
                    && used + avail > 0.0
                    && used / (used + avail) >= 0.8
                {
                    out.push(
                        &format!(
                            "! Storage {}: {:.0}% used",
                            fs["mount"].as_str().unwrap_or("?"),
                            100.0 * used / (used + avail)
                        ),
                        if used / (used + avail) >= 0.9 {
                            Tone::Alert
                        } else {
                            Tone::Busy
                        },
                    );
                    shown += 1;
                    if shown == 3 {
                        out.push("Storage details: sgpu host", Tone::Muted);
                        break;
                    }
                }
            }
        }
    }
    if scope != Scope::Cluster && scheduler_ok {
        let Some((uid, user)) = identity else {
            out.push(
                "! Personal summary unavailable: account lookup failed",
                Tone::Busy,
            );
            return;
        };
        let running: Vec<_> = data
            .jobs
            .iter()
            .filter(|job| mine(job, uid, user))
            .collect();
        let mut pending: Vec<_> = data.pending.iter().filter(|j| j.user == user).collect();
        // gpu_count is per node, and zero for per-job requests such as --gpus.
        let requested: usize = running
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
        let gpus = match requested.max(held) {
            0 => String::new(),
            count => format!(" ({count} GPU)"),
        };
        pending.sort_by_key(|j| Reverse(j.priority.parse::<u64>().unwrap_or(0)));
        out.push(
            &format!(
                "My jobs ({user}): {} running{gpus} | {} pending",
                running.len(),
                pending.len()
            ),
            Tone::Mine,
        );
        for job in running.iter().take(2) {
            let left = Entry::Running(job)
                .left()
                .map(rules::span)
                .unwrap_or_else(|| "?".into());
            out.push(
                &format!(
                    "RUN #{} {} | CPU {} GPU {} | left {}",
                    job.jobid, job.jobname, job.cpu_count, job.gpu_count, left
                ),
                Tone::Good,
            );
        }
        for job in pending.iter().take(2) {
            out.push(
                &format!(
                    "WAIT #{} {} | {}",
                    job.jobid,
                    job.jobname,
                    rules::pending_reason(job)
                ),
                terminal::reason_tone(&job.reason),
            );
        }
        if running.len() > 2 || pending.len() > 2 {
            out.push("More: sgpu me | chkqueue --mine", Tone::Muted);
        }
    } else if scope == Scope::Personal && !scheduler_ok {
        out.push(
            "! Scheduler unavailable; personal job counts are unknown",
            Tone::Alert,
        );
    }
}

fn notice_lines(out: &mut Lines, raw: &str, today: chrono::NaiveDate) {
    for line in raw
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            if let Some(rest) = line.strip_prefix("[until ") {
                let (date, text) = rest.split_once(']')?;
                let date = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
                (date >= today && !text.trim().is_empty()).then_some(text.trim())
            } else {
                Some(line)
            }
        })
        .take(3)
    {
        out.push(&format!("Notice: {line}"), Tone::Busy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Failures, Partition, PendingJob, Policy};

    #[test]
    fn shared_and_personal_scopes_keep_accounts_states_and_terminal_width_distinct() {
        let data = Snapshot {
            nodes: vec![Node {
                name: "gpu1".into(),
                state: "mixed+planned".into(),
                gres: "gpu:h100:2".into(),
                jobs: vec![Job {
                    gpu_count: 1,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            jobs: vec![
                Job {
                    jobid: "1".into(),
                    user: "alice".into(),
                    uid: 1001,
                    jobname: "MY_JOB".into(),
                    ..Default::default()
                },
                Job {
                    jobid: "2".into(),
                    user: "alice".into(),
                    uid: 1002,
                    jobname: "OTHER_UID".into(),
                    ..Default::default()
                },
            ],
            pending: vec![PendingJob {
                jobid: "3".into(),
                user: "alice".into(),
                reason: "DependencyNeverSatisfied".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(matches!(node_tone(&data.nodes[0]), Tone::Normal));
        let mut out = Lines {
            text: String::new(),
            width: 120,
            color: false,
        };
        render(
            &mut out,
            Some(&data),
            &Config::default(),
            Scope::Cluster,
            Some((1001, "alice")),
            1000.0,
        );
        assert!(!out.text.contains("My jobs") && !out.text.contains("MY_JOB"));
        assert!(out.text.contains("GPU 1/2 allocated"));
        out.text.clear();
        render(
            &mut out,
            Some(&data),
            &Config::default(),
            Scope::Personal,
            Some((1001, "alice")),
            1000.0,
        );
        assert!(out.text.contains("1 running | 1 pending") && out.text.contains("MY_JOB"));
        assert!(!out.text.contains("OTHER_UID"));
        out.width = 16;
        out.text.clear();
        render(
            &mut out,
            Some(&data),
            &Config {
                title: "한글 긴 제목\x1b\r\n".into(),
                ..Default::default()
            },
            Scope::All,
            Some((1001, "alice")),
            1000.0,
        );
        assert!(out.text.lines().all(|l| l.width() <= 16));
        assert!(!out.text.contains(['\x1b', '\r']));
    }

    #[test]
    fn attention_is_personal_and_free_gpus_carry_a_command() {
        let job = |id: &str, uid, elapsed: &str| Job {
            jobid: id.into(),
            uid,
            elapsed: elapsed.into(),
            time_limit: "04:00:00".into(),
            node: "gpu[1-2]".into(),
            gpu_count: 1,
            ..Default::default()
        };
        let mut data = Snapshot {
            nodes: vec![Node {
                name: "gpu1".into(),
                state: "mixed".into(),
                partition: "ada".into(),
                cpus: "16".into(),
                cpu_alloc: "4".into(),
                gres: "gpu:6000ada:4".into(),
                gres_used: "gpu:6000ada:2(IDX:0-1)".into(),
                ..Default::default()
            }],
            jobs: vec![
                job("1", 1001, "03:30:00"),
                job("2", 1001, "01:00:00"),
                job("3", 1002, "03:59:00"),
            ],
            pending: vec![PendingJob {
                jobid: "4".into(),
                user: "alice".into(),
                reason: "DependencyNeverSatisfied".into(),
                ..Default::default()
            }],
            policy: Policy {
                observed_at: 9000.0,
                failures_observed_at: 9000.0,
                partitions: vec![Partition {
                    name: "ada".into(),
                    state: "UP".into(),
                    cpus_per_gpu: 6,
                    ..Default::default()
                }],
                failures: vec![Failures {
                    uid: 1001,
                    count: 3,
                    jobid: "9".into(),
                    outcome: "OUT_OF_MEMORY".into(),
                    ended: 2000.0,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let show = |data: &Snapshot, scope, identity, now| {
            let mut out = Lines {
                text: String::new(),
                width: 120,
                color: false,
            };
            render(
                &mut out,
                Some(data),
                &Config::default(),
                scope,
                Some(identity),
                now,
            );
            out.text
        };
        let text = show(&data, Scope::All, (1001, "alice"), 9200.0);
        for expected in [
            "! 3 jobs failed in 24h: latest #9 OUT_OF_MEMORY 2.0h ago | chkfail",
            "! 1 job near the time limit: #1 in 30m",
            "! 1 job cannot start as submitted: #4 DependencyNeverSatisfied",
            "GPU 6000ada: 2/4 free | sbatch -p ada --gres=gpu:6000ada:1 job.sh",
            "2 running (4 GPU) | 1 pending",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert!(text.find("failed in 24h") < text.find("GPU 6000ada"));
        for private in [
            show(&data, Scope::Cluster, (1001, "alice"), 9200.0),
            show(&data, Scope::All, (1003, "bob"), 9200.0),
        ] {
            assert!(!private.contains("failed") && !private.contains("time limit"));
            assert!(!private.contains("cannot start as submitted"));
        }
        let old = show(&data, Scope::All, (1001, "alice"), 20000.0);
        assert!(old.contains("Recent failures unknown"));
        assert!(old.contains("allocated") && !old.contains("sbatch"));
        for width in [40, 60, 72] {
            let mut out = Lines {
                text: String::new(),
                width,
                color: false,
            };
            capacity(&mut out, &data);
            assert!(out.text.contains("2/4 free"));
            for line in out.text.lines().filter(|line| line.contains("sbatch")) {
                assert!(line.ends_with("job.sh"), "{line}");
            }
        }
        data.jobs[1].gpu_count = 0;
        data.jobs[0].gpu_count = 0;
        data.nodes[0].gpus = vec![crate::model::Gpu {
            alloc_jobid: "77".into(),
            alloc_user: "alice".into(),
            ..Default::default()
        }];
        assert!(show(&data, Scope::All, (1001, "alice"), 9200.0).contains("2 running (1 GPU) |"));
        data.nodes[0].gres_used.clear();
        let unknown = show(&data, Scope::Cluster, (1001, "alice"), 9200.0);
        assert!(unknown.contains("GPU use unknown on gpu1") && !unknown.contains("No GPU"));
    }

    #[test]
    fn expired_notices_and_failed_scheduler_never_claim_current_totals() {
        let mut out = Lines {
            text: String::new(),
            width: 100,
            color: false,
        };
        let data = Snapshot {
            errors: "scheduler timeout".into(),
            ..Default::default()
        };
        render(
            &mut out,
            Some(&data),
            &Config::default(),
            Scope::All,
            Some((1001, "alice")),
            1000.0,
        );
        assert!(out.text.contains("Scheduler unavailable"));
        assert!(!out.text.contains("0 running") && !out.text.contains("My jobs"));
        out.text.clear();
        notice_lines(
            &mut out,
            "# comment\n[until 2026-01-01] expired\n[until 2026-11-17] today\n[until bad] invalid\nhello\n",
            chrono::NaiveDate::from_ymd_opt(2026, 11, 17).unwrap(),
        );
        assert!(out.text.contains("today") && out.text.contains("hello"));
        assert!(!out.text.contains("expired") && !out.text.contains("invalid"));
    }
}
