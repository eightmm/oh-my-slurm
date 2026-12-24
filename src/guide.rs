use crate::{
    Result,
    cli::quote,
    model::{Node, Policy},
    rules, runtime,
    terminal::{ColorMode, Tone, paint},
    welcome::{Config, load_config},
};
use std::{collections::BTreeMap, io::Write, path::PathBuf};

#[derive(clap::Args)]
pub struct Options {
    #[arg(long, value_enum, default_value = "auto")]
    pub color: ColorMode,
    #[arg(
        long,
        default_value = "/etc/sgpu/welcome.json",
        help = "Optional public, administrator-owned rules, contact and submission notes"
    )]
    pub config: PathBuf,
}

pub fn run(options: Options) -> Result<i32> {
    let config = load_config(&options.config);
    // Limits change rarely, so an old snapshot is still useful when labelled.
    let snapshot = runtime::read_snapshot(None).unwrap_or_default();
    let config_bad = config.is_none();
    let text = render(
        &snapshot.policy,
        &snapshot.nodes,
        &config.unwrap_or_default(),
        config_bad,
        runtime::now(),
        options.color.stdout(),
    );
    // A closed pager is not an error.
    let _ = std::io::stdout().write_all(text.as_bytes());
    Ok(0)
}

/// `30-00:00:00` as `30d`; values without a whole unit keep Slurm's form.
fn wall(raw: &str) -> String {
    match rules::duration(raw) {
        Some(sec) if sec > 0 && sec.is_multiple_of(86400) => format!("{}d", sec / 86400),
        Some(sec) if sec > 0 && sec.is_multiple_of(3600) => format!("{}h", sec / 3600),
        _ if raw.is_empty() || raw == "UNLIMITED" => "no limit".into(),
        _ => raw.into(),
    }
}

fn render(
    policy: &Policy,
    nodes: &[Node],
    config: &Config,
    config_bad: bool,
    now: f64,
    color: bool,
) -> String {
    let mut out = String::new();
    let mut line = |text: &str, tone: Tone| {
        out.push_str(&paint(text.trim_end(), tone, color));
        out.push('\n');
    };
    line(
        &if config.title.is_empty() {
            "Cluster guide".to_string()
        } else {
            format!("{} | guide", config.title)
        },
        Tone::Heading,
    );
    if config_bad {
        line(
            "! Site rules and contact unavailable: display settings are invalid",
            Tone::Busy,
        );
    }

    let mut examples = Vec::new();
    if policy.observed_at <= 0.0 {
        line(
            "! Partition and QOS limits are not published by the collector yet",
            Tone::Busy,
        );
    } else {
        if !policy.fresh(now) {
            line(
                &format!(
                    "! Limits below were read {} ago and may be outdated",
                    rules::span((now - policy.observed_at).max(0.0) as u64)
                ),
                Tone::Busy,
            );
        }
        let capacity = rules::capacity(nodes, policy);
        line("\nPartitions (-p)", Tone::Heading);
        for partition in &policy.partitions {
            let gpus = rules::partition_gpus(partition, nodes, &policy.partitions);
            let mut flags = Vec::new();
            if partition.is_default {
                flags.push("default".to_string());
            }
            if partition.restricted {
                flags.push("restricted access".into());
            }
            if partition.state != "UP" {
                flags.push(format!("state {}", partition.state));
            }
            flags.push(format!("max {}", wall(&partition.max_time)));
            line(
                &format!("  {}  ({})", partition.name, flags.join(", ")),
                Tone::Value,
            );
            if gpus.is_empty() {
                let mut limits = Vec::new();
                if rules::cpu_only(partition, nodes, &policy.partitions) {
                    limits.push("CPU jobs".to_string());
                }
                if partition.max_cpus_per_node > 0 {
                    limits.push(format!("max {} CPU per node", partition.max_cpus_per_node));
                }
                if partition.max_mem_per_cpu > 0 {
                    limits.push(format!("max {} MB RAM per CPU", partition.max_mem_per_cpu));
                }
                if !limits.is_empty() {
                    line(&format!("    {}", limits.join(" | ")), Tone::Normal);
                }
            } else {
                let models: Vec<_> = gpus
                    .iter()
                    .map(|(model, (count, vram))| {
                        format!(
                            "{}{} x{count}",
                            if model.is_empty() { "gpu" } else { model },
                            vram.map(|v| format!(" {v}G")).unwrap_or_default()
                        )
                    })
                    .collect();
                line(&format!("    GPUs: {}", models.join(", ")), Tone::Normal);
                let mut share = Vec::new();
                if partition.cpus_per_gpu > 0 {
                    share.push(format!("{} CPU", partition.cpus_per_gpu));
                }
                if partition.mem_per_gpu > 0 {
                    share.push(format!("{} MB RAM", partition.mem_per_gpu));
                }
                if !share.is_empty() {
                    line(
                        &format!("    default per GPU: {}", share.join(" + ")),
                        Tone::Normal,
                    );
                }
            }
            if !matches!(partition.allow_qos.as_str(), "" | "ALL") {
                line(&format!("    QOS: {}", partition.allow_qos), Tone::Muted);
            }
        }
        let open = || {
            policy
                .partitions
                .iter()
                .filter(|p| p.state == "UP" && !p.restricted)
        };
        let gpu = open()
            .filter_map(|p| {
                let row = capacity.gpus.iter().find(|gpu| gpu.partition == p.name)?;
                Some((!p.is_default, submit(&row.partition, &row.model)))
            })
            .min_by_key(|(order, _)| *order);
        if let Some((_, command)) = gpu {
            examples.push(format!("  GPU job: {command}"));
        }
        if let Some(cpu) = open().find(|p| capacity.cpus.iter().any(|c| c.partition == p.name)) {
            let count = if cpu.max_cpus_per_node > 0 {
                cpu.max_cpus_per_node.min(4)
            } else {
                4
            };
            examples.push(format!(
                "  CPU job: sbatch -p {} -c {count} job.sh",
                quote(&cpu.name)
            ));
        }
        if !policy.qos.is_empty() {
            line("\nTime limits (--qos)", Tone::Heading);
            let mut rows: Vec<_> = policy.qos.iter().collect();
            rows.sort_by_key(|q| rules::duration(&q.max_wall).unwrap_or(u64::MAX));
            for qos in rows {
                let mut limits = vec![format!("max {}", wall(&qos.max_wall))];
                for (value, unit) in [
                    (qos.gpus_per_job, "GPU per job"),
                    (qos.gpus_per_user, "GPU per user"),
                    (qos.jobs_per_user, "running jobs"),
                ] {
                    if value > 0 {
                        limits.push(format!("{value} {unit}"));
                    }
                }
                line(
                    &format!("  {:<12} {}", qos.name, limits.join(" | ")),
                    Tone::Normal,
                );
            }
        }
    }

    examples.extend(config.submit.iter().map(|note| format!("  {note}")));
    let commands = BTreeMap::from([
        ("sgpu", "live GPU, node and job monitor"),
        ("sgpu explain JOBID", "why a job is still waiting"),
        ("chkqueue --mine", "my waiting jobs"),
        ("chkfail", "my failed jobs in the last 24h"),
        ("chkthread", "CPU threads per user and node"),
    ]);
    let commands: Vec<_> = commands
        .iter()
        .map(|(name, text)| format!("  {name:<20} {text}"))
        .collect();
    let rules: Vec<_> = config
        .rules
        .iter()
        .map(|rule| format!("  - {rule}"))
        .collect();
    let mut help = Vec::new();
    if !config.guide.is_empty() {
        help.push(format!("  Full guide: {}", config.guide));
    }
    if !config.contact.is_empty() {
        help.push(format!("  Contact: {}", config.contact));
    }
    for (title, rows) in [
        ("Submit", &examples),
        ("Rules", &rules),
        ("Check", &commands),
        ("Help", &help),
    ] {
        if !rows.is_empty() {
            line(&format!("\n{title}"), Tone::Heading);
            for row in rows {
                line(row, Tone::Normal);
            }
        }
    }
    line(
        "\nYour account can have lower limits. Slurm decides final admission.",
        Tone::Muted,
    );
    out
}

