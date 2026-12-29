# Job analysis and cluster history

[한국어](ANALYSIS.ko.md) · [All commands](USAGE.md)

## Before submitting

```bash
sgpu limits --json
sgpu free --partition gpu
sgpu fit 2 --nodes 2 --model h100 --vram 70 --cpus 8 --ram 64 --qos short --exclude gpu3,gpu4 --no-pin --explain
sgpu check train.sh --json
sgpu wait-free 2 --same-node --stable 3 --interval 10 --timeout 600 --notify bell
```

- **`fit`**: GPU count, CPUs and RAM are per node. VRAM is the total capacity per GPU. RAM and VRAM are in GiB. Multi-node requests pick candidates within one partition. `--exclude` takes real node names separated by commas. `--no-pin` leaves `-w` out of the example. The example names a GPU model only when a matching Slurm GRES type exists.
- **`free` and `fit`** use observed GPU state, Slurm allocations and the published CPU/RAM defaults. Without a published policy they compare only the resources they can see. Reservations, constraints, queue priority, your current use of personal limits and site policy are not evaluated, so a match does not guarantee a start. Alternatives that relax the model or partition are listed separately.
- **`check`** reads `#SBATCH` lines before the first command in a regular file of up to 1 MiB. It never runs or submits the job. It covers nodes, tasks, CPUs, GPUs, memory, time, partition, QOS and array log paths, and warns about variables, complex quoting and unsupported options. Partition policy and live candidates need a fresh snapshot. Errors exit 1; warnings alone exit 0.
- **`wait-free N`** adds up free GPUs across nodes by default. With `--same-node` or `--qos`, one node must have all N. `--nodes K` needs K nodes with N GPUs each in one partition. `--stable` counts distinct publications. `--interval` and `--timeout` are in seconds. Exit codes: 0 ready, 124 timed out, 130 Ctrl+C.

## While waiting or running

```bash
sgpu priority --mine
sgpu deps 12345
sgpu array 12345
sgpu explain 12345_7
sgpu nodes --partition gpu
sgpu top
sgpu health
sgpu watch free --interval 5 --count 12 --json
sgpu export --partition gpu > nodes.csv
```

- **`priority`** uses the same order as `queue`.
- **`deps`** follows up to 256 dependent jobs in the current queue.
- **`array`** lists running and pending array members. Compressed ranges can stay compressed.
- **`explain`** separates the reason Slurm reported from the placement estimate. When job details are private it assumes one node and divides CPUs evenly.
- **`watch`** reads published data only and accepts `free`, `top`, `health` or `nodes`. With `--json` each line is one observation.
- **`export`** writes a node summary as CSV. In the TUI, `e` saves the whole filtered table with the chosen columns under `exports/` in the current directory, mode 0600. It refuses an export directory that others can write to.

## After a job

```bash
sgpu stats 12345_7 --json
sgpu diagnose 12345_7
sgpu compare 12345_7 12345_8
sgpu recommend 12345_7
```

Statistics start with jobs the 2.6 collector has seen running. Older logs are not used to rebuild measurements. The collector keeps per-job totals in `job-history.json` (mode 0600) in its state directory and publishes one `stats-UID.json` per user, mode 0600 and owned by that UID. A collector run by an ordinary account records only its own UID. Per-user files are never read back. History covers up to 30 days and the latest 10,000 jobs, and is normally saved every 30 seconds. Job names, raw logs, scripts and working directories are not stored.

- GPU utilization is the mean, maximum and p95 (whole percent) over samples from exclusively allocated GPUs. The spread is the gap between the busiest and least busy GPU. Idle time adds up GPU-seconds at 5% utilization or less.
- CPU cores and RAM are added up only when every expected node reported. The sum of per-node cgroup peaks can exceed the real simultaneous peak. Missing values are `null` in JSON. Collector polls are not always independent sensor readings.
- **`diagnose`** compares your failures from the last 31 days, the job's samples and the last 64 KiB of a stderr or combined log whose ownership was verified. The log text is neither printed nor stored. Out-of-memory, CUDA, timeout, storage, Xid, NCCL and Python exception signals are hints, not proof.
- **`recommend`** assumes one task on one node. It needs at least five observations with 80% coverage of the metric, then adds 25% headroom to the peak. No memory suggestion is made if an OOM was observed. Nothing is applied automatically.

## Cluster history

```bash
sgpu trends 30 --json
sgpu energy 7
sgpu events 7
sgpu report 2026-12 --json
```

`cluster-history.json` is a public summary without job or user identifiers, saved about every 60 seconds. It is limited to 90 local days, 32 MiB and 2,048 state changes. `hour_of_day` groups samples by clock hour regardless of weekday. When partitions share nodes, a device counts in each partition but only once in the cluster total.

Energy is an estimate in kWh from GPU power samples. Restarts, missing data and gaps over 60 seconds are skipped, so read it together with observed GPU-hours and GPU-hours with power data. The history also has time at 85°C or above, the highest ECC counter and warning time per device. `events` lists scheduler, node and device state changes. Monthly reports add the retained measurements and the median, p95 and maximum queue wait per partition. [Prometheus metrics](METRICS.md) are also available.

## Slack

Merge this into the existing [Slack configuration](ALERTS.md):

```json
{
  "free_alerts": [
    {
      "gpus": 2,
      "nodes": 1,
      "partition": "gpu",
      "model": "h100",
      "cpus": 8,
      "ram": 64,
      "vram": 70,
      "stable_sec": 60
    }
  ]
}
```

The first 64 rules are evaluated. A rule posts to the channel once after its condition has held for `stable_sec`. It can fire again only after the condition clears and is met again, subject to the usual cooldown. Optional `qos` filters by policy, and `user` also sends a DM to that person if they are in `dm_users`. `wait-free --notify slack` posts one channel message using only a configuration the current account can read.
