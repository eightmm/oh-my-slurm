# Commands and controls

[README](../README.md) · [한국어](USAGE.ko.md)

`sgpu COMMAND --help` lists every option with its unit.

## Commands

### Cluster now

| Command | Shows |
|---|---|
| `sgpu` | Interactive dashboard |
| `sgpu once` | One plain-text overview |
| `sgpu free --partition gpu` | Usable GPUs in total and the most on one node |
| `sgpu nodes` | Every node with spare GPUs, CPUs and RAM |
| `sgpu top` | GPUs by utilization |
| `sgpu health` | GPU temperature, power, ECC and warnings, worst first |
| `sgpu watch free` | Repeats `free`, `nodes`, `top` or `health` |
| `sgpu alloc` | User × node allocation (`--summary`, `--cpu`) |
| `sgpu users` | Jobs, GPUs, CPU, RAM and I/O per user |
| `sgpu host` | Controller CPU, memory, disks and network |
| `sgpu waste` | Allocated GPUs that stay idle |

### Before submitting

| Command | Does |
|---|---|
| `sgpu guide` | Partitions, limits, examples and site rules |
| `sgpu limits` | Partition, QOS and your account limits |
| `sgpu fit 2 --model h100 --cpus 16 --ram 128` | Finds nodes that fit now and prints an `sbatch` example. Add `--nodes 2` for multi-node or `--cpu-only` for CPU jobs |
| `sgpu check train.sh` | Checks `#SBATCH` lines without running or submitting |
| `sgpu wait-free 2 --same-node --notify bell` | Waits until enough GPUs are free |

### Waiting jobs

| Command | Shows |
|---|---|
| `sgpu queue --mine` | Pending jobs by priority, with wait time and reason |
| `sgpu priority` | Same view as `queue` |
| `sgpu explain 12345` | Why a job waits and what each node has spare |
| `sgpu deps 12345` | The chain of jobs it depends on |
| `sgpu array 12345` | Running and pending array members |

### My jobs

| Command | Shows |
|---|---|
| `sgpu me` | My jobs, idle GPUs and weekly usage |
| `sgpu logs 12345 -f` | Follows stdout; add `-e` for stderr |
| `sgpu failures --hours 24` | My failed and stopped jobs |
| `sgpu stats 12345` | Measured GPU, CPU, RAM and VRAM use |
| `sgpu diagnose 12345` | Failure signals and what to check next |
| `sgpu recommend 12345` | Suggested `--mem` and `--cpus-per-task` for the next run |
| `sgpu compare 12345 12346` | Two jobs side by side |

### History and reports

| Command | Shows |
|---|---|
| `sgpu usage 7 --daily` | GPU, CPU and RAM hours by user or day |
| `sgpu jobs 7 --user alice` | Jobs from accounting, with queue waits |
| `sgpu trends 30` | Load by hour, day, GPU model and partition |
| `sgpu energy 7` | Estimated GPU energy |
| `sgpu events 7` | Node, scheduler and GPU state changes |
| `sgpu report 2026-12` | Monthly report as Markdown |

`stats`, `diagnose`, `recommend`, `compare`, `trends`, `energy` and `events` need data
recorded by a 2.6 collector. See [job analysis and cluster history](ANALYSIS.md).

### Operation

| Command | Does |
|---|---|
| `sgpu doctor` | Checks collection, process attribution and shared directories |
| `sgpu welcome` | [Login screen](LOGIN.md) from published data only |
| `sgpu json` | Full published snapshot |
| `sgpu export > nodes.csv` | Node summary as CSV |
| `sgpu bench` | [Rendering benchmark](PERFORMANCE.md) |
| `sgpu version` | Installed version |

### Short names

| Short | Same as |
|---|---|
| `chkgpu` | `sgpu alloc` |
| `chkthread` | `sgpu alloc --cpu` |
| `chkqueue` | `sgpu queue` |
| `chkfail` | `sgpu failures` |

