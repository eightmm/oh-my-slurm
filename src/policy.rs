//! Slow-changing scheduler policy and per-account failure counts for login views.
use crate::{
    Result, failures,
    model::{AccountLimits, Failures, Partition, Policy, Qos},
    process::{self, Program},
    runtime, scheduler,
};
use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

const REFRESH_SEC: f64 = 300.0;
const POLICY_MAX_AGE_SEC: f64 = 3600.0;
const FAILURES_MAX_AGE_SEC: f64 = 3.0 * REFRESH_SEC;

impl Policy {
    pub fn fresh(&self, now: f64) -> bool {
        self.observed_at > 0.0 && now - self.observed_at <= POLICY_MAX_AGE_SEC
    }
    pub fn failures_fresh(&self, now: f64) -> bool {
        self.failures_observed_at > 0.0 && now - self.failures_observed_at <= FAILURES_MAX_AGE_SEC
    }
}

fn limit<T: std::str::FromStr + Default>(raw: Option<&String>) -> T {
    raw.and_then(|v| v.parse().ok()).unwrap_or_default()
}

/// Cluster-wide JobDefaults, which partitions inherit but do not display.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct GpuDefaults {
    cpus: u32,
    mem: u64,
}

fn gpu_defaults(raw: Option<&String>) -> GpuDefaults {
    let values: BTreeMap<_, _> = raw
        .into_iter()
        .flat_map(|v| v.split(','))
        .filter_map(|v| v.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    GpuDefaults {
        cpus: limit(values.get("DefCpuPerGPU")),
        mem: limit(values.get("DefMemPerGPU")),
    }
}

/// Reads the text form: some Slurm releases omit JobDefaults from partition JSON.
fn parse_partitions(raw: &str, global: GpuDefaults) -> Vec<Partition> {
    raw.lines()
        .filter_map(|line| {
            let fields: BTreeMap<_, _> = scheduler::field_items(line).into_iter().collect();
            let get = |key: &str| fields.get(key);
            let is = |key: &str, value: &str| get(key).is_some_and(|v| v == value);
            let name = get("PartitionName").filter(|v| !v.is_empty())?;
            // A root collector sees hidden partitions; users are not meant to.
            if is("Hidden", "YES") || is("RootOnly", "YES") {
                return None;
            }
            let own = gpu_defaults(get("JobDefaults"));
            let open = |allow: &str, deny: &str| {
                get(allow).is_none_or(|v| v == "ALL") && get(deny).is_none_or(|v| v.is_empty())
            };
            Some(Partition {
                name: name.clone(),
                state: get("State").cloned().unwrap_or_default(),
                is_default: is("Default", "YES"),
                restricted: !open("AllowGroups", "DenyGroups")
                    || !open("AllowAccounts", "DenyAccounts"),
                cpus_per_gpu: if own.cpus > 0 { own.cpus } else { global.cpus },
                mem_per_gpu: if own.mem > 0 { own.mem } else { global.mem },
                max_cpus_per_node: limit(get("MaxCPUsPerNode")),
                max_mem_per_cpu: limit(get("MaxMemPerCPU")),
                max_time: get("MaxTime").cloned().unwrap_or_default(),
                allow_qos: match (get("AllowQos"), get("DenyQos")) {
                    (_, Some(denied)) if !denied.is_empty() => format!("all except {denied}"),
                    (Some(allowed), _) => allowed.clone(),
                    _ => String::new(),
                },
            })
        })
        .collect()
}

fn parse_qos(raw: &str) -> Vec<Qos> {
    let gpus = |tres: &str| {
        tres.split(',')
            .find_map(|v| v.strip_prefix("gres/gpu=")?.parse().ok())
            .unwrap_or(0)
    };
    raw.lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split('|').map(str::trim).collect();
            let [name, wall, per_job, per_user, jobs, ..] = fields.as_slice() else {
                return None;
            };
            (!name.is_empty()).then(|| Qos {
                name: (*name).into(),
                max_wall: (*wall).into(),
                gpus_per_job: gpus(per_job),
                gpus_per_user: gpus(per_user),
                jobs_per_user: jobs.parse().unwrap_or(0),
            })
        })
        .collect()
}

