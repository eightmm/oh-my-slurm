//! Read-only views of the published snapshot. Polling never calls a scheduler.
use crate::{
    Result, analytics, cli,
    model::{Snapshot, number},
    placement, rules, runtime,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(clap::Args)]
pub struct Options {
    #[arg(long, default_value = "")]
    pub partition: String,
    #[arg(long)]
    pub json: bool,
}
#[derive(clap::Args)]
pub struct Watch {
    #[arg(default_value="free",value_parser=["nodes","free","health","top"])]
    view: String,
    #[arg(long,default_value_t=5,value_parser=clap::value_parser!(u64).range(1..))]
    interval: u64,
    #[arg(long,value_parser=clap::value_parser!(u64).range(1..))]
    count: Option<u64>,
    #[command(flatten)]
    options: Options,
}
pub fn watch(o: Watch) -> Result<i32> {
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone())?;
    let mut n = 0;
    loop {
        let data = cli::checked(runtime::read_snapshot(Some(30.))?)?;
        let report = rows(&data, &o.view, &o.options.partition);
        if o.options.json {
            println!("{}", serde_json::to_string(&report)?);
        } else {
            analytics::print_report(&report, false)?;
        }
        n += 1;
        if o.count == Some(n) {
            return Ok(0);
        }
        let t = Instant::now();
        while t.elapsed().as_secs() < o.interval {
            if stop.load(Ordering::Relaxed) {
                return Ok(130);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
fn rows(data: &Snapshot, view: &str, part: &str) -> Value {
    let now = runtime::now();
    let mut rows = Vec::new();
    let mut free = 0;
    let mut largest = 0;
    for node in data
        .nodes
        .iter()
        .filter(|n| part.is_empty() || n.partition.split(',').any(|p| p == part))
    {
        let usable = placement::available(node, data, part);
        free += usable;
        largest = largest.max(usable);
        let current = rules::scheduler_current(node) && !node.stale && node.error.is_empty();
        if matches!(view, "health" | "top") {
            for gpu in &node.gpus {
                let (health, severity) = rules::health(gpu, now);
                rows.push(json!({
                    "node":node.name, "gpu":gpu.index, "model":gpu.name,
                    "status":if current { health.as_str() } else { "unavailable" },
                    "severity":current.then_some(severity),
                    "temp_c":current.then(||number(&gpu.temp)),
                    "power_w":current.then(||number(&gpu.power)),
                    "util_pct":current.then(||number(&gpu.util)),
                    "ecc":current.then(||number(&gpu.ecc)),
                    "memory_mib":current.then(||number(&gpu.mem_used)),
                    "allocated":current.then(||gpu.has_alloc())
                }));
            }
        } else if view != "free" || usable > 0 {
            let models = node
                .gpus
                .iter()
                .map(|g| &g.name)
                .collect::<std::collections::BTreeSet<_>>();
            rows.push(json!({
                "node":node.name, "partition":node.partition, "state":node.state, "current":current,
                "free_gpus":usable, "gpus":node.gpus.len(), "models":models,
                "cpu_spare":current.then(||rules::spare_cpus(node)),
                "ram_spare_mib":current.then(||rules::spare_ram(node))
            }));
        }
    }
    if matches!(view, "top" | "health") {
        let sort = if view == "top" {
            "util_pct"
        } else {
            "severity"
        };
        rows.sort_by(|a, b| {
            b[sort]
                .as_f64()
                .partial_cmp(&a[sort].as_f64())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    json!({"version":1,"view":view,"published":data.ts,"free_gpus":free,"largest_single_node":largest,"rows":rows})
}
pub fn run(o: Options, view: &str) -> Result<i32> {
    let data = cli::checked(cli::snapshot()?)?;
    let report = rows(&data, view, &o.partition);
    if view == "export" {
        let mut w = std::io::stdout().lock();
        use std::io::Write;
        writeln!(
            w,
            "node,partition,state,current,gpus,free_gpus,cpu_spare,ram_spare_mib"
        )?;
        for row in report["rows"].as_array().into_iter().flatten() {
            let field = |k: &str| match &row[k] {
                Value::String(s) => {
                    let prefix = if s.trim_start().starts_with(['=', '+', '-', '@']) {
                        "'"
                    } else {
                        ""
                    };
                    format!("\"{prefix}{}\"", cli::terminal_safe(s).replace('"', "\"\""))
                }
                Value::Null => String::new(),
                v => v.to_string(),
            };
            writeln!(
                w,
                "{}",
                [
                    "node",
                    "partition",
                    "state",
                    "current",
                    "gpus",
                    "free_gpus",
                    "cpu_spare",
                    "ram_spare_mib"
                ]
                .map(field)
                .join(",")
            )?;
        }
        return Ok(0);
    }
    analytics::print_report(&report, o.json)
}
#[derive(clap::Args)]
pub struct Array {
    id: u64,
    #[arg(long)]
    json: bool,
}
pub fn array(o: Array) -> Result<i32> {
    let d = cli::checked(cli::snapshot()?)?;
    let prefix = format!("{}_", o.id);
    let running = d
        .jobs
        .iter()
        .filter(|j| j.jobid.starts_with(&prefix))
        .map(|j| json!({"jobid":j.jobid,"nodes":j.node,"elapsed":j.elapsed}))
        .collect::<Vec<_>>();
    let pending = d
        .pending
        .iter()
        .filter(|j| j.jobid.starts_with(&prefix))
        .map(|j| json!({"jobid":j.jobid,"reason":rules::pending_reason(j)}))
        .collect::<Vec<_>>();
    if running.is_empty() && pending.is_empty() {
        return Err("array absent from current queue".into());
    }
    analytics::print_report(
        &json!({"version":1,"array":o.id,"running":running,"pending":pending}),
        o.json,
    )
}
pub fn deps(o: analytics::JobOptions) -> Result<i32> {
    if !crate::scheduler::valid_job_id(&o.jobid) {
        return Err("invalid job ID".into());
    }
    let d = cli::checked(cli::snapshot()?)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut ids = vec![o.jobid.clone()];
    let mut links = Vec::new();
    while let Some(id) = ids.pop() {
        if seen.len() >= 256 || !seen.insert(id.clone()) {
            continue;
        }
        let Some(p) = d.pending.iter().find(|p| p.jobid == id) else {
            let state = if d.jobs.iter().any(|j| j.jobid == id) {
                "running"
            } else {
                "unknown"
            };
            links.push(json!({"jobid":id,"status":state}));
            continue;
        };
        links.push(json!({"jobid":id,"status":"pending","dependency":p.dependency,"reason":rules::pending_reason(p)}));
        for clause in p.dependency.split([',', '?']) {
            for parent in clause.split(':').skip(1) {
                let id = parent.split(['+', '(']).next().unwrap_or("");
                if crate::scheduler::valid_job_id(id) && ids.len() < 256 {
                    ids.push(id.into());
                }
            }
        }
    }
    analytics::print_report(
        &json!({"version":1,"root":o.jobid,"jobs":links,"limit":256}),
        o.json,
    )
}
pub fn limits(json_output: bool) -> Result<i32> {
    let data = runtime::read_snapshot(Some(30.))?;
    let policy = data.policy;
    if !policy.fresh(runtime::now()) {
        return Err("published limits unavailable or stale".into());
    }
    let user = cli::current_user();
    analytics::print_report(
        &json!({"version":1,"user":user,"account":policy.limits.iter().find(|l|l.user==user),"qos":policy.qos,"partitions":policy.partitions}),
        json_output,
    )
}
