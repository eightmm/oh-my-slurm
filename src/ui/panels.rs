use super::*;
use std::os::unix::fs::DirBuilderExt;

impl App {
    pub(super) fn personal_summary(&self) -> String {
        let data = &self.data;
        if !data.errors.is_empty() {
            return format!(
                "Scheduler unavailable · {}",
                cli::terminal_safe(&data.errors)
            );
        }
        let me = &self.current_user;
        let mut jobs: Vec<_> = data.jobs.iter().filter(|j| j.user == *me).collect();
        jobs.sort_by_key(|j| Entry::Running(j).left().unwrap_or(u64::MAX));
        let pending: Vec<_> = data.pending.iter().filter(|j| j.user == *me).collect();
        let mut out = format!(
            "{me} · {} running · {} pending · {} GPUs\n{}\n",
            jobs.len(),
            pending.len(),
            jobs.iter()
                .map(|j| rules::job_gpus(j, &data.nodes))
                .sum::<usize>(),
            data.ts
        );
        if let Some(raw) = &self.usage {
            let since = usage::window(7);
            if let Some(t) = usage::merge_filtered(raw, |d| d >= since.as_str(), me)
                .0
                .get(me)
            {
                let eff = if t.observed_alloc > 0. {
                    format!("{:.0}%", 100. * t.busy / t.observed_alloc)
                } else {
                    "?".into()
                };
                out.push_str(&format!(
                    "7d · GPU {:.1}h · busy {:.1}h · efficiency {eff} · waste {:.1}h\n",
                    t.alloc / 3600.,
                    t.busy / 3600.,
                    t.waste / 3600.
                ));
            }
        }
        if data.policy.failures_fresh(runtime::now())
            && let Some(f) = data
                .policy
                .failures
                .iter()
                .find(|f| f.uid == runtime::euid() as i64)
        {
            out.push_str(&format!(
                "24h · {} failures · {} {}\n",
                f.count, f.jobid, f.outcome
            ));
        }
        for j in jobs {
            let utils: Vec<_> = data
                .nodes
                .iter()
                .filter(|n| !n.stale)
                .flat_map(|n| &n.gpus)
                .filter(|g| g.has_job(&j.jobid))
                .filter_map(|g| number(&g.util))
                .collect();
            let util = if utils.is_empty() {
                "?".into()
            } else {
                format!("{:.0}%", utils.iter().sum::<f64>() / utils.len() as f64)
            };
            let left = Entry::Running(j)
                .left()
                .map(rules::span)
                .unwrap_or_else(|| "?".into());
            out.push_str(&format!(
                "\n#{} {} · {} · {} GPUs · util {util} · {left} left",
                j.jobid,
                j.jobname,
                j.node,
                rules::job_gpus(j, &data.nodes)
            ));
        }
        for j in pending {
            let wait = rules::pending_wait(j, runtime::now())
                .map(|v| rules::span(v as u64))
                .unwrap_or_else(|| "?".into());
            out.push_str(&format!(
                "\n#{} {} · {} · waiting {wait} · ETA {}",
                j.jobid,
                j.jobname,
                rules::pending_reason(j),
                if j.start_time.is_empty() {
                    "?"
                } else {
                    &j.start_time
                }
            ));
        }
        cli::terminal_safe(&out)
    }

    pub(super) fn column_key(&self) -> String {
        format!("{}-{}-{}", self.tab, self.narrow, self.headers.len())
    }

    pub(super) fn edit_column(&mut self, key: KeyCode) {
        let id = self.column_key();
        let Some(i) = self.editing_column else { return };
        let count = self.headers.len();
        if count == 0
            || i >= count
            || matches!(
                key,
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('C' | 'q')
            )
        {
            self.editing_column = None;
            self.status = "Column editor closed".into();
            return;
        }
        if key == KeyCode::Char('0') {
            self.layouts.remove(&id);
            self.editing_column = None;
            self.status = "Automatic column layout restored".into();
            return;
        }
        let columns = self
            .layouts
            .entry(id)
            .or_insert_with(|| self.displayed.clone());
        let pos = columns.iter().position(|c| *c == i);
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.editing_column = Some((i + count - 1) % count),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.editing_column = Some((i + 1) % count)
            }
            KeyCode::Char(' ') => {
                if let Some(pos) = pos {
                    if columns.len() > 1 && i != 0 {
                        columns.remove(pos);
                    }
                } else {
                    columns.push(i);
                }
            }
            KeyCode::Left => {
                if let Some(pos) = pos.filter(|&p| p > 1) {
                    columns.swap(pos, pos - 1);
                }
            }
            KeyCode::Right => {
                if let Some(pos) = pos.filter(|&p| p > 0 && p + 1 < columns.len()) {
                    columns.swap(pos, pos + 1);
                }
            }
            _ => (),
        }
    }

    pub(super) fn export_table(&self, directory: &std::path::Path) -> Result<PathBuf> {
        match std::fs::DirBuilder::new().mode(0o700).create(directory) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => (),
        }
        let path = directory.join(format!(
            "sgpu-{}-{}.json",
            chrono::Local::now().format("%Y%m%d-%H%M%S-%f"),
            std::process::id()
        ));
        let pick = |cells: &[String]| {
            self.displayed
                .iter()
                .map(|i| cells.get(*i).cloned().unwrap_or_default())
                .collect::<Vec<_>>()
        };
        let payload = serde_json::json!({"version":1,"published":self.data.ts,"tab":self.tab+1,"columns":pick(&self.headers),"rows":self.rows.iter().map(|r|pick(&r.cells)).collect::<Vec<_>>()});
        runtime::atomic_write(&path, &serde_json::to_vec_pretty(&payload)?, 0o600, false)?;
        Ok(path)
    }
}
