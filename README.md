<div align="center">

# Oh My Slurm

**Monitoring, diagnostics, and everyday tools for Slurm clusters.**

GPU · CPU · RAM · Jobs · People · Alerts

[![CI](https://github.com/eightmm/oh-my-slurm/actions/workflows/test.yml/badge.svg?branch=main)](https://github.com/eightmm/oh-my-slurm/actions/workflows/test.yml)
[![Rust](https://img.shields.io/badge/Rust-1.93%2B-CE422B?logo=rust)](https://github.com/eightmm/oh-my-slurm/blob/main/Cargo.toml)
[![Linux](https://img.shields.io/badge/Linux-2D6A4F?logo=linux&logoColor=white)](#build-and-install)

[Features](#what-you-can-do) · [Install](#build-and-install) · [Commands](docs/USAGE.md) · [Guides](#guides) · [한국어](docs/README.ko.md)

</div>

One command, `sgpu`, shows who is using which GPU, what is free, why a job is waiting and
how past jobs used their resources. It reads data the nodes publish to a shared directory,
so opening the dashboard does not contact them.

## What you can do

| I want to | Use |
|---|---|
| See the whole cluster live | `sgpu` |
| See who is using what | `sgpu alloc` · `sgpu users` |
| Find a free GPU | `sgpu free` · `sgpu fit 2 --model h100` |
| Wait until GPUs are free | `sgpu wait-free 2 --same-node --notify bell` |
| Check a script before submitting | `sgpu check train.sh` |
| Know why my job is waiting | `sgpu explain 12345` · `sgpu queue --mine` |
| Read my job's output | `sgpu logs 12345 -f` |
| Know why my job failed | `sgpu failures` · `sgpu diagnose 12345` |
| Size the next run | `sgpu stats 12345` · `sgpu recommend 12345` |
| Review usage and energy | `sgpu usage 7` · `sgpu trends 30` · `sgpu energy 7` |
| Learn this cluster's limits | `sgpu guide` · `sgpu limits` |
| Get alerts and metrics | [Slack](docs/ALERTS.md) · [Prometheus](docs/METRICS.md) |

`fit` prints a command you can adapt:

```console
$ sgpu fit 4 --model h100 --cpus 32 --ram 200
...
sbatch -p gpu --gres=gpu:h100:4 -w gpu03 --cpus-per-task=32 --mem=204800M your_job.sh
```

The short names `chkgpu`, `chkthread`, `chkqueue` and `chkfail` still work.
See [all commands](docs/USAGE.md#commands).

## Screenshots

![GPU view with resource meters, a node map and per-GPU users](docs/images/tui-gpu.png)

*Synthetic demo data. All names, hosts and jobs are made up.*

![Jobs view with priority, wait time and pending reasons](docs/images/tui-jobs.png)

<details>
<summary>More views: partitions, users, usage, host, login screen, 80 columns</summary>

**Partitions**

![Partitions](docs/images/tui-partitions.png)

**Users**

![Users](docs/images/tui-users.png)

**Usage over 7 days**

![Usage over 7 days](docs/images/tui-usage.png)

**Controller host**

![Controller host](docs/images/tui-host.png)

**Login screen (`sgpu welcome`)**

![Login screen (`sgpu welcome`)](docs/images/cli-welcome.png)

**Jobs in an 80-column terminal**

![Jobs in an 80-column terminal](docs/images/tui-jobs-narrow.png)

</details>

## Build and install

```bash
curl -fsSL https://raw.githubusercontent.com/eightmm/oh-my-slurm/refs/heads/main/bootstrap.sh | sudo bash
```

Run on the master as root. Requires Linux, git and a C compiler; Rust is prepared
when needed. Run again to upgrade while keeping existing paths, state and Slack
settings. The same command publishes and verifies node-agent updates, including
legacy-agent migration using existing administrative SSH access. Failed nodes
are listed and make the command exit unsuccessfully. Users run `sgpu`.

Nodes publish to a shared filesystem. See [node setup and upgrade requirements](docs/PUSH.md)
for shared paths, root SSH or remote sudo, and architecture compatibility.
Use `--local-only` to update only the controller without publishing node updates.
A first install also adds the [login screen](docs/LOGIN.md#installed-login-screen);
upgrades add it only with `--login`, and `--no-login` leaves it out.

## Dashboard keys

| Key | Action |
|---|---|
| `1`–`8` | GPU · CPU · Usage · Jobs · Attention · Users · Host · Partitions |
| `Enter` / `a` | Details / actions for the selected row |
| `s` · `/` · `0` | Sort · search · reset filters |
| `m` / `M` | Only my jobs / my dashboard |
| `E` / `F` | Why a job waits / my recent failures |
| `f` / `w` | Free capacity / idle GPUs |
| `?` / `q` | Help / quit |

Everything also works with the mouse. See [all keys and symbols](docs/USAGE.md#dashboard).

## Guides

| Guide | Covers |
|---|---|
| [Commands and controls](docs/USAGE.md) | Every command, key, symbol and exit code |
| [Job analysis and cluster history](docs/ANALYSIS.md) | How statistics are collected, kept and read |
| [Node setup and upgrades](docs/PUSH.md) | Shared directories, services, configuration and troubleshooting |
| [Login screen](docs/LOGIN.md) | Full screen, short summaries and MOTD |
| [Slack alerts](docs/ALERTS.md) | Bot setup, daily threads, owner DMs and free-GPU rules |
| [Prometheus metrics](docs/METRICS.md) | Textfile output and alert rules |
| [Mixed-cluster compatibility](docs/COMPATIBILITY.md) | Slurm versions, GPU/driver fallbacks and native binaries |
| [Performance checks](docs/PERFORMANCE.md) | Replay and large-queue benchmarks |

## Good to know

- Free capacity and start times are estimates. Slurm decides when a job starts.
- `?` means unavailable and `~` partial. Stale data never counts as free.
- The installer shares job-log tails and sanitized job details with snapshot readers by
  default. Set `SGPU_SHARE_LOGS=0` / `SGPU_SHARE_JOB_DETAILS=0` to disable; scripts are opt-in.
- Formerly `slurm-gpu-tui`. Existing commands, settings and installation paths still work.

Checks: `bash scripts/check.sh` · [Issues](https://github.com/eightmm/oh-my-slurm/issues) · [Contribute](https://github.com/eightmm/oh-my-slurm/pulls) · [Star](https://github.com/eightmm/oh-my-slurm/stargazers)
