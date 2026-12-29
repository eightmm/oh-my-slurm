use crate::{
    model::{Gpu, Job, Node, Partition, PendingJob, Policy, json_number, number},
    runtime, scheduler,
};
use chrono::{Local, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    Busy,
    Parked,
    Idle,
    Free,
    Rogue,
    Unknown,
}

pub fn ignored_users() -> BTreeSet<String> {
    std::env::var("SLURM_GPU_TUI_ROGUE_IGNORE")
        .unwrap_or_else(|_| "root,gdm,xdm".into())
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn classify(gpu: &Gpu, ignored: &BTreeSet<String>) -> Class {
    let real = gpu.users.iter().any(|u| !ignored.contains(u));
    if real && !gpu.has_alloc() {
        return Class::Rogue;
    }
    let Some(util) = number(&gpu.util) else {
        return Class::Unknown;
    };
    if util > 5.0 {
        return Class::Busy;
    }
    if number(&gpu.mem_used)
        .zip(number(&gpu.mem_total))
        .is_some_and(|(used, total)| total > 0.0 && used / total >= 0.3)
    {
        return Class::Parked;
    }
    if gpu.has_alloc() || real {
        return Class::Idle;
    }
    Class::Free
}

pub fn scheduler_current(node: &Node) -> bool {
    node.scheduler_available && node.scheduler_age_sec <= 30.0
}
pub fn schedulable(node: &Node) -> bool {
    !node.stale
        && node.error.is_empty()
        && scheduler_current(node)
        && (node.state.is_empty() || accepting(&node.state))
}

pub fn spare_cpus(node: &Node) -> Option<u32> {
    let size = if node.cpus_usable.is_empty() {
        &node.cpus
    } else {
        &node.cpus_usable
    };
    Some(
        size.parse::<u32>()
            .ok()?
            .saturating_sub(node.cpu_alloc.parse().ok()?),
    )
}

pub fn spare_ram(node: &Node) -> Option<u64> {
    let reserved = if node.mem_reserved.is_empty() {
        0
    } else {
        node.mem_reserved.parse::<u64>().ok()?
    };
    Some(
        node.scheduler_mem_total
            .parse::<u64>()
            .ok()?
            .saturating_sub(reserved)
            .saturating_sub(node.mem_alloc.parse().ok()?),
    )
}

// Missing slot IDs must not turn an allocation into free GPUs or a rogue process.
pub fn reliable_allocations(node: &Node) -> bool {
    if !scheduler_current(node) || node.stale || !node.error.is_empty() {
        return false;
    }
    let mapped = node.gpus.iter().filter(|g| g.has_alloc()).count();
    if scheduler::gpu_count(&node.gres_used) as usize > mapped {
        return false;
    }
    !node.jobs.iter().any(|job| {
        job.gpu_count > 0
            && node.gpus.iter().filter(|g| g.has_job(&job.jobid)).count() < job.gpu_count as usize
    })
}

pub fn job_gpus(job: &Job, nodes: &[Node]) -> usize {
    let mapped = nodes
        .iter()
        .flat_map(|n| &n.gpus)
        .filter(|g| g.has_job(&job.jobid))
        .count();
    if mapped > 0 {
        return mapped;
    }
    let actual = nodes
        .iter()
        .flat_map(|n| &n.jobs)
        .filter(|j| j.jobid == job.jobid)
        .map(|j| j.gpu_count as usize)
        .sum::<usize>();
    if actual > 0 {
        return actual;
    }
    job.gpu_count as usize * scheduler::expand_nodes(&job.node).map_or(1, |n| n.len().max(1))
}

/// Scheduler state only: true when Slurm may place new work on the node.
pub fn accepting(state: &str) -> bool {
    let state = state.to_ascii_lowercase();
    !state.contains('*')
        && ![
            "down", "drain", "fail", "maint", "reserv", "power", "reboot", "unknown",
        ]
        .iter()
        .any(|flag| state.contains(flag))
        && matches!(
            // `mixed-` is planned by backfill: free by allocation, like `planned`.
            state.split('+').next().unwrap_or("").trim_end_matches('-'),
            "idle" | "mix" | "mixed" | "alloc" | "allocated" | "planned"
        )
}

pub fn telemetry_fresh(stamp: f64, now: f64) -> bool {
    stamp > 0.0
        && (-5.0..=runtime::env_seconds("SLURM_GPU_TUI_TELEMETRY_SEC", 10.0, 1.0)
            .mul_add(2.0, 0.0)
            .max(30.0))
            .contains(&(now - stamp))
}

pub fn health(gpu: &Gpu, now: f64) -> (String, u8) {
    let mut flags = Vec::new();
    let mut severity = 0;
    let fresh = telemetry_fresh(gpu.health_observed_at, now);
    if fresh {
        match gpu.recovery_action.to_lowercase().as_str() {
            "" | "none" => (),
            "reboot" => {
                flags.push("REBOOT".into());
                severity = 2;
            }
            "reset" => {
                flags.push("RESET".into());
                severity = 2;
            }
            _ => {
                flags.push("DRAIN".into());
                severity = 2;
            }
        }
        if gpu.clock_reasons.contains("thermal") {
            flags.push("THERMAL".into());
            severity = 2;
        } else if ["hw-slowdown", "power-brake"]
            .iter()
            .any(|s| gpu.clock_reasons.contains(s))
        {
            flags.push("SLOW".into());
            severity = severity.max(1);
        } else if gpu.clock_reasons.contains("power-cap") {
            flags.push("CAP".into());
        }
    }
    let temp = number(&gpu.temp);
    let ecc = number(&gpu.ecc);
    if temp.is_some_and(|v| v >= 85.0) {
        flags.push("HOT".into());
        severity = severity.max(1);
    }
    if let Some(ecc) = ecc.filter(|v| *v > 0.0) {
        flags.push(format!("ECC:{ecc:.0}"));
        severity = severity.max(1);
    }
    if flags.is_empty() {
        (
            if temp.is_some() || ecc.is_some() || fresh {
                "OK"
            } else {
                "—"
            }
            .into(),
            severity,
        )
    } else {
        (flags.join("/"), severity)
    }
}

pub fn classes(node: &Node, now: f64) -> Vec<Class> {
    let ignored = ignored_users();
    classes_with_ignored(node, now, &ignored)
}

pub(crate) fn classes_with_ignored(
    node: &Node,
    now: f64,
    ignored: &BTreeSet<String>,
) -> Vec<Class> {
    let reliable = reliable_allocations(node);
    node.gpus
        .iter()
        .map(|gpu| {
            if node.stale {
                return Class::Unknown;
            }
            let class = classify(gpu, ignored);
            if (!reliable && matches!(class, Class::Free | Class::Rogue))
                || (class == Class::Free && (!schedulable(node) || health(gpu, now).1 == 2))
            {
                Class::Unknown
            } else {
                class
            }
        })
        .collect()
}

pub fn duration(raw: &str) -> Option<u64> {
    let (days, time) = raw
        .split_once('-')
        .map(|(d, t)| Some((d.parse::<u64>().ok()?, t)))
        .unwrap_or(Some((0, raw)))?;
    let p: Vec<_> = time
        .split(':')
        .map(str::parse::<u64>)
        .collect::<std::result::Result<_, _>>()
        .ok()?;
    let seconds = match p.as_slice() {
        [hours, minutes, seconds] => hours
            .checked_mul(3600)?
            .checked_add(minutes.checked_mul(60)?)?
            .checked_add(*seconds)?,
        [minutes, seconds] => minutes.checked_mul(60)?.checked_add(*seconds)?,
        _ => return None,
    };
    days.checked_mul(86400)?.checked_add(seconds)
}

pub fn span(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{:.1}h", seconds as f64 / 3600.0)
    } else if seconds >= 60 {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

pub fn parse_timestamp(raw: &str) -> Option<f64> {
    NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S")
        .ok()
        .and_then(|n| Local.from_local_datetime(&n).earliest())
        .map(|d| d.timestamp() as f64)
}

pub fn pending_wait(job: &PendingJob, now: f64) -> Option<f64> {
    parse_timestamp(&job.submit_time).map(|s| (now - s).max(0.0))
}

pub fn pending_reason(job: &PendingJob) -> String {
    if job.reason.starts_with("Dependency")
        && !matches!(job.dependency.as_str(), "" | "None" | "(null)")
    {
        format!("{} {}", job.reason, job.dependency)
    } else if (job.reason.starts_with("QOS") || job.reason.starts_with("Assoc"))
        && !job.qos.is_empty()
    {
        format!("{} [{}]", job.reason, job.qos)
    } else {
        job.reason.clone()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Waste {
    pub node: String,
    pub gpu: String,
    pub kind: String,
    pub sec: u64,
    pub user: String,
    pub jobid: String,
}

pub fn waste(nodes: &[Node], minimum: u64) -> Vec<Waste> {
    let ignored = ignored_users();
    let mut out = Vec::new();
    for node in nodes.iter().filter(|n| reliable_allocations(n)) {
        for gpu in &node.gpus {
            let real: Vec<_> = gpu
                .users
                .iter()
                .filter(|u| !ignored.contains(*u))
                .cloned()
                .collect();
            let alloc_users = gpu.alloc_users_display();
            let alloc_jobs = gpu.alloc_jobs_display();
            let (kind, sec, user, jobid) = if !real.is_empty() && !gpu.has_alloc() {
                let jobid = node
                    .jobs
                    .iter()
                    .find(|j| j.gpu_count == 0 && real.contains(&j.user))
                    .map(|j| j.jobid.clone())
                    .unwrap_or_default();
                (
                    if jobid.is_empty() { "rogue" } else { "no-gres" },
                    0,
                    real.join(","),
                    jobid,
                )
            } else if gpu.idle_sec >= minimum {
                ("idle", gpu.idle_sec, alloc_users, alloc_jobs)
            } else if gpu.parked_sec >= minimum {
                (
                    "parked",
                    gpu.parked_sec,
                    if alloc_users.is_empty() {
                        gpu.users.join(",")
                    } else {
                        alloc_users
                    },
                    alloc_jobs,
                )
            } else {
                continue;
            };
            out.push(Waste {
                node: node.name.clone(),
                gpu: gpu.index.clone(),
                kind: kind.into(),
                sec,
                user,
                jobid,
            });
        }
    }
    out.sort_by(|a, b| {
        let key = |w: &Waste| !matches!(w.kind.as_str(), "rogue" | "no-gres");
        key(a)
            .cmp(&key(b))
            .then(b.sec.cmp(&a.sec))
            .then(a.node.cmp(&b.node))
    });
    out
}

pub fn resource_summary(job: &Job, nodes: &[Node], now: f64) -> BTreeMap<String, f64> {
    let expected = scheduler::expand_nodes(&job.node).unwrap_or_default();
    let mut out = BTreeMap::from([
        ("expected_nodes".into(), expected.len() as f64),
        ("sampled_nodes".into(), 0.0),
    ]);
    for (name, raw) in &job.telemetry {
        if !expected.contains(name)
            || !nodes.iter().any(|n| {
                n.name == *name
                    && !n.stale
                    && n.error.is_empty()
                    && n.scheduler_available
                    && n.scheduler_age_sec <= 30.0
            })
            || !json_number(&raw["observed_at"]).is_some_and(|stamp| telemetry_fresh(stamp, now))
        {
            continue;
        }
        let sample = crate::node_telemetry::clean_sample(raw);
        if sample.as_object().map_or(0, |m| m.len()) <= 1 {
            continue;
        }
        *out.get_mut("sampled_nodes").unwrap() += 1.0;
        for key in [
            "cpu_cores",
            "mem_current_mib",
            "mem_peak_mib",
            "mem_limit_mib",
            "oom_kill",
            "vram_mib",
            "io_read_bps",
            "io_write_bps",
        ] {
            if let Some(v) = json_number(&sample[key]) {
                *out.entry(key.into()).or_default() += v;
                *out.entry(format!("{key}_nodes")).or_default() += 1.0;
            }
        }
    }
    out
}

/// Whether a Slurm GRES type names this driver product: `6000pro_maxq` matches
/// `RTX PRO 6000 ... Max-Q`, but `a100` must not match `NVIDIA H100`.
pub fn model_matches(label: &str, product: &str) -> bool {
    let normalize = |value: &str| {
        value
            .to_lowercase()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
    };
    let needle = normalize(label);
    if !needle.is_empty()
        && product
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w.eq_ignore_ascii_case(&needle))
    {
        return true;
    }
    let product = normalize(product);
    if needle.is_empty() {
        return false;
    }
    if product.match_indices(&needle).any(|(i, _)| {
        let before = product[..i].chars().next_back();
        let after = product[i + needle.len()..].chars().next();
        !(needle.starts_with(|c: char| c.is_ascii_digit())
            && before.is_some_and(|c| c.is_ascii_digit())
            || needle.ends_with(|c: char| c.is_ascii_digit())
                && after.is_some_and(|c| c.is_ascii_digit()))
    }) {
        return true;
    }
    let mut words = vec![String::new()];
    for c in label.to_lowercase().chars() {
        let word = words.last_mut().unwrap();
        if !c.is_ascii_alphanumeric() {
            words.push(String::new());
        } else if c.is_ascii_alphabetic()
            && !word.is_empty()
            && word.chars().all(|p| p.is_ascii_digit())
        {
            words.push(c.into());
        } else {
            word.push(c);
        }
    }
    words.retain(|word| !word.is_empty());
    words.len() > 1 && words.iter().all(|word| product.contains(word.as_str()))
}

/// GPU counts by GRES type; untyped GPUs use an empty type.
pub fn typed_gpus(gres: &str) -> BTreeMap<String, u32> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"(?:^|,)gpu(?::(\(null\)|[^,:()]+))?:([0-9]+)(?:[(,]|$)").unwrap()
    });
    // Drop `(S:0-1)` / `(IDX:0,2)` groups first; their commas are not separators.
    let mut plain = String::new();
    let mut rest = gres;
    while let Some(start) = rest.find('(') {
        if rest[start..].starts_with("(null)") {
            plain.push_str(&rest[..start + 6]);
            rest = &rest[start + 6..];
            continue;
        }
        plain.push_str(&rest[..start]);
        rest = rest[start..]
            .find(')')
            .map_or("", |end| &rest[start + end + 1..]);
    }
    plain.push_str(rest);
    let mut out = BTreeMap::new();
    for part in plain.split(',') {
        if let Some(found) = re.captures(part)
            && let Ok(count) = found[2].parse::<u32>()
        {
            let kind = found.get(1).map_or("", |m| m.as_str());
            *out.entry(if kind == "(null)" { "" } else { kind }.to_string())
                .or_default() += count;
        }
    }
    out
}

