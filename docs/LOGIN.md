# Login summaries

`sgpu welcome` shows a short overview using only the published snapshot. It never
queries Slurm, probes nodes or starts a collector. Missing, invalid or more than
30-second-old data produces an unavailable message and a successful exit so a
collector problem does not prevent login.

```bash
sgpu welcome                       # Cluster and my jobs
sgpu welcome --scope cluster       # Public overview, safe for shared MOTD
sgpu welcome --scope personal      # Actual executing account's jobs only
sgpu welcome --width 60 --color never
sgpu guide                         # Partitions, limits, examples, rules, contact
```

The personal part starts with problems that need action and stays silent otherwise:
failed jobs that ended in the last 24 hours, running jobs within one hour of their
time limit, and pending jobs that cannot start as submitted. Cancelled jobs are not
counted.

The cluster part lists GPUs that are free now, with a submit command. A GPU counts
as free only when its node also has the partition's default CPUs and RAM per GPU
(`DefCpuPerGPU`, `DefMemPerGPU`) left. Counts use Slurm allocations, so priority,
reservations and account limits can still delay a job.

The collector reads partition and QOS limits and 24-hour failure counts every five
minutes in the background. It publishes each account's failure count with the latest
job ID and outcome in the shared snapshot. `SLURM_GPU_TUI_SACCT_SEC=0` turns off these
QOS and failure queries. Without accounting, or when `PrivateData` hides jobs in Slurm or slurmdbd,
the failure lines are omitted.

Shared MOTD is cached across accounts. Use `--scope cluster` there; put personal
summaries in the user's interactive shell. The executing account comes from its
numeric identity, not `$USER`. Job details and logs are never printed.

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

The installer creates an empty `/etc/sgpu/welcome.json` when none exists and never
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

Optional `/etc/sgpu/welcome.json`:

```json
{
  "title": "Research cluster",
  "notice_file": "/etc/sgpu/notice",
  "guide": "/path/to/cluster-guide.md",
  "hints": ["Apps: module avail | module help NAME", "After a job: seff JOBID"],
  "rules": ["Do not compute on the login node"],
  "submit": ["GPU partitions set CPUs and RAM from the GPU count"],
  "contact": "Cluster administrators"
}
```

`rules`, `submit` and `contact` appear only in `sgpu guide`. Partition and QOS limits
come from Slurm, so do not repeat them here.

Display configuration and notice files must be root-owned, world-readable,
regular files, at most 8 KiB, and not writable by other accounts. Symlinks are
rejected. Invalid settings produce a warning and the default display.
Up to three nonempty hints can preserve useful site commands without listing all
installed software. Keep policy hints conditional where administrators or other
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