fn parse_failures(raw: &str) -> Vec<Failures> {
    let mut users = BTreeMap::<i64, Failures>::new();
    for line in raw.lines() {
        // The name comes last because it may itself contain a separator.
        let fields: Vec<_> = line.splitn(6, '|').map(str::trim).collect();
        let [jobid, uid, state, exit, end, name] = fields.as_slice() else {
            continue;
        };
        let (Ok(uid), Some(outcome), Some(ended)) = (
            uid.parse::<u32>(),
            failures::outcome(state, exit)
                .or_else(|| (*state == "COMPLETED").then(|| "COMPLETED".into())),
            failures::utc_timestamp(end),
        ) else {
            continue;
        };
        if !scheduler::valid_job_id(jobid) {
            continue;
        }
        let ended = ended as f64;
        let entry = users.entry(i64::from(uid)).or_default();
        entry.uid = i64::from(uid);
        *entry.outcomes.entry(outcome.clone()).or_default() += 1;
        if matches!(outcome.as_str(), "COMPLETED" | "CANCELLED" | "PREEMPTED") {
            continue;
        }
        entry.count += 1;
        if ended >= entry.ended {
            entry.ended = ended;
            entry.jobid = (*jobid).into();
            entry.name = name.chars().take(64).collect();
            entry.outcome = outcome;
        }
    }
    users.into_values().collect()
}

