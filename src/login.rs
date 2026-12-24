//! Installed login hook: lifecycle for the installer and the checks it runs at login.
use crate::{Result, cli::quote, runtime};
use std::{
    fmt, fs,
    io::ErrorKind,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

const HOOK: &str = "sgpu-login.sh";
const STARTER: &str = r#"{
  "title": "",
  "storage": [],
  "usage_ranking": true,
  "submit": [],
  "hints": [],
  "rules": [],
  "notice_file": "/etc/sgpu/notice",
  "contact": ""
}
"#;

pub struct Paths {
    pub profile: PathBuf,
    pub motd: PathBuf,
    pub config: PathBuf,
}
impl Default for Paths {
    fn default() -> Self {
        Self {
            profile: "/etc/profile.d".into(),
            motd: "/etc/update-motd.d".into(),
            config: "/etc/sgpu".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Enable on a first installation; an upgrade never adds a login screen.
    Auto {
        fresh: bool,
    },
    On,
    Off,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Missing,
    Disabled(PathBuf),
    /// Users cannot read the settings directory, so an off switch would be missed.
    Unreadable(PathBuf),
    /// Another login screen is active, so this one stays silent.
    Yielding(PathBuf),
    Active,
}
impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => write!(f, "not installed"),
            Self::Disabled(path) => write!(f, "off ({} exists)", path.display()),
            Self::Unreadable(path) => write!(
                f,
                "silent because users cannot open {} (check its files, then chmod 755)",
                path.display()
            ),
            Self::Yielding(path) => {
                write!(f, "silent while {} provides a login screen", path.display())
            }
            Self::Active => write!(f, "active for interactive SSH logins"),
        }
    }
}

/// Why the hook must print nothing, judged by file names at every login so that
/// renaming the other script is enough to switch between screens.
pub fn silenced(paths: &Paths) -> Option<Status> {
    let off = paths.config.join("login.off");
    // Judge the mode too, so root reports what login users will see.
    let closed = fs::metadata(&paths.config).is_ok_and(|st| st.mode() & 0o001 == 0);
    match off.try_exists() {
        Ok(true) if !closed => return Some(Status::Disabled(off)),
        Ok(false) if !closed => (),
        _ => return Some(Status::Unreadable(paths.config.clone())),
    }
    let names = |directory: &Path| {
        let mut found: Vec<_> = fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        found.sort();
        found
    };
    let named = |path: &Path, words: &[&str]| {
        path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_lowercase();
            words.iter().any(|word| name.contains(word))
        })
    };
    names(&paths.profile)
        .into_iter()
        .find(|path| {
            path.extension().is_some_and(|e| e == "sh")
                && path.file_name().is_some_and(|name| name != HOOK)
                && named(path, &["login", "motd", "banner", "welcome"])
        })
        .or_else(|| {
            names(&paths.motd).into_iter().find(|path| {
                named(path, &["sgpu"])
                    && fs::metadata(path).is_ok_and(|st| st.is_file() && st.mode() & 0o111 != 0)
            })
        })
        .map(Status::Yielding)
}

pub fn status(paths: &Paths) -> Status {
    if fs::symlink_metadata(paths.profile.join(HOOK)).is_err() {
        Status::Missing
    } else {
        silenced(paths).unwrap_or(Status::Active)
    }
}

// Every access to the program stays under `timeout`; even `[ -x ]` can hang the
// login shell on stalled storage. Root is skipped: automatic code at root logins should not depend on an
// installation prefix that may be on shared storage.
fn hook(program: &Path, data: &Path) -> String {
    let program = quote(&program.to_string_lossy());
    format!(
        r#"# Installed by sgpu-install. Local edits are kept, but then no longer updated.
# One summary per interactive SSH login. Turn off: touch /etc/sgpu/login.off
case $- in
*i*)
    if [ -t 1 ] && [ -n "${{SSH_TTY:-}}" ] && [ -z "${{TMUX:-}}${{STY:-}}" ] &&
        [ "${{SHLVL:-1}}" -le 1 ] && [ "$(id -u)" != 0 ] &&
        command -v timeout >/dev/null 2>&1; then
        SLURM_GPU_TUI_DATA_DIR={} timeout -k 1 2 {program} welcome --login 2>/dev/null || :
    fi
    ;;
esac
"#,
        quote(&data.to_string_lossy())
    )
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match runtime::read_regular(path, 65536, Some(runtime::euid())) {
        Ok((bytes, _)) => Ok(Some(bytes)),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(format!("{}: {error}", path.display()).into())
        }
        _ => Ok(()),
    }
}

