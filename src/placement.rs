use crate::{
    model::{Node, Partition, Policy, Snapshot},
    rules::{self, FitResult},
    runtime,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Default)]
pub struct Demand<'a> {
    pub gpus: u32,
    pub cpus: u32,
    pub ram: f64,
    pub vram: f64,
    pub model: &'a str,
    pub partition: &'a str,
    pub qos: &'a str,
    pub exclude: &'a str,
}

pub struct Plan {
    pub results: Vec<FitResult>,
    pub partition: String,
    pub chosen: Vec<String>,
}

pub fn room(node: &Node, data: &Snapshot, partition: &str) -> Option<u32> {
    if !rules::schedulable(node)
        || !data.errors.is_empty()
        || !data.scheduler.error.is_empty()
        || data.scheduler.job_backend == "unavailable"
    {
        return Some(0);
    }
    let Some(p) = data.policy.partitions.iter().find(|p| p.name == partition) else {
        return if data.policy.partitions.is_empty() {
            Some(rules::spare_cpus(node).unwrap_or(u32::MAX))
        } else {
            Some(0)
        };
    };
    if data.policy.observed_at > 0. && !data.policy.fresh(runtime::now()) {
        return Some(0);
    }
    policy_room(node, &data.policy, p)
}

pub(crate) fn policy_room(node: &Node, policy: &Policy, p: &Partition) -> Option<u32> {
    if p.state != "UP" {
        return Some(0);
    }
    let cpus = rules::spare_cpus(node)?.min(if p.max_cpus_per_node > 0 {
        p.max_cpus_per_node
    } else {
        u32::MAX
    });
    let mut count = cpus / p.cpus_per_gpu.max(1);
    if policy.memory_scheduled && p.mem_per_gpu > 0 {
        count = count.min((rules::spare_ram(node)? / p.mem_per_gpu).min(u32::MAX as u64) as u32);
    }
    Some(count)
}

pub fn capacity(node: &Node, data: &Snapshot, part: &str) -> usize {
    node.partition
        .split(',')
        .filter(|p| part.is_empty() || part.split(',').any(|v| *p == v))
        .filter_map(|p| room(node, data, p))
        .max()
        .unwrap_or(0) as usize
}
pub fn available(node: &Node, data: &Snapshot, part: &str) -> usize {
    let limit = capacity(node, data, part);
    rules::classes(node, runtime::now())
        .iter()
        .filter(|v| **v == rules::Class::Free)
        .count()
        .min(limit)
}

pub fn allows_qos(rule: &str, qos: &str) -> bool {
    if qos.is_empty() || matches!(rule, "" | "ALL" | "all" | "(null)") {
        return true;
    }
    if let Some(denied) = rule.strip_prefix("all except ") {
        return !denied.split(',').any(|q| q == qos);
    }
    rule.split(',').any(|q| q == qos)
}

pub fn plan(data: &Snapshot, d: Demand<'_>, count: usize) -> Plan {
    let count = count.max(1);
    let mut results = rules::fit(&data.nodes, d.gpus, d.vram, d.model, d.cpus, d.ram, "");
    let nodes: BTreeMap<_, _> = data.nodes.iter().map(|n| (n.name.as_str(), n)).collect();
    let mut options = BTreeMap::new();
    let excluded = crate::scheduler::expand_nodes(d.exclude)
        .map(|names| names.into_iter().collect::<BTreeSet<_>>());
    let limit = data.policy.qos.iter().find(|q| q.name == d.qos);
    let total = (d.gpus as usize).saturating_mul(count);
    for row in &mut results {
        let n = nodes[row.node.as_str()];
        match &excluded {
            None => row.reasons.push("invalid exclusion list".into()),
            Some(names) if names.contains(&n.name) => {
                row.reasons.push("explicitly excluded".into())
            }
            _ => (),
        }
        if !d.qos.is_empty() {
            if limit.is_none() && !data.policy.qos.is_empty() {
                row.reasons.push("QOS missing from published policy".into());
            }
            if let Some(q) = limit
                && [q.gpus_per_job, q.gpus_per_user]
                    .iter()
                    .any(|&v| v > 0 && total > v as usize)
            {
                row.reasons.push("request exceeds QOS GPU limit".into());
            }
        }
        let mut partitions = BTreeSet::new();
        let mut max = 0;
        for p in n
            .partition
            .split(',')
            .filter(|p| d.partition.is_empty() || d.partition.split(',').any(|v| *p == v))
        {
            let policy = data.policy.partitions.iter().find(|part| part.name == p);
            if policy.is_some_and(|rule| !allows_qos(&rule.allow_qos, d.qos)) {
                continue;
            }
            if !data.policy.partitions.is_empty()
                && policy.is_none_or(|v| {
                    v.state != "UP" || (v.max_cpus_per_node > 0 && d.cpus > v.max_cpus_per_node)
                })
            {
                continue;
            }
            let room = if d.gpus == 0 {
                if data.policy.observed_at > 0. && !data.policy.fresh(runtime::now()) {
                    continue;
                }
                rules::spare_cpus(n).unwrap_or(0)
            } else {
                room(n, data, p).unwrap_or(0)
            };
            max = max.max(room);
            if room > 0
                && room >= d.gpus
                && (count == 1 || !p.is_empty())
                && (d.gpus > 0 || rules::spare_cpus(n).is_some_and(|c| c >= d.cpus.max(1)))
            {
                partitions.insert(p.to_owned());
            }
        }
        if d.gpus > 0 {
            row.free_gpus = row.free_gpus.min(max as usize);
        }
        if partitions.is_empty() {
            row.reasons.push(
                "partition/QOS unavailable or insufficient usable CPU/RAM for partition defaults"
                    .into(),
            );
        }
        if !data.errors.is_empty()
            || !data.scheduler.error.is_empty()
            || data.scheduler.job_backend == "unavailable"
        {
            row.reasons.push("scheduler unavailable".into());
        }
        row.eligible = row.reasons.is_empty();
        options.insert(row.node.clone(), partitions);
    }
    results.sort_by_key(|r| {
        let n = nodes[r.node.as_str()];
        if d.gpus == 0 {
            (n.has_gpu, rules::spare_cpus(n).unwrap_or(u32::MAX) as usize)
        } else {
            (false, r.free_gpus)
        }
    });
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    for r in results.iter().filter(|r| r.eligible) {
        for p in &options[&r.node] {
            let set = groups.entry(p.clone()).or_default();
            if set.len() < count {
                set.push(r.node.clone());
            }
        }
    }
    let (partition, chosen) = groups
        .into_iter()
        .filter(|(_, v)| v.len() == count)
        .min_by_key(|(p, v)| {
            let policy = data.policy.partitions.iter().find(|part| part.name == *p);
            (
                policy.is_some_and(|p| p.restricted),
                results.iter().position(|r| r.node == v[0]),
                !policy.is_some_and(|p| p.is_default),
            )
        })
        .unwrap_or_default();
    Plan {
        results,
        partition,
        chosen,
    }
}
