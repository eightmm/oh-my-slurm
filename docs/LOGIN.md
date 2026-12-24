# Login summaries

`sgpu welcome` shows the full login screen using only the published snapshot. It never
queries Slurm, probes nodes or starts a collector. Missing, invalid or more than
30-second-old data produces an unavailable message and a successful exit so a
collector problem does not prevent login. Site rules and contact still appear.

```bash
sgpu welcome                       # Server, free GPUs, my jobs, limits, rules
sgpu welcome --scope cluster       # Public overview, safe for shared MOTD
sgpu welcome --scope personal      # Actual executing account's jobs only
sgpu welcome --width 60 --color never
sgpu guide                         # Partitions, limits, examples, rules, contact
```

Sections appear only when their data exists:

| Section | Content | Source |
|---|---|---|
| Server | Load, memory, disk activity and free space, with a status bar | Controller sample |
| Free now | CPU cores and GPUs per model that can start a job now | Slurm allocations |
| You | Jobs near their limit first, stuck jobs first, last 24 hours, account limits, own processes | Slurm, accounting |
| Usage | Own rank and top five accounts by size and files | Filesystem quota accounting |
| Quick reference | GPU and CPU flags, CPUs and RAM per GPU, time limits | Partitions, QOS |
| Rules, Notice, Contact | Site text | `/etc/sgpu/welcome.json` |

A GPU counts as free only when its node also has the partition's default CPUs and RAM
per GPU (`DefCpuPerGPU`, `DefMemPerGPU`) left. Priority, reservations and account
limits can still delay a job. Disk activity is an average over the collector's sample
interval; filesystems on RAID or network storage show space only. The usage box needs
user quota accounting on the filesystem; no limit has to be set.

The collector reads partition and QOS limits, account limits and 24-hour job outcomes
every five minutes in the background. The shared snapshot then holds each account's
outcome counts, its latest failed job (ID, name, outcome) and its limits.
`SLURM_GPU_TUI_SACCT_SEC=0` turns off these accounting queries. Without accounting, or
when `PrivateData` hides jobs or accounts in Slurm or slurmdbd, those lines are omitted.

Shared MOTD is cached across accounts. Use `--scope cluster` there; put personal
summaries in the user's interactive shell. The executing account comes from its
numeric identity, not `$USER`. Job details and logs are never printed.

Any filesystem except `/boot` that has used 85 % of its space or file slots adds a
warning line, even when `storage` does not list it.

## Installed login screen

A first master installation adds `/etc/profile.d/sgpu-login.sh`. It runs
`sgpu welcome` once per interactive SSH login of a normal account. It prints nothing
for root, remote commands, file transfers, nested shells, tmux or screen, and it stops
after two seconds (plus one second to kill) if storage is slow.

Upgrades never add a login screen by themselves:

```bash
sudo bash scripts/install.sh --login       # Add it to an existing installation
sudo bash scripts/install.sh --no-login    # Install without it, or remove it
sudo touch /etc/sgpu/login.off             # Turn it off without reinstalling
```

The hook stays silent while another login screen is active, so two never appear. It
looks for `/etc/profile.d/*.sh` names containing `login`, `motd`, `banner` or
`welcome`, and for an executable `*sgpu*` script in `/etc/update-motd.d`. The installer
and `sgpu doctor` name the script it found. A screen with another name is not detected;
use `--no-login` there. To switch, rename the old script so that it no longer ends in
`.sh`, and open a new session before closing the current one:

```bash
sudo mv /etc/profile.d/login-info.sh /etc/profile.d/login-info.sh.disabled
```

The installer creates a starter `/etc/sgpu/welcome.json` when none exists and never
changes an existing one. A hook edited by hand is kept and reported, not updated.
A hook problem is a warning and does not fail the installation. Uninstalling the master
role removes an unedited hook and keeps `/etc/sgpu`. The hook is also silent when
users cannot open `/etc/sgpu`. It shows a snapshot only when root or the user's own account wrote it. Compute nodes get no hook because they have no
local snapshot.

## Optional shared MOTD

On a Debian/Ubuntu controller configured to run `/etc/update-motd.d`, with
`/usr/local/bin/sgpu` installed:

```bash
sudo install -m 0755 scripts/login-motd.sh /etc/update-motd.d/80-sgpu
```

Enable one cluster overview hook at a time to avoid duplicate screens. Preserve
existing site notices, quota warnings and SSH/job-adoption rules when replacing a
site hook. The example probes `welcome` and `timeout` capabilities: it uses a two-second limit
with a one-second kill grace when `-k` works, or a two-second `KILL` limit when
only `-s` works. It quietly skips the overview without a supported timer. It
does not change SSH, PAM or scheduler policy. While it is executable, the installed
login screen above stays silent.
Other distributions can use an interactive-shell hook below; creating this
directory alone does not configure PAM to use it.

## Site settings

Everything a site writes by hand is in `/etc/sgpu/welcome.json`; the rest is detected.
Changes apply to the next login without a restart.

```json
{
  "title": "",
  "storage": ["/home", "/data"],
  "usage_ranking": true,
  "submit": ["CPUs and RAM follow the GPU count"],
  "hints": ["Apps: module avail"],
  "rules": ["Do not compute on the login node"],
  "notice_file": "/etc/sgpu/notice",
  "contact": "Cluster administrators (questions, more resources)"
}
```

| Key | Meaning | When empty or missing |
|---|---|---|
| `title` | Name in the first line | Controller hostname |
| `storage` | Filesystems to show, in this order | Up to four, `/home` first, without `/boot` |
| `usage_ranking` | Top accounts by size and files | `true`; `false` hides the box |
| `submit` | Up to four notes under the GPU example | None |
| `hints` | Up to three extra lines in the quick reference | None |
| `rules` | Up to eight site rules | A login-node rule when the controller runs no jobs |
| `notice_file` | Temporary announcements | None |
| `guide` | Path or link to a longer guide | None |
| `contact` | Administrator contact | Section omitted |

Partition, QOS and account limits come from Slurm, so do not repeat them here.
`sgpu guide` uses the same file.

Display configuration and notice files must be root-owned, world-readable,
regular files, at most 8 KiB, and not writable by other accounts. Symlinks are
rejected. Invalid settings produce a warning and the default display.
Keep policy hints conditional where administrators or other
accounts have exceptions; an SSH connection alone does not prove job adoption.

Notices show at most three active lines. Blank lines and `#` comments are skipped;
`[until 2027-01-31] Maintenance at 18:00` expires after the stated local date.
Colors follow the common `--color auto|always|never` policy. The MOTD example uses
colors unless `NO_COLOR` or `TERM=dumb` disables them. Rows are clipped to terminal
cell width, including Korean text; `--width` accepts 16–240 columns.

For an optional personal shell summary, guard it so commands, file transfers and
noninteractive shells remain quiet:

```sh
case $- in
  *i*) if [ -n "${SSH_CONNECTION:-}" ] && [ -t 1 ]; then
    if command -v timeout >/dev/null 2>&1 && timeout -k 1 1 sgpu welcome --help >/dev/null 2>&1; then
      timeout -k 1 2 sgpu welcome --scope personal || :
    fi
  fi ;;
esac
```

The snapshot must exist locally at `SLURM_GPU_TUI_DATA_DIR/data.json`; matching
directory names on different hosts do not share data. Keep compute-node session
and job-limit notices in their existing site hooks until that host has a suitable
published snapshot. `sgpu`, `chkgpu --summary`, `chkqueue --mine` and `chkfail`
provide more detail on demand. Reported allocation never guarantees admission.
