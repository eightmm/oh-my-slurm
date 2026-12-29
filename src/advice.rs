//! Static checks for a deliberately limited subset of SBATCH. Never source the script.
use crate::{
    Result,
    analytics::{self, JobOptions},
    model::Snapshot,
    placement::{self, Demand},
    runtime, scheduler,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(clap::Args)]
pub struct Check {
    script: PathBuf,
    #[arg(long)]
    json: bool,
}
#[derive(clap::Args)]
pub struct Compare {
    first: String,
    second: String,
    #[arg(long)]
    json: bool,
}

fn seconds(value: &str) -> Option<u64> {
    let (days, t) = value
        .split_once('-')
        .map_or((None, value), |(d, t)| (Some(d), t));
    let parts = t
        .split(':')
        .map(str::parse::<u64>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;
    let (h, m, s) = match (days, parts.as_slice()) {
        (Some(_), [h]) => (*h, 0, 0),
        (Some(_), [h, m]) => (*h, *m, 0),
        (None, [m]) => (0, *m, 0),
        (None, [m, s]) => (0, *m, *s),
        (_, [h, m, s]) => (*h, *m, *s),
        _ => return None,
    };
    if s >= 60 || (days.is_some() || parts.len() == 3) && m >= 60 {
        return None;
    }
    days.unwrap_or("0")
        .parse::<u64>()
        .ok()?
        .checked_mul(86400)?
        .checked_add(h.checked_mul(3600)?)?
        .checked_add(m.checked_mul(60)?)?
        .checked_add(s)
}

fn canonical(k: &str) -> Option<&'static str> {
    Some(match k {
        "-p" | "--partition" => "partition",
        "-q" | "--qos" => "qos",
        "-G" | "--gpus" => "gpus",
        "--gpus-per-node" => "gpus-per-node",
        "--gres" => "gres",
        "-N" | "--nodes" => "nodes",
        "-c" | "--cpus-per-task" => "cpus-per-task",
        "-n" | "--ntasks" => "ntasks",
        "--ntasks-per-node" => "ntasks-per-node",
        "--mem" => "mem",
        "--mem-per-cpu" => "mem-per-cpu",
        "--mem-per-gpu" => "mem-per-gpu",
        "-t" | "--time" => "time",
        "-a" | "--array" => "array",
        "-o" | "--output" => "output",
        "-e" | "--error" => "error",
        "-D" | "--chdir" => "chdir",
        "-x" | "--exclude" => "exclude",
        "-J" | "--job-name" => "job-name",
        "-A" | "--account" => "account",
        _ => return None,
    })
}
// Validate array ranges without allocating one entry per task.
fn valid_array(raw: &str) -> bool {
    let (ranges, throttle) = raw.split_once('%').unwrap_or((raw, "1"));
    throttle.parse::<u32>().is_ok_and(|n|n>0) && ranges.split(',').all(|range|{
        let (span,step)=range.split_once(':').unwrap_or((range,"1"));
        let (lo,hi)=span.split_once('-').unwrap_or((span,span));
        matches!((lo.parse::<u32>(),hi.parse::<u32>(),step.parse::<u32>()),(Ok(l),Ok(h),Ok(s)) if h>=l && s>0)
    })
}