/// An account whose associations disagree is left out: its limit depends on the job.
fn parse_limits(raw: &str) -> Vec<AccountLimits> {
    let mut users = BTreeMap::<String, Option<AccountLimits>>::new();
    for line in raw.lines() {
        let fields: Vec<_> = line.split('|').map(str::trim).collect();
        let [user, per_job, total, jobs, submit, ..] = fields.as_slice() else {
            continue;
        };
        if user.is_empty() {
            continue;
        }
        let row = AccountLimits {
            user: (*user).into(),
            per_job: (*per_job).into(),
            total: (*total).into(),
            max_jobs: jobs.parse().unwrap_or(0),
            max_submit: submit.parse().unwrap_or(0),
        };
        users
            .entry(row.user.clone())
            .and_modify(|old| {
                if old.as_ref() != Some(&row) {
                    *old = None;
                }
            })
            .or_insert(Some(row));
    }
    users
        .into_values()
        .flatten()
        .filter(|row| {
            !row.per_job.is_empty()
                || !row.total.is_empty()
                || row.max_jobs > 0
                || row.max_submit > 0
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Settings {
    memory_scheduled: bool,
    private_jobs: bool,
    defaults: GpuDefaults,
}

fn setting(raw: &str, name: &str) -> Option<String> {
    raw.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim().to_string())
}

fn hides(private: &str, kinds: &[&str]) -> bool {
    private
        .to_ascii_lowercase()
        .split(',')
        .any(|v| v.trim() == "all" || kinds.contains(&v.trim()))
}

fn parse_settings(raw: &str) -> Option<Settings> {
    Some(Settings {
        memory_scheduled: setting(raw, "SelectTypeParameters")?
            .to_ascii_lowercase()
            .contains("memory"),
        private_jobs: hides(&setting(raw, "PrivateData")?, &["jobs"]),
        defaults: gpu_defaults(setting(raw, "JobDefaults").as_ref()),
    })
}

/// slurmdbd has its own PrivateData, which `sacct` and `sacctmgr` obey.
fn accounting_private(raw: &str) -> Option<String> {
    let (_, daemon) = raw.split_once("SlurmDBD configuration")?;
    setting(daemon, "PrivateData")
}

struct Update {
    settings: Option<Settings>,
    hidden: Option<bool>,
    partitions: Result<Vec<Partition>>,
    qos: Result<Vec<Qos>>,
    failures: Result<Vec<Failures>>,
    limits_hidden: Option<bool>,
    limits: Result<Vec<AccountLimits>>,
}

fn collect() -> Update {
    let timeout = Duration::from_secs(30);
    // The existing accounting switch also governs these slurmdbd queries.
    let accounting = runtime::env_seconds("SLURM_GPU_TUI_SACCT_SEC", 3600.0, 0.0) > 0.0;
    let query = |program, args: &[&str]| -> Result<String> {
        if !accounting {
            return Err("accounting queries are disabled".into());
        }
        process::run_with_env(
            program,
            args,
            timeout,
            &[("TZ", "UTC"), ("SLURM_BITSTR_LEN", "0")],
        )
    };
    let since = (chrono::Utc::now() - chrono::TimeDelta::hours(24))
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string();
    let settings = process::run(Program::Scontrol, &["show", "config"], timeout)
        .ok()
        .and_then(|raw| parse_settings(&raw));
    // The snapshot is world-readable; do not reveal what Slurm keeps private.
    // Both daemons must be known to show jobs to everyone.
    let private = query(Program::Sacctmgr, &["-n", "show", "configuration"])
        .ok()
        .and_then(|raw| accounting_private(&raw));
    let hidden = if settings.is_some_and(|s| s.private_jobs) {
        Some(true)
    } else {
        private
            .as_ref()
            .map(|v| hides(v, &["jobs"]))
            .filter(|_| settings.is_some())
    };
    let limits_hidden = private.as_ref().map(|v| hides(v, &["users", "accounts"]));
    Update {
        settings,
        hidden,
        partitions: process::run(Program::Scontrol, &["-o", "show", "partition"], timeout)
            .map(|raw| parse_partitions(&raw, settings.map(|s| s.defaults).unwrap_or_default())),
        qos: query(
            Program::Sacctmgr,
            &[
                "-nP",
                "show",
                "qos",
                "format=Name,MaxWall,MaxTRESPerJob,MaxTRESPerUser,MaxJobsPerUser",
            ],
        )
        .map(|raw| parse_qos(&raw)),
        failures: if hidden == Some(false) {
            query(
                Program::Sacct,
                &[
                    "-a",
                    "-X",
                    "--noheader",
                    "--parsable2",
                    "--format=JobID%256,UID,State%64,ExitCode,End,JobName",
                    "-S",
                    &since,
                ],
            )
            .map(|raw| parse_failures(&raw))
        } else {
            Err("job data is private or its visibility is unknown".into())
        },
        limits_hidden,
        limits: if limits_hidden == Some(false) {
            query(
                Program::Sacctmgr,
                &[
                    "-nP",
                    "show",
                    "assoc",
                    "format=User,MaxTRES,GrpTRES,MaxJobs,MaxSubmit",
                ],
            )
            .map(|raw| parse_limits(&raw))
        } else {
            Err("account data is private or its visibility is unknown".into())
        },
    }
}

/// Each source keeps its last good value; readers judge age from the timestamps.
fn merge(policy: &mut Policy, update: Update, now: f64) {
    if let Some(settings) = update.settings {
        policy.memory_scheduled = settings.memory_scheduled;
    }
    if update.hidden == Some(true) {
        policy.failures.clear();
        policy.failures_observed_at = 0.0;
    }
    match update.partitions {
        Ok(partitions) => {
            policy.partitions = partitions;
            policy.observed_at = now;
        }
        Err(error) => eprintln!("[collector] partition policy unavailable: {error}"),
    }
    if let Ok(qos) = update.qos {
        policy.qos = qos;
    }
    if update.limits_hidden == Some(true) {
        policy.limits.clear();
    } else if let Ok(limits) = update.limits {
        policy.limits = limits;
    }
    if let Ok(failures) = update.failures {
        policy.failures = failures;
        policy.failures_observed_at = now;
    }
}

pub fn sample() -> Policy {
    let mut policy = Policy::default();
    merge(&mut policy, collect(), runtime::now());
    policy
}

#[derive(Default)]
pub struct Pump {
    receiver: Option<Receiver<Update>>,
    next: f64,
    pub value: Policy,
}
impl Pump {
    pub fn poll(&mut self, monotonic: f64) {
        if let Some(receiver) = &self.receiver {
            match receiver.try_recv() {
                Ok(update) => merge(&mut self.value, update, runtime::now()),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => (),
            }
            self.receiver = None;
            self.next = monotonic + REFRESH_SEC;
        }
        if monotonic >= self.next {
            let (sender, receiver) = mpsc::sync_channel(1);
            self.receiver = Some(receiver);
            std::thread::spawn(move || {
                let _ = sender.send(collect());
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_text_keeps_gpu_defaults_and_hides_admin_partitions() {
        let raw = "PartitionName=ada AllowGroups=ALL AllowAccounts=ALL AllowQos=short,long Default=NO Hidden=NO MaxTime=30-00:00:00 MaxCPUsPerNode=UNLIMITED RootOnly=NO State=UP JobDefaults=DefCpuPerGPU=6,DefMemPerGPU=25000 MaxMemPerNode=UNLIMITED\nPartitionName=cpu AllowGroups=lab AllowAccounts=ALL AllowQos=ALL Default=YES Hidden=NO MaxTime=UNLIMITED MaxCPUsPerNode=16 RootOnly=NO State=UP JobDefaults=(null) MaxMemPerCPU=3000\nPartitionName=secret Hidden=YES State=UP\nPartitionName=admin RootOnly=YES State=UP";
        let parts = parse_partitions(raw, GpuDefaults::default());
        assert_eq!(parts.len(), 2);
        assert_eq!((parts[0].cpus_per_gpu, parts[0].mem_per_gpu), (6, 25000));
        assert_eq!(parts[0].max_cpus_per_node, 0);
        assert!(!parts[0].restricted && !parts[0].is_default);
        assert_eq!((parts[1].cpus_per_gpu, parts[1].max_cpus_per_node), (0, 16));
        assert_eq!(parts[1].max_mem_per_cpu, 3000);
        assert!(parts[1].restricted && parts[1].is_default);
        let inherited = parse_partitions(
            raw,
            GpuDefaults {
                cpus: 8,
                mem: 60000,
            },
        );
        assert_eq!(inherited[0].cpus_per_gpu, 6);
        assert_eq!(
            (inherited[1].cpus_per_gpu, inherited[1].mem_per_gpu),
            (8, 60000)
        );
    }

    #[test]
    fn qos_limits_and_missing_values_stay_distinct() {
        let qos = parse_qos(
            "short|12:00:00|cpu=8,gres/gpu=4|gres/gpu=8|8\nnormal|1-00:00:00|||\nbroken|x",
        );
        assert_eq!(qos.len(), 2);
        assert_eq!(
            (
                qos[0].gpus_per_job,
                qos[0].gpus_per_user,
                qos[0].jobs_per_user
            ),
            (4, 8, 8)
        );
        assert_eq!((qos[1].gpus_per_job, qos[1].jobs_per_user), (0, 0));
    }

    #[test]
    fn failures_count_per_account_without_cancellations_and_keep_the_latest() {
        let rows = parse_failures(
            "1|7|FAILED|1:0|2026-11-16T01:00:00|a\n2_1|7|OUT_OF_MEMORY|0:125|2026-11-16T03:00:00|fold|x\n3|7|CANCELLED by 7|0:0|2026-11-16T04:00:00|a\n4|7|COMPLETED|0:0|2026-11-16T05:00:00|a\n5|8|TIMEOUT|0:0|2026-11-16T01:00:00|b\n6|7|FAILED|1:0|Unknown|a\n7|7|RUNNING|0:0|Unknown|a\nbad|line",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].uid, rows[0].count), (7, 2));
        assert_eq!(
            (rows[0].jobid.as_str(), rows[0].outcome.as_str()),
            ("2_1", "OUT_OF_MEMORY")
        );
        assert_eq!((rows[1].uid, rows[1].count), (8, 1));
        assert_eq!(rows[0].name, "fold|x");
        assert_eq!(rows[0].outcomes["COMPLETED"], 1);
        assert_eq!(rows[0].outcomes["CANCELLED"], 1);
        assert_eq!(rows[0].outcomes.values().sum::<u32>(), 4);
    }

    #[test]
    fn account_limits_skip_unlimited_and_ambiguous_accounts() {
        let rows = parse_limits(
            "|cpu=1||1|1\na|cpu=48,gres/gpu=8|cpu=100|30|100\na|cpu=48,gres/gpu=8|cpu=100|30|100\nb||||\nc|cpu=1|||\nc|cpu=2|||",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].user.as_str(), rows[0].max_submit), ("a", 100));
        assert!(hides("accounts", &["users", "accounts"]) && hides("ALL", &["users"]));
    }

    #[test]
    fn failed_refresh_keeps_old_values_and_their_age() {
        let mut policy = Policy::default();
        let update = |ok: bool| Update {
            settings: None,
            hidden: None,
            limits_hidden: None,
            limits: Err("down".into()),
            partitions: if ok {
                Ok(vec![Partition::default()])
            } else {
                Err("down".into())
            },
            qos: Err("no slurmdbd".into()),
            failures: if ok {
                Ok(Vec::new())
            } else {
                Err("down".into())
            },
        };
        merge(&mut policy, update(true), 1000.0);
        merge(&mut policy, update(false), 2000.0);
        assert_eq!(policy.partitions.len(), 1);
        assert_eq!(
            (policy.observed_at, policy.failures_observed_at),
            (1000.0, 1000.0)
        );
        assert!(policy.fresh(2000.0) && !policy.failures_fresh(2000.0));
        assert!(policy.memory_scheduled);
        let mut private = update(false);
        private.settings = parse_settings(
            "Configuration data\nPrivateData             = none\nSelectTypeParameters    = CR_CORE\n",
        );
        policy.limits.push(AccountLimits::default());
        let hidden = accounting_private(
            "PrivateData = none\nSlurmDBD configuration:\nPrivateData            = jobs,users\n",
        )
        .unwrap();
        private.hidden = Some(hides(&hidden, &["jobs"]));
        private.limits_hidden = Some(hides(&hidden, &["users", "accounts"]));
        merge(&mut policy, private, 2100.0);
        assert!(!policy.memory_scheduled && policy.failures_observed_at == 0.0);
        assert!(policy.limits.is_empty());
        assert_eq!(
            parse_settings(
                "PrivateData = none\nSelectTypeParameters = CR_CORE_MEMORY\nJobDefaults = DefCpuPerGPU=8,DefMemPerGPU=60000"
            ),
            Some(Settings {
                memory_scheduled: true,
                private_jobs: false,
                defaults: GpuDefaults {
                    cpus: 8,
                    mem: 60000
                },
            })
        );
        assert_eq!(accounting_private("PrivateData = none"), None);
        assert!(hides("accounts,jobs", &["jobs"]) && !hides("none", &["jobs"]));
        assert_eq!(parse_settings("PrivateData = none"), None);
        assert!(!Policy::default().fresh(0.0) && !Policy::default().failures_fresh(0.0));
    }
}