fn member(node: &Node, partition: &Partition) -> bool {
    node.partition.split(',').any(|name| name == partition.name)
}

/// Partitions that hand out a node's GPUs. A node can also sit in a CPU-only
/// partition, recognizable by lacking the per-GPU defaults another one sets.
fn gpu_partitions<'a>(node: &Node, partitions: &'a [Partition]) -> Vec<&'a Partition> {
    if typed_gpus(&node.gres).is_empty() {
        return Vec::new();
    }
    let defaults = |p: &Partition| p.cpus_per_gpu > 0 || p.mem_per_gpu > 0;
    let mut found: Vec<_> = partitions.iter().filter(|p| member(node, p)).collect();
    if found.iter().any(|p| defaults(p)) {
        found.retain(|p| defaults(p));
    }
    found
}

/// One partition per node, so shared nodes are counted once.
fn gpu_partition<'a>(
    node: &Node,
    nodes: &[Node],
    partitions: &'a [Partition],
) -> Option<&'a Partition> {
    gpu_partitions(node, partitions)
        .into_iter()
        .min_by_key(|p| {
            (
                p.state != "UP",
                p.restricted,
                // Without defaults, prefer a partition made of GPU nodes only.
                nodes
                    .iter()
                    .any(|n| member(n, p) && typed_gpus(&n.gres).is_empty()),
                !p.is_default,
            )
        })
}