fn inspect(text: &str, data: Option<&Snapshot>) -> Value {
    let mut errors = Vec::<String>::new();
    let mut warnings = Vec::<String>::new();
    let mut values = BTreeMap::new();
    let mut body = false;
    let mut partial = false;
    if !text.starts_with("#!") {
        errors.push("missing interpreter on line 1".into());
    }
    if text.contains('\r') {
        errors.push("convert CRLF to LF".into());
    }
    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !line.starts_with('#') {
            body = true;
            continue;
        }
        let Some(spec) = line.strip_prefix("#SBATCH") else {
            continue;
        };
        let loc = idx + 1;
        if body {
            warnings.push(format!("line {loc}: directive ignored after first command"));
            continue;
        }
        let mut words = spec.split_whitespace().peekable();
        while let Some(word) = words.next() {
            if word.starts_with('#') {
                break;
            }
            let (flag, inline) = if let Some((flag, value)) = word.split_once('=') {
                (flag, Some(value))
            } else if word.starts_with('-')
                && !word.starts_with("--")
                && word.len() > 2
                && word.is_char_boundary(2)
            {
                (&word[..2], Some(&word[2..]))
            } else {
                (word, None)
            };
            let Some(key) = canonical(flag) else {
                warnings.push(format!(
                    "line {loc}: unsupported directive or complex quoting, verify manually"
                ));
                partial = true;
                break;
            };
            let Some(value) = inline
                .or_else(|| words.next_if(|v| !v.starts_with(['-', '#'])))
                .filter(|s| !s.is_empty())
            else {
                errors.push(format!("line {loc}: missing value for {key}"));
                continue;
            };
            if value.contains(['$', '\u{60}', '\\'])
                || (value.starts_with(['\'', '"']) && !value.ends_with(['\'', '"']))
            {
                warnings.push(format!(
                    "line {loc}: expansion or quoting not evaluated for {key}"
                ));
                partial = true;
                break;
            }
            if values
                .insert(key, value.trim_matches(['\'', '"']))
                .is_some()
            {
                warnings.push(format!("line {loc}: duplicate {key}, checking last value"));
            }
        }
    }
    if !body {
        warnings.push("no executable lines detected".into());
    }
    let get = |key: &str| values.get(key).copied().unwrap_or("");
    let mut positive = |key: &str, default: u32| -> u32 {
        if !values.contains_key(key) {
            return default;
        }
        if let Ok(n) = get(key).parse::<u32>()
            && n > 0
        {
            return n;
        }
        errors.push(format!(
            "{key} requires a positive integer (ranges unsupported)"
        ));
        default
    };
    let nodes = positive("nodes", 1);
    let tasks = positive("ntasks", nodes);
    let per_node = positive("ntasks-per-node", tasks.div_ceil(nodes));
    let cpus = positive("cpus-per-task", 1).saturating_mul(per_node);
    if per_node.saturating_mul(nodes) < tasks {
        errors.push("ntasks exceeds nodes × ntasks-per-node".into());
    }
    let gpu_options = ["gres", "gpus", "gpus-per-node"];
    let mut gpus = 0;
    let mut model = "";
    let mut seen = false;
    for k in gpu_options {
        for item in get(k).split(',').filter(|s| !s.is_empty()) {
            let value = if k == "gres" {
                if item == "gpu" {
                    "1"
                } else if let Some(v) = item.strip_prefix("gpu:") {
                    v
                } else {
                    continue;
                }
            } else {
                item
            };
            if seen {
                errors.push(
                    "multiple GPU directives or mixed types, use one explicit GPU request".into(),
                );
                break;
            }
            seen = true;
            let (kind, n) = value.rsplit_once(':').unwrap_or(("", value));
            model = kind;
            let Ok(n) = n.parse::<u32>() else {
                errors.push("invalid GPU count".into());
                continue;
            };
            if n == 0 || kind.contains(':') {
                errors.push("invalid GPU request".into());
            }
            gpus = if k == "gpus" {
                if n < nodes {
                    errors.push("total GPUs smaller than node count".into());
                }
                n.div_ceil(nodes)
            } else {
                n
            };
        }
    }
    let mut ram = 0.;
    let mut memory = false;
    for (k, mult) in [("mem", 1), ("mem-per-cpu", cpus), ("mem-per-gpu", gpus)] {
        if !values.contains_key(k) {
            continue;
        }
        if memory {
            errors.push("memory directives are mutually exclusive".into());
        }
        memory = true;
        if mult == 0 {
            errors.push("mem-per-gpu requires GPUs".into());
        }
        match scheduler::mem_mib(get(k), 1) {
            Some(0.) => {
                warnings.push("zero memory requests all available memory".into());
                partial = true;
            }
            Some(v) if (v * f64::from(mult)).is_finite() => ram = v * f64::from(mult) / 1024.,
            _ => errors.push(format!("invalid {k}")),
        }
    }
    let time = seconds(get("time"));
    if get("time").is_empty() {
        warnings.push("no explicit time limit".into());
    } else if time.is_none() {
        errors.push("invalid time limit".into());
    }
    if !get("array").is_empty() {
        if !valid_array(get("array")) {
            errors.push("invalid array range, stride or throttle".into());
        }
        for key in ["output", "error"] {
            if values.contains_key(key) && !get(key).contains("%a") && !get(key).contains("%j") {
                warnings.push(format!("array {key} may overwrite another task, use %A_%a"));
            }
        }
    }
    let part = get("partition");
    let qos = get("qos");
    let demand = Demand {
        gpus,
        model,
        partition: part,
        cpus,
        ram,
        qos,
        exclude: get("exclude"),
        ..Default::default()
    };
    if values.contains_key("chdir") && !std::path::Path::new(get("chdir")).is_dir() {
        warnings.push("working directory unavailable on this host".into());
    }
    for key in ["output", "error"] {
        if let Some(parent) = std::path::Path::new(get(key))
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            && !parent.to_string_lossy().contains('%')
            && !std::path::Path::new(get("chdir")).join(parent).is_dir()
        {
            warnings.push(format!("{key} directory unavailable on this host"));
        }
    }
    let mut candidates = None;
    if let Some(data) = data {
        let policy = &data.policy;
        let exceeds = |s: &str| {
            seconds(s)
                .zip(time)
                .is_some_and(|(limit, t)| limit > 0 && (t == 0 || t > limit))
        };
        if policy.fresh(runtime::now()) {
            if let Some(p) = policy.partitions.iter().find(|p| p.name == part) {
                if exceeds(&p.max_time) {
                    errors.push("time exceeds partition maximum".into());
                }
                if !placement::allows_qos(&p.allow_qos, qos) {
                    errors.push("QOS unavailable on partition".into());
                }
                if p.max_cpus_per_node > 0 && cpus > p.max_cpus_per_node {
                    errors.push("CPU request exceeds partition maximum".into());
                }
            } else if !part.is_empty() && !part.contains(',') {
                warnings.push("partition not in published policy".into());
            }
            if let Some(q) = policy.qos.iter().find(|q| q.name == qos) {
                if exceeds(&q.max_wall) {
                    errors.push("time exceeds QOS maximum".into());
                }
                if q.gpus_per_job > 0 && gpus.saturating_mul(nodes) > q.gpus_per_job {
                    errors.push("GPU request exceeds QOS per-job maximum".into());
                }
            }
        } else {
            warnings.push("published limits missing or stale".into());
        }
        if !partial && errors.is_empty() {
            let plan = placement::plan(data, demand, nodes as usize);
            if plan.chosen.is_empty() {
                warnings.push("no current match, job may need to wait".into());
            }
            candidates = Some(plan.chosen);
        }
    } else {
        warnings.push("fresh scheduler snapshot unavailable, static checks only".into());
    }
    json!({"version":1,"ok":errors.is_empty(),"errors":errors,"warnings":warnings,"partial":partial,
        "estimated_per_node":{"gpus":gpus,"cpus":cpus,"ram_gib":ram,"model":model},"nodes":nodes,"candidates":candidates})
}
pub fn check(o: Check) -> Result<i32> {
    let (bytes, _) = runtime::read_regular(&o.script, 1 << 20, None)?;
    let data = runtime::read_snapshot(Some(30.))
        .and_then(crate::cli::checked)
        .ok();
    let report = inspect(std::str::from_utf8(&bytes)?, data.as_ref());
    analytics::print_report(&report, o.json)?;
    Ok(i32::from(report["ok"] != true))
}
fn suggest(s: &Value) -> Value {
    let mut notes = Vec::new();
    let mut flags = Vec::new();
    let polls = s["polls"].as_u64().unwrap_or(0);
    let samples = |k: &str| s[k]["samples"].as_u64().unwrap_or(0);
    let enough = |k: &str| polls >= 5 && samples(k) >= polls.saturating_mul(8).div_ceil(10);
    let peak = |k: &str| s[k]["peak"].as_f64().unwrap_or(0.);
    let single = s["nodes"] == 1;
    if !single {
        notes.push("Check per-node peaks before resizing distributed jobs.");
    }
    if s["oom_kill_max"].as_u64().unwrap_or(0) > 0 {
        notes.push("OOM observed. Check the limit before resizing memory.");
    } else if single && enough("ram_mib") && peak("ram_mib") > 0. {
        let mib = peak("ram_mib").max(s["cgroup_peak_sum_mib"].as_f64().unwrap_or(0.));
        flags.push(format!("--mem={:.0}M", (mib * 1.25).ceil()));
    } else {
        notes.push("Insufficient complete RAM observations.");
    }
    if single && enough("cpu_cores") && peak("cpu_cores") > 0. {
        flags.push(format!(
            "--cpus-per-task={:.0}",
            (peak("cpu_cores") * 1.25).ceil()
        ));
    } else {
        notes.push("Insufficient CPU evidence for a single task.");
    }
    if s["gpu_util_pct"]["mean"].as_f64().is_some_and(|v| v < 25.) {
        notes.push("Low sampled GPU use. Check data loading and CPU stalls before resizing.");
    }
    if s["gpu_spread_pct"]["mean"]
        .as_f64()
        .is_some_and(|v| v >= 30.)
    {
        notes.push("Uneven GPU utilization. Check rank placement and batch distribution.");
    }
    let vram = peak("vram_per_gpu_mib");
    json!({"version":1,"jobid":s["jobid"],"basis":"sampled peaks + 25% headroom, assumes one task, verify before submission",
        "suggested_flags":flags,"observed_vram_mib":(vram>0.).then_some(vram),"notes":notes})
}
pub fn recommend(o: JobOptions) -> Result<i32> {
    analytics::print_report(&suggest(&analytics::lookup(&o.jobid)?), o.json)
}
pub fn compare(o: Compare) -> Result<i32> {
    let first = analytics::lookup(&o.first)?;
    let second = analytics::lookup(&o.second)?;
    let rows = [
        "gpu_util_pct",
        "cpu_cores",
        "ram_mib",
        "vram_per_gpu_mib",
        "gpu_spread_pct",
    ]
    .into_iter()
    .map(|key| {
        let delta = second[key]["mean"]
            .as_f64()
            .zip(first[key]["mean"].as_f64())
            .map(|(b, a)| b - a);
        (
            key,
            json!({"first":first[key],"second":second[key],"mean_delta":delta}),
        )
    })
    .collect::<BTreeMap<_, _>>();
    analytics::print_report(
        &json!({"version":1,"first":o.first,"second":o.second,"metrics":rows}),
        o.json,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn array_limits_and_policy_are_checked_without_expansion() {
        assert!(valid_array("1-900000000:2,4%2"));
        for value in ["1-0", "0-1:0", "1-3%0", "2,x"] {
            assert!(!valid_array(value));
        }
        let data = Snapshot {
            policy: crate::model::Policy {
                observed_at: runtime::now(),
                partitions: vec![crate::model::Partition {
                    name: "gpu".into(),
                    state: "UP".into(),
                    max_time: "01:00:00".into(),
                    allow_qos: "all except slow".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let s = inspect(
            "#!/bin/sh\n#SBATCH -p gpu -q slow -t 90 -a 1-20%2 -o log.txt\ntrue",
            Some(&data),
        );
        assert_eq!(s["errors"].as_array().unwrap().len(), 2);
        assert!(s["warnings"].to_string().contains("overwrite"));
    }
    #[test]
    fn check_only_headers_and_limits() {
        let s = inspect(
            "#!/bin/bash\n#SBATCH -N2 -c 4 --gpus-per-node=a100:2 --mem-per-cpu=2G -t 1-00:00\ntrue\n#SBATCH --mem=20G",
            None,
        );
        assert_eq!(s["ok"], true);
        assert_eq!(s["estimated_per_node"]["ram_gib"], 8.);
        assert!(s.to_string().contains("ignored after"));
        assert_eq!(seconds("1-00:00"), Some(86400));
        let s = inspect(
            "#!/bin/sh\n#SBATCH --mem=2G --mem-per-cpu=1G -N0 --time=2:61",
            None,
        );
        assert_eq!(s["errors"].as_array().unwrap().len(), 3);
        assert!(inspect("#!/bin/sh\n#SBATCH -p $PART\ntrue", None)["partial"] == true);
    }
    #[test]
    fn avoid_recommending_memory_when_oom_or_undersampled() {
        let mut s = json!({"nodes":1,"polls":10,"ram_mib":{"samples":9,"peak":1024}});
        assert_eq!(suggest(&s)["suggested_flags"][0], "--mem=1280M");
        s["oom_kill_max"] = json!(1);
        assert_eq!(suggest(&s)["suggested_flags"], json!([]));
        s["oom_kill_max"] = json!(0);
        s["polls"] = json!(20);
        assert_eq!(suggest(&s)["suggested_flags"], json!([]));
    }
}
