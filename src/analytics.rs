//! Sampled history. Only the collector's own checkpoint is used for recovery.
//! Per-UID exports are untrusted, disposable views, never input to the collector.
use crate::{
    Result, cli, failures,
    model::{Job, Snapshot, number},
    rules, runtime, scheduler,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
const MAX_BYTES: u64 = 32 << 20;
const MAX_JOBS: usize = 10000;
const DAY: f64 = 86400.;
const CHECKPOINT: &str = "job-history.json";

#[derive(clap::Args)]
pub struct JobOptions {
    pub jobid: String,
    #[arg(long)]
    pub json: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Metric {
    samples: u64,
    sum: f64,
    peak: f64,
}
impl Metric {
    fn add(&mut self, v: f64) {
        self.samples += 1;
        self.sum += v;
        self.peak = self.peak.max(v);
    }
    fn report(&self) -> Value {
        json!({"samples":self.samples,"mean":(self.samples>0).then(||self.sum/self.samples as f64),"peak":(self.samples>0).then_some(self.peak)})
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Stats {
    uid: u32,
    start: String,
    first: f64,
    last: f64,
    nodes: usize,
    gpus: usize,
    cpus: u32,
    polls: u64,
    complete: u64,
    gpu: Metric,
    cpu: Metric,
    ram: Metric,
    vram: Metric,
    ram_peak_mib: f64,
    util_bins: BTreeMap<u8, u64>,
    spread: Metric,
    oom_kill: u64,
    observed_sec: f64,
    idle_gpu_sec: f64,
    power_sec: f64,
    wh: f64,
    #[serde(skip)]
    previous: Option<(f64, usize, Option<f64>)>,
}
impl Stats {
    fn update(&mut self, j: &Job, data: &Snapshot, now: f64, uid: u32, start: &str) {
        if self.polls == 0
            || self.uid != uid
            || (!start.is_empty() && !self.start.is_empty() && start != self.start)
        {
            *self = Self {
                uid,
                first: now,
                ..Default::default()
            };
        }
        if !start.is_empty() {
            self.start = start.into();
        }
        self.polls += 1;
        self.last = now;
        self.cpus = j.cpu_count;
        let r = rules::resource_summary(j, &data.nodes, now);
        self.nodes = r["expected_nodes"] as usize;
        self.gpus = rules::job_gpus(j, &data.nodes);
        if self.nodes > 0 && r["sampled_nodes"] == r["expected_nodes"] {
            self.complete += 1;
        }
        let total = |k: &str| {
            r.get(k).copied().filter(|_| {
                self.nodes > 0 && r.get(&format!("{k}_nodes")) == r.get("expected_nodes")
            })
        };
        if let Some(v) = total("cpu_cores") {
            self.cpu.add(v);
        }
        if let Some(v) = total("mem_current_mib") {
            self.ram.add(v);
        }
        if let Some(v) = total("mem_peak_mib") {
            self.ram_peak_mib = self.ram_peak_mib.max(v);
        }
        self.oom_kill = self
            .oom_kill
            .max(r.get("oom_kill").copied().unwrap_or_default() as u64);
        // Shared cards cannot be attributed to a single job.
        let cards = data
            .nodes
            .iter()
            .filter(|n| rules::reliable_allocations(n))
            .flat_map(|n| &n.gpus)
            .filter(|g| g.has_job(&j.jobid) && g.job_ids().len() == 1)
            .collect::<Vec<_>>();
        let prev = self.previous.take();
        if self.gpus == 0
            || cards.len() != self.gpus
            || self.gpus < (j.gpu_count as usize).saturating_mul(self.nodes)
        {
            return;
        }
        let mut low = 100_f64;
        let mut high = 0_f64;
        let mut idle = 0;
        let Some(utils) = cards
            .iter()
            .map(|g| number(&g.util).filter(|u| (0.0..=100.).contains(u)))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        for u in utils {
            self.gpu.add(u);
            *self.util_bins.entry(u.round() as u8).or_default() += 1;
            low = low.min(u);
            high = high.max(u);
            idle += usize::from(u <= 5.);
        }
        if self.gpus > 1 {
            self.spread.add(high - low);
        }
        for g in &cards {
            if let Some(v) = number(&g.mem_used).filter(|v| *v >= 0.) {
                self.vram.add(v);
            }
        }
        let power = cards
            .iter()
            .map(|g| number(&g.power).filter(|v| *v >= 0.))
            .sum::<Option<f64>>();
        if let Some((t, idle_before, p)) = prev {
            let dt = now - t;
            if (0.0..=60.).contains(&dt) {
                self.observed_sec += dt;
                self.idle_gpu_sec += dt * idle_before as f64;
                if let Some((a, b)) = p.zip(power) {
                    self.power_sec += dt;
                    self.wh += dt * (a + b) / 7200.;
                }
            }
        }
        self.previous = Some((now, idle, power));
    }
    fn report(&self, id: &str) -> Value {
        let mut n = 0u64;
        let p95 = self.util_bins.iter().find_map(|(u, count)| {
            n = n.saturating_add(*count);
            (n >= self.gpu.samples.saturating_mul(95).div_ceil(100)).then_some(u)
        });
        json!({"version":1,"jobid":id,"first":self.first,"last":self.last,"nodes":self.nodes,"gpus":self.gpus,"allocated_cpus":self.cpus,
        "polls":self.polls,"complete_cgroup_polls":self.complete,"gpu_util_pct":self.gpu.report(),"gpu_p95_pct":p95,
        "gpu_spread_pct":self.spread.report(),"cpu_cores":self.cpu.report(),"ram_mib":self.ram.report(),
        "cgroup_peak_sum_mib":(self.ram_peak_mib>0.).then_some(self.ram_peak_mib),"vram_per_gpu_mib":self.vram.report(),
        "oom_kill_max":self.oom_kill,"gpu_observed_sec":self.observed_sec,"idle_gpu_sec":self.idle_gpu_sec,
        "power_observed_sec":self.power_sec,"gpu_kwh":(self.power_sec>0.).then_some(self.wh/1000.)})
    }
}

#[derive(Serialize, Deserialize)]
struct Archive<T> {
    version: u32,
    jobs: BTreeMap<String, T>,
}
fn load<T: serde::de::DeserializeOwned>(path: &Path, uid: u32) -> Result<Archive<T>> {
    let (bytes, meta) = runtime::read_regular(path, MAX_BYTES, Some(uid))?;
    if meta.mode() & 0o077 != 0 {
        return Err("expected private job history".into());
    }
    let archive: Archive<T> = serde_json::from_slice(&bytes)?;
    if archive.version != 1 {
        return Err("unsupported job history version".into());
    }
    Ok(archive)
}

pub(crate) struct History {
    dir: PathBuf,
    archive: Option<Archive<Stats>>,
    dirty: BTreeSet<u32>,
    saved: Option<f64>,
}
impl History {
    pub fn open(dir: &Path) -> Self {
        let archive = match load(&dir.join(CHECKPOINT), runtime::euid()) {
            Ok(a) => Some(a),
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                Some(Archive {
                    version: 1,
                    jobs: BTreeMap::new(),
                })
            }
            Err(e) => {
                eprintln!("[collector] job history disabled, preserving checkpoint: {e}");
                None
            }
        };
        let dirty = archive
            .iter()
            .flat_map(|a: &Archive<Stats>| a.jobs.values().map(|s| s.uid))
            .collect();
        Self {
            dir: dir.to_owned(),
            archive,
            dirty,
            saved: None,
        }
    }
    pub fn observe(&mut self, data: &Snapshot, now: f64, starts: &BTreeMap<String, String>) {
        let Some(a) = &mut self.archive else { return };
        if data.errors.is_empty()
            && data.scheduler.error.is_empty()
            && data.scheduler.job_backend != "unavailable"
        {
            for job in &data.jobs {
                if let Ok(uid) = u32::try_from(job.uid)
                    && uid != u32::MAX
                    && (runtime::euid() == 0 || uid == runtime::euid())
                    && scheduler::valid_job_id(&job.jobid)
                {
                    let s = a.jobs.entry(job.jobid.clone()).or_default();
                    if s.polls > 0 && s.uid != uid {
                        self.dirty.insert(s.uid);
                    }
                    s.update(
                        job,
                        data,
                        now,
                        uid,
                        starts.get(&job.jobid).map_or("", String::as_str),
                    );
                    self.dirty.insert(uid);
                }
            }
        }
        a.jobs.retain(|_, s| {
            if s.last != now {
                s.previous = None;
            }
            if now - s.last > 30. * DAY {
                self.dirty.insert(s.uid);
                false
            } else {
                true
            }
        });
        if a.jobs.len() > MAX_JOBS {
            let mut by_age: Vec<_> = a.jobs.iter().map(|(id, s)| (s.last, id.clone())).collect();
            by_age.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, id) in by_age.into_iter().take(a.jobs.len() - MAX_JOBS) {
                if let Some(s) = a.jobs.remove(&id) {
                    self.dirty.insert(s.uid);
                }
            }
        }
    }
    fn persist(&mut self) -> Result<()> {
        let Some(a) = &self.archive else {
            return Ok(());
        };
        let mut exports = BTreeMap::<u32, BTreeMap<_, _>>::new();
        for (id, s) in &a.jobs {
            if self.dirty.contains(&s.uid) {
                exports
                    .entry(s.uid)
                    .or_default()
                    .insert(id.clone(), s.report(id));
            }
        }
        let bytes = serde_json::to_vec(a)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("job checkpoint size exceeded".into());
        }
        runtime::atomic_write(&self.dir.join(CHECKPOINT), &bytes, 0o600, false)?;
        for uid in self.dirty.clone() {
            let view = Archive {
                version: 1,
                jobs: exports.remove(&uid).unwrap_or_default(),
            };
            match runtime::publish_private(
                &self.dir,
                &format!("stats-{uid}.json"),
                uid,
                &serde_json::to_vec(&view)?,
            ) {
                Ok(()) => {
                    self.dirty.remove(&uid);
                }
                Err(e) => eprintln!(
                    "[collector] private statistics publication failed for UID {uid}: {e}"
                ),
            }
        }
        Ok(())
    }
    pub fn save(&mut self, t: f64, force: bool) {
        if self.dirty.is_empty() || (!force && self.saved.is_some_and(|v| t - v < 30.)) {
            return;
        }
        self.saved = Some(t);
        if let Err(e) = self.persist() {
            eprintln!("[collector] job history: {e}");
        }
    }
}

pub(crate) fn lookup(id: &str) -> Result<Value> {
    if !scheduler::valid_job_id(id) {
        return Err("invalid job ID".into());
    }
    let uid = runtime::euid();
    for dir in runtime::state_candidates() {
        let path = dir.join(format!("stats-{uid}.json"));
        if path.try_exists()? {
            let mut a = load::<Value>(&path, uid)?;
            if let Some(s) = a.jobs.remove(id)
                && s["jobid"] == id
                && s["last"]
                    .as_f64()
                    .is_some_and(|v| runtime::now() - v <= 30. * DAY)
            {
                return Ok(s);
            }
        }
    }
    Err("no recent samples for this job and UID".into())
}
fn cell(v: &Value) -> String {
    match v {
        Value::Null => "—".into(),
        Value::String(s) => cli::terminal_safe(s).replace(['\n', '\t'], " "),
        Value::Number(n) if n.is_f64() => format!("{:.3}", n.as_f64().unwrap_or_default()),
        Value::Object(fields) => fields
            .iter()
            .map(|(k, v)| format!("{}={}", cli::terminal_safe(k), cell(v)))
            .collect::<Vec<_>>()
            .join("  "),
        Value::Array(rows) => rows.iter().map(cell).collect::<Vec<_>>().join(", "),
        _ => v.to_string(),
    }
}

pub fn print_report(report: &Value, json: bool) -> Result<i32> {
    if json {
        println!("{}", serde_json::to_string_pretty(report)?);
    } else if let Some(fields) = report.as_object() {
        for (k, v) in fields {
            let key = cli::terminal_safe(k);
            if k == "version" {
                continue;
            }
            match v {
                Value::Array(rows) if !rows.is_empty() => {
                    println!("{key} ({})", rows.len());
                    for row in rows {
                        println!("  {}", cell(row));
                    }
                }
                Value::Object(map) if map.values().any(Value::is_object) => {
                    println!("{key}");
                    for (name, x) in map {
                        println!("  {:<22} {}", cli::terminal_safe(name), cell(x));
                    }
                }
                _ => println!("{key:<25} {}", cell(v)),
            }
        }
    }
    Ok(0)
}

pub fn stats(o: JobOptions) -> Result<i32> {
    print_report(&lookup(&o.jobid)?, o.json)
}

fn signals(log: &str, state: &str, oom: bool) -> Vec<&'static str> {
    let text = log.to_lowercase();
    let mut hints = Vec::new();
    for (hit, msg) in [
        (
            state.starts_with("OUT_OF_MEMORY")
                || oom
                || text.contains("oom_kill")
                || text.contains("oom-kill"),
            "Host memory limit evidence. Check --mem and worker count.",
        ),
        (
            text.contains("cuda out of memory") || text.contains("cuda error: out of memory"),
            "CUDA memory error. Reduce batch size or request more VRAM.",
        ),
        (
            state.starts_with("TIMEOUT"),
            "Time limit reached. Check --time and checkpoint frequency.",
        ),
        (
            text.contains("no space left on device") || text.contains("disk quota exceeded"),
            "Storage error. Check quota and temporary storage.",
        ),
        (
            text.contains("nvrm: xid") || text.contains("xid error"),
            "GPU driver Xid in log. Ask the operator to check the device.",
        ),
        (
            text.contains("nccl") && (text.contains("error") || text.contains("timeout")),
            "NCCL error signal. Check rank count and network.",
        ),
        (
            text.contains("traceback (most recent call last)"),
            "Python traceback. Inspect the final exception in stderr.",
        ),
        (
            state.starts_with("NODE_FAIL"),
            "Slurm node failure. Check node health before retrying.",
        ),
    ] {
        if hit {
            hints.push(msg);
        }
    }
    hints
}
pub fn diagnose(o: JobOptions) -> Result<i32> {
    let id = &o.jobid;
    if !scheduler::valid_job_id(id) {
        return Err("invalid job ID".into());
    }
    let samples = lookup(id).ok();
    let job = failures::query_for(744, Some(id))
        .ok()
        .and_then(|r| r.jobs.into_iter().find(|j| &j.jobid == id));
    let log = cli::resolve_log(id, true)
        .ok()
        .filter(|l| !l.shared && l.owner == Some(runtime::euid()))
        .and_then(|l| l.read(65536).ok());
    if samples.is_none() && job.is_none() && log.is_none() {
        return Err("no owner-verified evidence for this job".into());
    }
    let hints = signals(
        log.as_deref().unwrap_or_default(),
        job.as_ref().map_or("", |j| &j.state),
        samples
            .as_ref()
            .is_some_and(|s| s["oom_kill_max"].as_u64().unwrap_or(0) > 0),
    );
    print_report(
        &json!({"version":1,"jobid":id,"accounting":job,"private_log_checked":log.is_some(),"samples":samples,"possible_causes":hints}),
        o.json,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Gpu, Node};
    #[test]
    fn bounded_private_restart_and_coverage() -> Result<()> {
        let dir = tempfile::tempdir()?;
        runtime::secure_dir(dir.path(), 0o755)?;
        let uid = runtime::euid();
        let mut h = History::open(dir.path());
        let mut data = Snapshot {
            jobs: vec![Job {
                jobid: "1_2".into(),
                gpu_count: 1,
                node: "n".into(),
                uid: i64::from(uid),
                script: "sensitive".into(),
                ..Default::default()
            }],
            nodes: vec![Node {
                name: "n".into(),
                gpus: vec![Gpu {
                    alloc_jobid: "1_2".into(),
                    power: "200".into(),
                    util: "3".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        h.observe(&data, 100., &BTreeMap::new());
        data.nodes[0].gpus[0].util = "99".into();
        h.observe(&data, 110., &BTreeMap::new());
        data.nodes[0].stale = true;
        h.observe(&data, 120., &BTreeMap::new());
        data.nodes[0].stale = false;
        h.observe(&data, 130., &BTreeMap::new());
        h.save(1., true);
        let path = dir.path().join(format!("stats-{uid}.json"));
        let a = load::<Value>(&path, uid)?;
        let s = &a.jobs["1_2"];
        assert_eq!(s["gpu_p95_pct"], 99);
        assert_eq!(s["gpu_observed_sec"], 10.);
        assert_eq!(s["idle_gpu_sec"], 10.);
        assert_eq!(s["cpu_cores"]["mean"], Value::Null);
        assert!(!std::fs::read_to_string(&path)?.contains("sensitive"));
        std::fs::write(&path, b"invalid")?;
        let mut h = History::open(dir.path());
        h.observe(&data, 140., &BTreeMap::new());
        h.save(1., true);
        assert_eq!(load::<Value>(&path, uid)?.jobs["1_2"]["polls"], 5);
        h.observe(
            &data,
            145.,
            &BTreeMap::from([("1_2".into(), "2025-01-02T03:04:05".into())]),
        );
        h.observe(
            &data,
            150.,
            &BTreeMap::from([("1_2".into(), "2025-01-03T03:04:05".into())]),
        );
        assert_eq!(h.archive.as_ref().unwrap().jobs["1_2"].polls, 1);
        h.observe(&Snapshot::default(), 140. + 31. * DAY, &BTreeMap::new());
        h.save(2., true);
        assert!(load::<Value>(&path, uid)?.jobs.is_empty());
        Ok(())
    }
    #[test]
    fn distinguish_host_and_device_errors() {
        let hints = signals("CUDA out of memory\nsecret", "TIMEOUT", false);
        assert_eq!(hints.len(), 2);
        assert!(!hints.join("").contains("secret"));
        assert!(signals("", "OUT_OF_MEMORY", true)[0].contains("Host"));
        assert!(signals("", "FAILED", false).is_empty());
    }
}