### Output and exit codes

- Most reporting commands accept `--json`. JSON never contains color codes.
- `alloc`, `queue`, `priority`, `failures` and the `chk*` commands accept `--color auto|always|never`, respect `NO_COLOR` and drop color in pipes.
- `fit` and `check` exit 1 when nothing fits or the script has errors.
- `me` and `waste` exit 1 when they find idle GPUs.
- `wait-free` exits 0 when ready, 124 on timeout and 130 on Ctrl+C.
- `failures` makes one accounting query for your own jobs, by UTC end time. Cancelled and preempted jobs are listed separately and job steps are excluded. It works with Slurm 19.05 and newer.

## Dashboard

![Personal dashboard opened with M](images/tui-dashboard.png)

### Views

| Key | View |
|---|---|
| `1` GPU | Every GPU with utilization, VRAM, user, time left and health |
| `2` CPU | CPU and RAM per node |
| `3` Usage | Hours by user or day over 7, 14 or 30 days |
| `4` Jobs | Running and pending jobs with priority and reason |
| `5` Attention | Idle, parked and unallocated GPU use |
| `6` Users | Resources per user |
| `7` Host | Controller resources with reading hints |
| `8` Partitions | Capacity and queue per partition |

### Keys

| Key | Action |
|---|---|
| `Tab` / `←` / `→` | Switch views |
| `s` / `S` · click `↕` | Change sort · reverse |
| `/` · `Ctrl+U` · `0` | Search (2-bulsik Korean input works) · clear text · reset filters |
| `u` / `p` / `m` | Filter by user / partition / highlighted account |
| `U` / `P` | Pick a user / partition from a list |
| `i` | Free GPUs only |
| `v` · `D` | Jobs: all, running, pending. Usage: user, daily · usage window |
| `Enter` / double-click | Open details; `1`–`9` or `Tab` switch Summary, Raw, Script, StdOut, StdErr |
| `a` / right-click | Actions menu |
| `J` · `Esc` | Related jobs · go back |
| `E` / `F` | Explain the selected pending job / my failures in 24 hours |
| `h` · `n` · `x` | My job history · watch a job · cancel my own job after confirmation |
| `f` / `w` | Free capacity / idle GPUs for the current filter |
| `M` | My jobs, usage and failures on one page |
| `t` | Five-minute trend |
| `Space` / `z` · `[` / `]` | Fold a node / all nodes · previous / next node |
| `C` | Columns: `↑↓` choose, `Space` show or hide, `←→` move, `0` automatic, `Enter` close |
| `d` / `H` / `L` | Detail columns / hide the top panel / dense rows |
| `B` / `r` | Pause updates / refresh now |
| `e` | Save the visible table as JSON under `exports/` |
| `?` / `q` | Help / quit |

In details and logs, `/` finds text, `n` / `N` move between matches, `f` follows a live
log, and `Space` / `b`, `PgUp` / `PgDn`, `g` / `G` or the wheel scroll.

Tabs, rows, headers marked `↕`, filter chips, the resource panel, the GPU map and footer
buttons all accept clicks. Hold Shift while dragging to copy text from the terminal.

`sgpu --highlight-user alice` highlights another account. Permissions still follow the
account that runs the command.

The last tab, sort, Jobs filter, columns and layout are saved in
`~/.sgpu/ui/preferences.json`. Searches, account filters and logs are not.

### Reading the values

| Mark | Meaning |
|---|---|
| `●` `○` | Busy · free |
| `!` `◇` | Allocated but idle · memory held without work |
| `×` | GPU process without an allocation |
| `?` | Not available; never counted as free |
| `~` | Only part of the nodes reported |
| `CAP` | Clock lowered by the power limit; not a fault on its own |

Network and load in Users are values for the whole node. Priority is a score, not a queue
position. Free capacity and start times are estimates; Slurm decides admission. See
[metric interpretation](PUSH.md#resource-views).