pub fn cpu_only(partition: &Partition, nodes: &[Node], partitions: &[Partition]) -> bool {
    let mut members = nodes.iter().filter(|n| member(n, partition)).peekable();
    members.peek().is_some()
        && !members.any(|n| {
            gpu_partitions(n, partitions)
                .iter()
                .any(|p| p.name == partition.name)
        })
}

fn vram_gib(node: &Node, model: &str) -> Option<u32> {
    let mib = node
        .gpus
        .iter()
        .filter(|gpu| !model.is_empty() && model_matches(model, &gpu.name))
        .filter_map(|gpu| number(&gpu.mem_total))
        .fold(0.0, f64::max);
    (mib > 0.0).then(|| (mib / 1024.0).round() as u32)
}

/// Every GPU a partition can hand out, including nodes it shares with others.
pub fn partition_gpus(
    partition: &Partition,
    nodes: &[Node],
    partitions: &[Partition],
) -> BTreeMap<String, (u32, Option<u32>)> {
    let mut out = BTreeMap::<String, (u32, Option<u32>)>::new();
    for node in nodes {
        if gpu_partitions(node, partitions)
            .iter()
            .any(|p| p.name == partition.name)
        {
            for (model, count) in typed_gpus(&node.gres) {
                let row = out.entry(model.clone()).or_default();
                row.0 += count;
                row.1 = row.1.max(vram_gib(node, &model));
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Startable {
    pub model: String,
    pub partition: String,
    pub restricted: bool,
    pub total: u32,
    pub free: u32,
    pub vram_gib: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpuFree {
    pub partition: String,
    pub total: u32,
    pub free: u32,
    pub per_node: u32,
    /// Most cores one job can get on a single node.
    pub largest: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Capacity {
    /// GPUs that can start together, counting shared CPU/RAM budgets once.
    pub startable: u32,
    pub gpus: Vec<Startable>,
    pub cpus: Vec<CpuFree>,
    /// Idle GPUs whose node lacks the CPUs or RAM each GPU brings along.
    pub blocked: BTreeMap<String, u32>,
    /// Mixed-model nodes whose rows draw on one CPU/RAM budget: total that fits.
    pub shared: BTreeMap<String, u32>,
    pub unknown: Vec<String>,
}

/// Unallocated capacity that fits the partition's per-GPU CPU/RAM defaults now.
/// Based on Slurm allocations alone; priority and limits can still hold a job.
pub fn capacity(nodes: &[Node], policy: &Policy) -> Capacity {
    let partitions = policy.partitions.as_slice();
    let mut out = Capacity::default();
    let mut gpus = BTreeMap::<(String, String), Startable>::new();
    for node in nodes {
        let accepting = accepting(&node.state);
        let current = scheduler_current(node) && !node.stale && node.error.is_empty();
        if let Some(partition) = gpu_partition(node, nodes, partitions) {
            let used = typed_gpus(&node.gres_used);
            let room = crate::placement::policy_room(node, policy, partition);
            let known = current
                && !used.is_empty()
                && used.keys().all(|k| typed_gpus(&node.gres).contains_key(k))
                && (node.gpus.is_empty() || reliable_allocations(node))
                && room.is_some();
            if accepting && !known {
                out.unknown.push(node.name.clone());
            }
            let fits = if accepting && known {
                room.unwrap_or_default()
            } else {
                0
            };
            let (mut offered, mut blocked) = (0, 0);
            for (model, total) in typed_gpus(&node.gres) {
                let mut free = total.saturating_sub(used.get(&model).copied().unwrap_or(0));
                if !node.gpus.is_empty() {
                    free = free.min(
                        node.gpus
                            .iter()
                            .zip(classes(node, runtime::now()))
                            .filter(|(g, c)| {
                                *c == Class::Free
                                    && (model.is_empty()
                                        || model_matches(&model, &g.name)
                                        || typed_gpus(&node.gres).len() == 1)
                            })
                            .count() as u32,
                    );
                }
                offered += free.min(fits);
                blocked += free - free.min(fits);
                let row = gpus
                    .entry((model.clone(), partition.name.clone()))
                    .or_insert_with(|| Startable {
                        model: model.clone(),
                        partition: partition.name.clone(),
                        restricted: partition.restricted,
                        ..Default::default()
                    });
                row.total += total;
                row.free += free.min(fits);
                row.vram_gib = row.vram_gib.max(vram_gib(node, &model));
            }
            out.startable += offered.min(fits);
            if accepting && known && partition.state == "UP" {
                if blocked > 0 {
                    out.blocked.insert(node.name.clone(), blocked);
                }
                if offered > fits {
                    out.shared.insert(node.name.clone(), fits);
                }
            }
        }
    }
    for partition in partitions
        .iter()
        .filter(|p| p.state == "UP" && cpu_only(p, nodes, partitions))
    {
        let members = nodes.iter().filter(|n| member(n, partition));
        let mut row = CpuFree {
            partition: partition.name.clone(),
            per_node: partition.max_cpus_per_node,
            ..Default::default()
        };
        let mut known = true;
        for node in members {
            let Some(size) = number(&node.cpus).map(|v| v as u32) else {
                known = false;
                continue;
            };
            let cap = if partition.max_cpus_per_node > 0 {
                partition.max_cpus_per_node.min(size)
            } else {
                size
            };
            row.total += cap;
            if !accepting(&node.state) || node.stale || !node.error.is_empty() {
                continue;
            }
            let Some(idle) = spare_cpus(node).filter(|_| scheduler_current(node)) else {
                known = false;
                continue;
            };
            let used: u32 = node
                .jobs
                .iter()
                .filter(|job| job.partition == partition.name)
                .map(|job| job.cpu_count)
                .sum();
            let free = cap.saturating_sub(used).min(idle);
            row.free += free;
            row.largest = row.largest.max(free);
        }
        if known {
            out.cpus.push(row);
        }
    }
    out.gpus = gpus.into_values().collect();
    out.gpus
        .sort_by(|a, b| b.free.cmp(&a.free).then_with(|| a.model.cmp(&b.model)));
    out
}

#[derive(Clone, Debug, Serialize)]
pub struct FitResult {
    pub node: String,
    pub eligible: bool,
    pub free_gpus: usize,
    pub reasons: Vec<String>,
}

pub fn fit(
    nodes: &[Node],
    gpus: u32,
    vram: f64,
    model: &str,
    cpus: u32,
    ram: f64,
    partition: &str,
) -> Vec<FitResult> {
    nodes
        .iter()
        .filter(|n| gpus == 0 || n.has_gpu)
        .map(|node| {
            let mut reasons = Vec::new();
            if !schedulable(node) {
                reasons.push("stale, unavailable, or unschedulable node".into());
            }
            if !partition.is_empty() && !node.partition.split(',').any(|p| p == partition) {
                reasons.push("partition does not match".into());
            }
            let gres = typed_gpus(&node.gres);
            let typed = gres.keys().any(|k| !k.is_empty());
            let label = gres.keys().find(|k| k.eq_ignore_ascii_case(model));
            let free = node
                .gpus
                .iter()
                .zip(classes(node, runtime::now()))
                .filter(|(gpu, class)| {
                    let model_ok = model.is_empty()
                        || if typed {
                            label.is_some() && (gres.len() == 1 || model_matches(model, &gpu.name))
                        } else {
                            model_matches(model, &gpu.name)
                        };
                    *class == Class::Free
                        && (vram <= 0.0
                            || number(&gpu.mem_total).is_some_and(|m| m >= vram * 1024.0))
                        && model_ok
                })
                .count();
            if gpus > 0 && free < (gpus as usize) {
                reasons.push("insufficient free GPUs matching model/VRAM".into());
            }
            if cpus > 0 && spare_cpus(node).is_none_or(|n| n < cpus) {
                reasons.push("insufficient scheduler CPU allocation headroom".into());
            }
            if ram > 0. && spare_ram(node).is_none_or(|n| (n as f64) < ram * 1024.) {
                reasons.push("insufficient scheduler RAM allocation headroom".into());
            }
            FitResult {
                node: node.name.clone(),
                eligible: reasons.is_empty(),
                free_gpus: free,
                reasons,
            }
        })
        .collect()
}

pub fn observation(nodes: &[Node]) -> [Option<f64>; 3] {
    let mut utils = Vec::new();
    let mut memory = Vec::new();
    let mut watts = Vec::new();
    for gpu in nodes
        .iter()
        .filter(|n| n.has_gpu && !n.stale && n.observed_at > 0.0)
        .flat_map(|n| &n.gpus)
    {
        if let Some(n) = number(&gpu.util) {
            utils.push(n);
        }
        if let Some((used, total)) = number(&gpu.mem_used)
            .zip(number(&gpu.mem_total))
            .filter(|(_, t)| *t > 0.0)
        {
            memory.push(100.0 * used / total);
        }
        if let Some(n) = number(&gpu.power) {
            watts.push(n);
        }
    }
    let mean = |v: &Vec<f64>| (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
    [
        mean(&utils),
        mean(&memory),
        (!watts.is_empty()).then(|| watts.iter().sum()),
    ]
}

pub fn sample_metric(sample: &Value, key: &str) -> Option<f64> {
    json_number(&sample[key]).filter(|n| *n >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_stale_and_health_action_never_become_free() {
        let mut node = Node {
            gpus: vec![Gpu {
                util: "0".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(classes(&node, 100.0), [Class::Free]);
        node.scheduler_available = false;
        assert_eq!(classes(&node, 100.0), [Class::Unknown]);
        node.scheduler_available = true;
        node.gpus[0].health_observed_at = 100.0;
        node.gpus[0].recovery_action = "reset".into();
        assert_eq!(classes(&node, 100.0), [Class::Unknown]);
        node.gpus[0].recovery_action.clear();
        node.gpus[0].util = "NaN".into();
        assert_eq!(classes(&node, 100.0), [Class::Unknown]);
    }
    #[test]
    fn gres_types_and_product_names_are_matched_without_false_models() {
        assert_eq!(
            typed_gpus("gpu:h100:1(IDX:0),gpu:6000pro_maxq:3(IDX:1,3-4),shard:9"),
            BTreeMap::from([("h100".into(), 1), ("6000pro_maxq".into(), 3)])
        );
        assert_eq!(
            typed_gpus("gpu:4(S:0-1)"),
            BTreeMap::from([(String::new(), 4)])
        );
        assert_eq!(
            typed_gpus("gpu:(null):0(IDX:N/A)"),
            BTreeMap::from([(String::new(), 0)])
        );
        assert!(typed_gpus("(null)").is_empty());
        let pro = "NVIDIA RTX PRO 6000 Blackwell Max-Q Workstation Edition";
        assert!(model_matches("6000pro_maxq", pro));
        assert!(model_matches("6000ada", "NVIDIA RTX 6000 Ada Generation"));
        assert!(model_matches("2080ti", "NVIDIA GeForce RTX 2080 Ti"));
        assert!(!model_matches("a100", "NVIDIA H100 PCIe"));
        assert!(!model_matches("h10", "NVIDIA H100 80GB"));
        assert!(model_matches("h100", "NVIDIA H100 80GB"));
        assert!(!model_matches("6000ada", pro));
    }

    fn result_state(change: &dyn Fn(&mut Node), node: &Node) -> String {
        let mut node = node.clone();
        change(&mut node);
        node.state
    }

    #[test]
    fn capacity_counts_only_gpus_that_fit_cpu_and_memory_defaults() {
        let mut policy = Policy {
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
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let node = Node {
            name: "gpu3".into(),
            state: "mixed".into(),
            partition: "cpu,ada".into(),
            cpus: "64".into(),
            cpu_alloc: "42".into(),
            scheduler_mem_total: "375000".into(),
            mem_alloc: "175000".into(),
            gres: "gpu:6000ada:8(S:0-1)".into(),
            gres_used: "gpu:6000ada:6(IDX:0-5)".into(),
            jobs: vec![Job {
                partition: "cpu".into(),
                cpu_count: 6,
                ..Default::default()
            }],
            ..Default::default()
        };
        let check = |change: &dyn Fn(&mut Node)| {
            let mut node = node.clone();
            change(&mut node);
            capacity(&[node], &policy)
        };
        let free = check(&|_| ());
        assert_eq!((free.gpus[0].free, free.gpus[0].total), (2, 8));
        assert_eq!(free.gpus[0].partition, "ada");
        assert!(free.blocked.is_empty() && free.unknown.is_empty());
        assert_eq!(free.cpus.len(), 1);
        assert_eq!((free.cpus[0].free, free.cpus[0].total), (10, 16));
        let tight = check(&|n| n.cpu_alloc = "55".into());
        assert_eq!((tight.gpus[0].free, tight.blocked["gpu3"]), (1, 1));
        let full = check(&|n| n.mem_alloc = "360000".into());
        assert_eq!((full.gpus[0].free, full.blocked["gpu3"]), (0, 2));
        for (change, unknown) in [
            ((|n| n.gres_used.clear()) as fn(&mut Node), true),
            (|n| n.mem_alloc.clear(), true),
            (|n| n.scheduler_age_sec = 31.0, true),
            (|n| n.state = "mixed+drain".into(), false),
            (|n| n.state = "idle*".into(), false),
            (|n| n.mem_reserved = "190000".into(), false),
            (|n| n.cpus_usable = "44".into(), false),
        ] {
            let result = check(&change);
            assert_eq!((result.gpus[0].free, result.gpus[0].total), (0, 8));
            assert_eq!(!result.unknown.is_empty(), unknown);
            let withheld = !unknown && accepting(&result_state(&change, &node));
            assert_eq!(result.blocked.is_empty(), !withheld);
        }
        assert_eq!(check(&|n| n.state = "mixed-".into()).gpus[0].free, 2);
        let mixed = check(&|n| {
            n.gres = "gpu:a:4,gpu:b:4".into();
            n.gres_used = "gpu:a:1(IDX:0),gpu:b:1(IDX:4)".into();
            n.cpu_alloc = "52".into();
        });
        assert_eq!((mixed.gpus[0].free, mixed.gpus[1].free), (2, 2));
        assert_eq!(mixed.startable, 2);
        assert_eq!((mixed.blocked["gpu3"], mixed.shared["gpu3"]), (2, 2));
        // GPU partitions sharing nodes are one pool, never CPU partitions.
        let mut overlap = policy.clone();
        overlap.partitions.push(Partition {
            name: "ada-long".into(),
            ..overlap.partitions[0].clone()
        });
        let mut both = node.clone();
        both.partition = "cpu,ada,ada-long".into();
        let both = [both];
        let pool = capacity(&both, &overlap);
        assert_eq!((pool.gpus.len(), pool.gpus[0].total), (1, 8));
        assert_eq!(pool.cpus.len(), 1);
        let long = &overlap.partitions[2];
        assert!(!cpu_only(long, &both, &overlap.partitions));
        assert_eq!(
            partition_gpus(long, &both, &overlap.partitions)["6000ada"].0,
            8
        );
        // Without site defaults a GPU still needs one CPU, and RAM is not judged.
        let plain = Policy {
            partitions: vec![Partition {
                name: "ada".into(),
                state: "UP".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let result = capacity(std::slice::from_ref(&node), &plain);
        assert_eq!(result.gpus[0].free, 2);
        assert!(result.cpus.is_empty());
        policy.memory_scheduled = false;
        let mut node = node;
        node.mem_alloc = "360000".into();
        assert_eq!(capacity(&[node], &policy).gpus[0].free, 2);
    }

    #[test]
    fn rogue_precedes_busy_and_duration_is_checked() {
        let gpu = Gpu {
            users: vec!["alice".into()],
            util: "99".into(),
            ..Default::default()
        };
        assert_eq!(classify(&gpu, &BTreeSet::new()), Class::Rogue);
        assert_eq!(duration("1-02:03:04"), Some(93784));
        assert_eq!(duration("03:04"), Some(184));
        assert_eq!(duration("UNLIMITED"), None);
        assert_eq!(duration("18446744073709551615-01:00:00"), None);
    }
    #[test]
    fn fit_matches_untyped_gres_models_and_cpu_only_nodes() {
        let nodes = vec![
            Node {
                name: "gpu1".into(),
                state: "idle".into(),
                has_gpu: true,
                gres: "gpu:2".into(),
                cpus: "32".into(),
                cpu_alloc: "4".into(),
                scheduler_mem_total: "131072".into(),
                mem_alloc: "16384".into(),
                partition: "gpu".into(),
                gpus: vec![Gpu {
                    index: "0".into(),
                    name: "NVIDIA H100 80GB HBM3".into(),
                    util: "0".into(),
                    mem_total: "81920".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            Node {
                name: "cpu1".into(),
                state: "idle".into(),
                has_gpu: false,
                cpus: "64".into(),
                cpu_alloc: "8".into(),
                scheduler_mem_total: "262144".into(),
                mem_alloc: "32768".into(),
                partition: "cpu".into(),
                ..Default::default()
            },
        ];
        let gpu_fit = fit(&nodes, 1, 80.0, "h100", 8, 32.0, "gpu");
        assert_eq!(gpu_fit.len(), 1);
        assert!(gpu_fit[0].eligible);
        let cpu_fit = fit(&nodes, 0, 0.0, "", 16, 64.0, "cpu");
        let eligible: Vec<_> = cpu_fit.iter().filter(|r| r.eligible).collect();
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].node, "cpu1");
        assert!(cpu_fit.iter().any(|r| r.node == "gpu1" && !r.eligible));
    }
}