/// An explicit partition also works where no submit plugin routes GPU types.
pub(crate) fn submit(partition: &str, model: &str) -> String {
    format!(
        "sbatch -p {} --gres=gpu:{}1 job.sh",
        quote(partition),
        if model.is_empty() {
            String::new()
        } else {
            format!("{}:", quote(model))
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Partition, Qos};

    #[test]
    fn guide_combines_live_limits_with_site_text_and_labels_missing_data() {
        let policy = Policy {
            observed_at: 1000.0,
            partitions: vec![
                Partition {
                    name: "ada".into(),
                    state: "UP".into(),
                    cpus_per_gpu: 6,
                    mem_per_gpu: 25000,
                    max_time: "30-00:00:00".into(),
                    allow_qos: "short".into(),
                    ..Default::default()
                },
                Partition {
                    name: "cpu".into(),
                    state: "UP".into(),
                    is_default: true,
                    max_cpus_per_node: 2,
                    max_time: "UNLIMITED".into(),
                    ..Default::default()
                },
            ],
            qos: vec![Qos {
                name: "short".into(),
                max_wall: "12:00:00".into(),
                gpus_per_job: 4,
                ..Default::default()
            }],
            ..Default::default()
        };
        let nodes = [Node {
            state: "idle".into(),
            partition: "ada,cpu".into(),
            cpus: "8".into(),
            cpu_alloc: "0".into(),
            gres: "gpu:6000ada:8".into(),
            ..Default::default()
        }];
        let config = Config {
            rules: vec!["Login node is not for computing".into()],
            contact: "ops desk".into(),
            submit: vec!["Skip -c on GPU partitions".into()],
            ..Default::default()
        };
        let text = render(&policy, &nodes, &config, false, 1100.0, false);
        for expected in [
            "ada  (max 30d)",
            "GPUs: 6000ada x8",
            "default per GPU: 6 CPU + 25000 MB RAM",
            "cpu  (default, max no limit)",
            "CPU jobs | max 2 CPU per node",
            "short        max 12h | 4 GPU per job",
            "GPU job: sbatch -p ada --gres=gpu:6000ada:1 job.sh",
            "CPU job: sbatch -p cpu -c 2 job.sh",
            "Skip -c on GPU partitions",
            "- Login node is not for computing",
            "Contact: ops desk",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert!(!text.contains("outdated") && !text.contains('\x1b'));
        assert!(render(&policy, &nodes, &config, false, 9000.0, false).contains("outdated"));
        let empty = render(&Policy::default(), &[], &config, true, 1.0, false);
        assert!(empty.contains("not published") && empty.contains("settings are invalid"));
        assert!(!empty.contains("sbatch"));
        assert_eq!(submit("a b", ""), "sbatch -p 'a b' --gres=gpu:1 job.sh");
    }
}