/// The copy of what was last installed tells an untouched hook from an edited one.
fn reference(prefix: &Path) -> PathBuf {
    prefix.join("units").join(HOOK)
}

/// Login users must be able to reach the public settings next to private ones.
fn public_config(directory: &Path) -> Result<()> {
    match fs::symlink_metadata(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            runtime::secure_dir(directory, 0o755)?;
        }
        Err(error) => return Err(error.into()),
        Ok(st) if !st.is_dir() || st.uid() != runtime::euid() || st.mode() & 0o022 != 0 => {
            return Err(format!("{} is not a safe directory", directory.display()).into());
        }
        Ok(st) if st.mode() & 0o005 != 0o005 => {
            // Older installers created it private; expose names, never contents.
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                let public =
                    entry.file_name() == "welcome.json" || entry.file_name() == "login.off";
                if !public && entry.metadata()?.mode() & 0o007 != 0 {
                    return Err(format!(
                        "{} is private and holds {}, which would become readable; run chmod 755 after checking it",
                        directory.display(),
                        entry.path().display()
                    )
                    .into());
                }
            }
            fs::set_permissions(directory, fs::Permissions::from_mode(0o755))?;
        }
        Ok(_) => (),
    }
    let settings = directory.join("welcome.json");
    if fs::symlink_metadata(&settings).is_err() {
        runtime::atomic_write(&settings, STARTER.as_bytes(), 0o644, true)?;
        println!(
            "Created {}: add site rules, submit notes and contact for the login screen.",
            settings.display()
        );
    }
    Ok(())
}

pub fn apply(
    paths: &Paths,
    prefix: &Path,
    program: &Path,
    data: &Path,
    choice: Choice,
) -> Result<()> {
    let path = paths.profile.join(HOOK);
    if choice == Choice::Off {
        return uninstall(paths, prefix);
    }
    let current = read(&path)?;
    let enable = matches!(choice, Choice::On | Choice::Auto { fresh: true });
    if current.is_none() && !enable {
        println!("Login screen unchanged. Add the sgpu summary to SSH logins with: --login");
        return Ok(());
    }
    let wanted = hook(program, data);
    if let Some(current) = &current
        && current != wanted.as_bytes()
        && read(&reference(prefix))?.as_ref() != Some(current)
    {
        return Err(format!(
            "{} has local changes and was kept; remove it and use --login to reinstall",
            path.display()
        )
        .into());
    }
    match fs::symlink_metadata(&paths.profile) {
        Ok(st) if st.is_dir() && st.uid() == runtime::euid() && st.mode() & 0o022 == 0 => (),
        _ => {
            return Err(format!("{} is missing or unsafe", paths.profile.display()).into());
        }
    }
    // A settings problem costs site text, not the login summary itself.
    if let Err(error) = public_config(&paths.config) {
        eprintln!("Login settings: {error}");
    }
    // Hook first: a leftover reference must never describe a hook that was not written.
    runtime::atomic_write(&path, wanted.as_bytes(), 0o644, true)?;
    runtime::atomic_write(&reference(prefix), wanted.as_bytes(), 0o644, true)?;
    println!("Login screen: {}", status(paths));
    if let Status::Yielding(other) = status(paths) {
        println!(
            "To switch, rename that script, e.g. {}.disabled; rename it back to undo.",
            other.display()
        );
    }
    Ok(())
}

