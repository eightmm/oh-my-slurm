//! Aggregate GPU measurements, without user, job, process or log labels.
use crate::{
    Result, analytics,
    model::{Gpu, Snapshot, number},
    rules, runtime, usage,
};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const FILE: &str = "cluster-history.json";
const MAX_SIZE: u64 = 32 << 20;
#[derive(Serialize, Deserialize, Default, Clone)]
struct Bucket {
    observed_gpu_sec: f64,
    allocated_gpu_sec: f64,
    util_sec: f64,
    util_sum: f64,
    power_sec: f64,
    watt_sec: f64,
    hot_sec: f64,
    fault_sec: f64,
    peak_temp_c: Option<f64>,
    peak_ecc: Option<f64>,
}
fn peak(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    a.zip(b).map(|(a, b)| a.max(b)).or(a).or(b)
}
impl Bucket {
    fn add(&mut self, b: &Self) {
        self.observed_gpu_sec += b.observed_gpu_sec;
        self.allocated_gpu_sec += b.allocated_gpu_sec;
        self.util_sec += b.util_sec;
        self.util_sum += b.util_sum;
        self.power_sec += b.power_sec;
        self.watt_sec += b.watt_sec;
        self.hot_sec += b.hot_sec;
        self.fault_sec += b.fault_sec;
        self.peak_temp_c = peak(self.peak_temp_c, b.peak_temp_c);
        self.peak_ecc = peak(self.peak_ecc, b.peak_ecc);
    }
    fn sample(g: &Gpu, dt: f64, severity: u8) -> Self {
        let power = number(&g.power).filter(|v| *v >= 0.);
        let util = number(&g.util).filter(|v| (0.0..=100.).contains(v));
        let temp = number(&g.temp);
        Self {
            observed_gpu_sec: dt,
            allocated_gpu_sec: if g.has_alloc() { dt } else { 0. },
            util_sec: if util.is_some() { dt } else { 0. },
            util_sum: dt * util.unwrap_or_default(),
            power_sec: if power.is_some() { dt } else { 0. },
            watt_sec: dt * power.unwrap_or_default(),
            hot_sec: if temp.is_some_and(|t| t >= 85.) {
                dt
            } else {
                0.
            },
            fault_sec: if severity > 0 { dt } else { 0. },
            peak_temp_c: temp,
            peak_ecc: number(&g.ecc),
        }
    }
    fn report(&self) -> Value {
        json!({"observed_gpu_h":self.observed_gpu_sec/3600.,"allocated_gpu_h":self.allocated_gpu_sec/3600.,
            "mean_util_pct":(self.util_sec>0.).then(||self.util_sum/self.util_sec),"util_gpu_h":self.util_sec/3600.,
            "energy_kwh":(self.power_sec>0.).then_some(self.watt_sec/3600000.),"power_gpu_h":self.power_sec/3600.,
            "hot_gpu_h":self.hot_sec/3600.,"health_warning_gpu_h":self.fault_sec/3600.,
            "peak_temp_c":self.peak_temp_c,"max_ecc_counter":self.peak_ecc})
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Day {
    hours: BTreeMap<String, Bucket>,
    models: BTreeMap<String, Bucket>,
    partitions: BTreeMap<String, Bucket>,
    devices: BTreeMap<String, Bucket>,
}
#[derive(Serialize, Deserialize)]
struct Event {
    at: i64,
    day: String,
    source: String,
    state: String,
}
#[derive(Serialize, Deserialize)]
struct Archive {
    version: u32,
    days: BTreeMap<String, Day>,
    events: VecDeque<Event>,
    states: BTreeMap<String, String>,
    #[serde(skip)]
    previous: BTreeMap<String, f64>,
}
impl Default for Archive {
    fn default() -> Self {
        Self {
            version: 1,
            days: Default::default(),
            events: Default::default(),
            states: Default::default(),
            previous: Default::default(),
        }
    }
}
impl Archive {
    fn read(path: &Path, writer: bool) -> Result<Self> {
        let (bytes, meta) = runtime::read_regular(path, MAX_SIZE, None)?;
        if (meta.uid() != runtime::euid() && (writer || meta.uid() != 0))
            || meta.mode() & 0o022 != 0
        {
            return Err("untrusted cluster statistics".into());
        }
        let archive: Self = serde_json::from_slice(&bytes)?;
        if archive.version != 1 {
            return Err("unsupported cluster history version".into());
        }
        Ok(archive)
    }
    fn observe(&mut self, data: &Snapshot, now: f64) {
        let Some(t) = DateTime::from_timestamp(now as i64, 0).map(|t| t.with_timezone(&Local))
        else {
            return;
        };
        let day = t.format("%Y-%m-%d").to_string();
        let hour = t.format("%H").to_string();
        let keep = (t.date_naive() - chrono::Days::new(89)).to_string();
        self.days.retain(|k, _| k >= &keep);
        self.events.retain(|e| e.day >= keep);
        let bucket = self.days.entry(day.clone()).or_default();
        let mut present = BTreeMap::new();
        let mut states = BTreeMap::new();
        let current = data.errors.is_empty()
            && data.scheduler.error.is_empty()
            && data.scheduler.job_backend != "unavailable";
        states.insert(
            "scheduler".into(),
            if current { "ok" } else { "unavailable" }.into(),
        );
        if current {
            for n in &data.nodes {
                let state = if n.stale || !n.error.is_empty() || !rules::scheduler_current(n) {
                    "unavailable"
                } else if !rules::accepting(&n.state) {
                    "unschedulable"
                } else {
                    "ok"
                };
                states.insert(format!("node/{}", n.name), state.into());
                if !rules::reliable_allocations(n) {
                    continue;
                }
                for g in &n.gpus {
                    let id = format!("{}/{}", n.name, g.index);
                    let (health, severity) = rules::health(g, now);
                    states.insert(
                        format!("gpu/{id}"),
                        if severity > 0 { health } else { "ok".into() },
                    );
                    let key = format!("{id}/{}", g.uuid);
                    let old = self.previous.get(&key);
                    present.insert(key, now);
                    let Some(dt) = old.map(|v| now - v).filter(|v| *v > 0. && *v <= 60.) else {
                        continue;
                    };
                    let sample = Bucket::sample(g, dt, severity);
                    bucket.hours.entry(hour.clone()).or_default().add(&sample);
                    bucket
                        .models
                        .entry(g.name.clone())
                        .or_default()
                        .add(&sample);
                    bucket.devices.entry(id).or_default().add(&sample);
                    for part in n.partition.split(',').filter(|p| !p.is_empty()) {
                        bucket
                            .partitions
                            .entry(part.into())
                            .or_default()
                            .add(&sample);
                    }
                }
            }
        }
        for (key, state) in &states {
            let was = self.states.get(key);
            if was != Some(state) && (was.is_some() || state != "ok") {
                self.events.push_back(Event {
                    at: t.timestamp(),
                    day: day.clone(),
                    source: key.clone(),
                    state: state.clone(),
                });
                if self.events.len() > 2048 {
                    self.events.pop_front();
                }
            }
        }
        // Preserve prior hardware alerts through controller outages for recovery events.
        if current {
            self.states = states;
        } else {
            self.states.extend(states);
        }
        self.previous = present;
    }
    fn summary(&self, from: &str, to: &str) -> Value {
        let mut all = Bucket::default();
        let mut daily = BTreeMap::new();
        let (mut hours, mut models, mut partitions, mut devices) = (
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
        );
        for (date, d) in self
            .days
            .iter()
            .filter(|(k, _)| k.as_str() >= from && k.as_str() <= to)
        {
            let mut day = Bucket::default();
            for b in d.hours.values() {
                day.add(b);
            }
            all.add(&day);
            daily.insert(date, day.report());
            for (src, dst) in [
                (&d.hours, &mut hours),
                (&d.models, &mut models),
                (&d.partitions, &mut partitions),
                (&d.devices, &mut devices),
            ] {
                for (k, b) in src {
                    dst.entry(k).or_insert_with(Bucket::default).add(b);
                }
            }
        }
        let report = |m: BTreeMap<&String, Bucket>| {
            m.into_iter()
                .map(|(k, b)| (k.clone(), b.report()))
                .collect::<BTreeMap<_, _>>()
        };
        json!({"version":1,"from":from,"to":to,"total":all.report(),"days":daily,"hour_of_day":report(hours),"models":report(models),
            "partitions":report(partitions),"devices":report(devices),
            "events":self.events.iter().filter(|e|e.day.as_str()>=from&&e.day.as_str()<=to).collect::<Vec<_>>()})
    }
}
pub(crate) struct Recorder {
    path: PathBuf,
    archive: Option<Archive>,
    last: Option<f64>,
    dirty: bool,
}
impl Recorder {
    pub fn open(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let archive = match Archive::read(&path, true) {
            Ok(a) => Some(a),
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                Some(Archive::default())
            }
            Err(e) => {
                eprintln!("[collector] cluster history disabled, preserving file: {e}");
                None
            }
        };
        Self {
            path,
            archive,
            last: None,
            dirty: false,
        }
    }
    pub fn observe(&mut self, data: &Snapshot, now: f64) {
        if let Some(a) = &mut self.archive {
            a.observe(data, now);
            self.dirty = true;
        }
    }
    pub fn save(&mut self, t: f64, force: bool) {
        let Some(a) = &mut self.archive else { return };
        if !self.dirty || (!force && self.last.is_some_and(|last| t - last < 60.)) {
            return;
        }
        self.last = Some(t);
        let mut save = || -> Result<()> {
            let mut bytes = serde_json::to_vec(a)?;
            while bytes.len() as u64 > MAX_SIZE && a.days.len() > 1 {
                a.days.pop_first();
                bytes = serde_json::to_vec(a)?;
            }
            if bytes.len() as u64 > MAX_SIZE {
                return Err("cluster history too large".into());
            }
            runtime::atomic_write(&self.path, &bytes, 0o644, false)
        };
        match save() {
            Ok(()) => self.dirty = false,
            Err(e) => eprintln!("[collector] cluster history: {e}"),
        }
    }
}
#[derive(clap::Args)]
pub struct Window {
    #[arg(default_value="7",value_parser=clap::value_parser!(u64).range(1..=90))]
    days: u64,
    #[arg(long)]
    json: bool,
}
pub fn summary(from: &str, to: &str) -> Result<Value> {
    for dir in runtime::state_candidates() {
        let path = dir.join(FILE);
        if path.try_exists()? {
            return Ok(Archive::read(&path, false)?.summary(from, to));
        }
    }
    Err("cluster history unavailable, check collector version and state directory".into())
}
pub fn view(o: Window, section: &str) -> Result<i32> {
    let mut report = summary(
        &usage::window(o.days),
        &Local::now().format("%Y-%m-%d").to_string(),
    )?;
    if let Some(obj) = report.as_object_mut() {
        obj.retain(|k, _| {
            matches!(k.as_str(), "from" | "to" | "version")
                || match section {
                    "events" => k == "events",
                    "energy" => matches!(k.as_str(), "total" | "days" | "models" | "devices"),
                    _ => !matches!(k.as_str(), "events" | "devices"),
                }
        });
    }
    analytics::print_report(&report, o.json)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Node;
    #[test]
    fn energy_avoids_gaps_shared_partitions_and_stale_data() {
        let mut a = Archive::default();
        let mut d = Snapshot {
            nodes: vec![Node {
                name: "n".into(),
                partition: "a,b".into(),
                state: "idle".into(),
                gpus: vec![Gpu {
                    index: "0".into(),
                    power: "600".into(),
                    temp: "87".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        for t in [0., 60., 180., 181., 182.] {
            d.nodes[0].stale = t == 181.;
            a.observe(&d, t);
        }
        let v = a.summary("", "9999");
        assert_eq!(v["total"]["energy_kwh"], 0.01);
        assert_eq!(v["partitions"]["b"]["energy_kwh"], 0.01);
        assert_eq!(v["total"]["mean_util_pct"], Value::Null);
        assert!(v["events"].to_string().contains("HOT"));
        d.nodes[0].gpus[0].temp = "50".into();
        a.observe(&d, 183.);
        assert_eq!(a.events.back().unwrap().state, "ok");
        a.observe(&d, 91. * 86400.);
        assert!(a.events.is_empty());
    }
}