pub fn uninstall(paths: &Paths, prefix: &Path) -> Result<()> {
    let path = paths.profile.join(HOOK);
    let reference = reference(prefix);
    let Some(current) = read(&path)? else {
        return remove(&reference);
    };
    if read(&reference)?.as_ref() != Some(&current) {
        return Err(format!(
            "{} has local changes and was kept; remove it by hand",
            path.display()
        )
        .into());
    }
    remove(&path)?;
    remove(&reference)?;
    println!("Removed the login screen hook {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::File,
        io::Read,
        os::fd::FromRawFd,
        process::{Command, Stdio},
    };

    struct Site {
        root: tempfile::TempDir,
        paths: Paths,
        prefix: PathBuf,
    }
    impl Site {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            runtime::secure_dir(root.path(), 0o755).unwrap();
            let at = |name: &str| root.path().join(name);
            let paths = Paths {
                profile: at("profile.d"),
                motd: at("motd.d"),
                config: at("etc"),
            };
            let prefix = at("prefix");
            for path in [&paths.profile, &paths.motd, &prefix, &prefix.join("units")] {
                runtime::secure_dir(path, 0o755).unwrap();
            }
            Self {
                root,
                paths,
                prefix,
            }
        }
        fn hook(&self) -> PathBuf {
            self.paths.profile.join(HOOK)
        }
        fn apply(&self, data: &str, choice: Choice) -> Result<()> {
            apply(
                &self.paths,
                &self.prefix,
                Path::new("/usr/local/bin/sgpu"),
                Path::new(data),
                choice,
            )
        }
    }
    const FRESH: Choice = Choice::Auto { fresh: true };
    const UPGRADE: Choice = Choice::Auto { fresh: false };

    #[test]
    fn only_fresh_or_requested_installs_add_a_hook_and_upgrades_respect_removal() {
        let site = Site::new();
        site.apply("/data", UPGRADE).unwrap();
        assert!(!site.hook().exists() && !site.paths.config.exists());
        assert_eq!(status(&site.paths), Status::Missing);
        site.apply("/data", FRESH).unwrap();
        assert_eq!(status(&site.paths), Status::Active);
        assert_eq!(
            fs::metadata(site.hook()).unwrap().permissions().mode() & 0o777,
            0o644
        );
        site.apply("/other dir", UPGRADE).unwrap();
        assert!(
            fs::read_to_string(site.hook())
                .unwrap()
                .contains("DATA_DIR='/other dir' timeout")
        );
        fs::remove_file(site.hook()).unwrap();
        site.apply("/data", UPGRADE).unwrap();
        assert!(!site.hook().exists());
        site.apply("/data", Choice::On).unwrap();
        site.apply("/data", Choice::Off).unwrap();
        assert!(!site.hook().exists() && !reference(&site.prefix).exists());
        site.apply("/data", UPGRADE).unwrap();
        assert!(!site.hook().exists());
        site.apply("/data", FRESH).unwrap();
        uninstall(&site.paths, &site.prefix).unwrap();
        uninstall(&site.paths, &site.prefix).unwrap();
        assert!(!site.hook().exists());
        site.apply("/data", FRESH).unwrap();
        assert!(site.hook().exists());
    }

    #[test]
    fn edited_or_foreign_hooks_are_never_changed_or_removed() {
        let site = Site::new();
        site.apply("/data", FRESH).unwrap();
        fs::write(site.hook(), "# admin version\n").unwrap();
        for choice in [UPGRADE, Choice::On, Choice::Off] {
            assert!(site.apply("/new", choice).is_err());
        }
        assert!(uninstall(&site.paths, &site.prefix).is_err());
        assert_eq!(
            fs::read_to_string(site.hook()).unwrap(),
            "# admin version\n"
        );
        fs::remove_file(site.hook()).unwrap();
        let target = site.root.path().join("target");
        fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, site.hook()).unwrap();
        assert!(site.apply("/new", Choice::On).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "keep");
        // A directory other accounts can write is not a place for login code.
        fs::remove_file(site.hook()).unwrap();
        fs::set_permissions(&site.paths.profile, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(site.apply("/new", Choice::On).is_err());
        assert!(!site.hook().exists());
    }

    #[test]
    fn another_login_screen_or_the_off_switch_keeps_the_hook_silent() {
        let site = Site::new();
        site.apply("/data", FRESH).unwrap();
        for quiet in ["modules.sh", "login-info.sh.disabled", "login.csh"] {
            fs::write(site.paths.profile.join(quiet), "").unwrap();
        }
        let motd = site.paths.motd.join("80-sgpu");
        fs::write(&motd, "").unwrap();
        fs::set_permissions(&motd, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(silenced(&site.paths), None);
        fs::set_permissions(&motd, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(silenced(&site.paths), Some(Status::Yielding(motd)));
        let other = site.paths.profile.join("login-info.sh");
        fs::write(&other, "").unwrap();
        assert_eq!(status(&site.paths), Status::Yielding(other));
        let off = site.paths.config.join("login.off");
        fs::write(&off, "").unwrap();
        assert_eq!(status(&site.paths), Status::Disabled(off));
    }

    #[test]
    fn private_settings_directory_opens_only_when_its_files_stay_private() {
        let site = Site::new();
        let config = &site.paths.config;
        runtime::secure_dir(config, 0o700).unwrap();
        let slack = config.join("slack.json");
        fs::write(&slack, "secret").unwrap();
        fs::set_permissions(&slack, fs::Permissions::from_mode(0o644)).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        site.apply("/data", FRESH).unwrap();
        assert_eq!(mode(config), 0o700);
        assert_eq!(status(&site.paths), Status::Unreadable(config.clone()));
        fs::write(config.join("login.off"), "").unwrap();
        assert_eq!(status(&site.paths), Status::Unreadable(config.clone()));
        assert!(site.hook().exists() && !config.join("welcome.json").exists());
        fs::set_permissions(&slack, fs::Permissions::from_mode(0o600)).unwrap();
        site.apply("/data", UPGRADE).unwrap();
        assert_eq!((mode(config), mode(&slack)), (0o755, 0o600));
        assert_eq!(
            status(&site.paths),
            Status::Disabled(config.join("login.off"))
        );
        let settings = config.join("welcome.json");
        assert_eq!(mode(&settings), 0o644);
        serde_json::from_slice::<serde_json::Value>(&fs::read(&settings).unwrap()).unwrap();
        fs::write(&settings, "{\"contact\":\"desk\"}").unwrap();
        site.apply("/data", UPGRADE).unwrap();
        assert!(fs::read_to_string(settings).unwrap().contains("desk"));
    }

    #[test]
    fn hook_runs_once_for_interactive_ssh_terminals_and_never_breaks_the_shell() {
        if runtime::euid() == 0 {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let stub = root.path().join("sgpu stub");
        let script = root.path().join("hook.sh");
        fs::write(&script, hook(&stub, Path::new("/a b"))).unwrap();
        let install = |body: &str| {
            fs::write(&stub, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let run = |interactive: bool, terminal: bool, extra: &[(&str, &str)]| {
            let (mut master, mut slave) = (0, 0);
            // SAFETY: openpty only fills the two descriptors, each then owned by one File.
            assert_eq!(
                unsafe {
                    libc::openpty(
                        &mut master,
                        &mut slave,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                },
                0
            );
            let (mut master, slave) =
                unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
            let mut command = Command::new("bash");
            command.args(["--norc", "--noprofile", "-eu"]);
            if interactive {
                command.arg("-i");
            }
            command
                .args(["-c", ". \"$0\"; echo END"])
                .arg(&script)
                .env_remove("TMUX")
                .env_remove("STY")
                .env_remove("SHLVL")
                .env("SSH_TTY", "/dev/pts/0")
                .envs(extra.iter().copied())
                .stdin(Stdio::null())
                .stderr(Stdio::null());
            if terminal {
                command.stdout(slave);
                let start = std::time::Instant::now();
                assert!(command.status().unwrap().success());
                // Timed here: this is when the user gets a prompt.
                assert!(start.elapsed() < std::time::Duration::from_secs(6));
                drop(command);
                let mut text = Vec::new();
                // Linux reports EIO after the last terminal writer closes.
                let _ = master.read_to_end(&mut text);
                String::from_utf8_lossy(&text).into_owned()
            } else {
                String::from_utf8(command.output().unwrap().stdout).unwrap()
            }
        };
        install("echo \"HOOK $* $SLURM_GPU_TUI_DATA_DIR\"");
        let shown = run(true, true, &[]);
        assert!(shown.contains("HOOK welcome --login /a b") && shown.contains("END"));
        for silent in [
            run(false, true, &[]),
            run(true, false, &[]),
            run(true, true, &[("SSH_TTY", "")]),
            run(true, true, &[("TMUX", "x")]),
            run(true, true, &[("STY", "x")]),
            run(true, true, &[("SHLVL", "3")]),
        ] {
            assert!(
                !silent.contains("HOOK") && silent.contains("END"),
                "{silent}"
            );
        }
        install("echo partial; exit 3");
        assert!(run(true, true, &[]).contains("END"));
        // One process, like sgpu: some `timeout` versions leave grandchildren alive.
        install("trap '' TERM; exec sleep 30");
        assert!(run(true, true, &[]).contains("END"));
        fs::remove_file(&stub).unwrap();
        assert!(run(true, true, &[]).contains("END"));
    }
}
