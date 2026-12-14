use crate::{
    config, git,
    machine::{Machine, checked, quote},
    repos,
    target::{Placement, string},
    trust::{self, Scripts, Trust},
};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::{
    process::{self, Command},
    thread,
    time::{Duration, Instant},
};

const RUNNER: &str = include_str!("setup-runner.sh");

pub struct Effective {
    pub primary: String,
    pub primary_config: config::Config,
    pub scripts: Scripts,
    pub start_immediately: bool,
}

impl Effective {
    pub fn load(machine: Machine<'_>, path: &str) -> Result<Self> {
        let primary = git::primary(machine, path)?;
        let primary_config = config::Config::load(machine, &primary)?;
        let checkout_config = config::Config::load(machine, path)?;
        let scripts = Scripts {
            setup: checkout_config.setup,
            archive: primary_config.archive.clone(),
        };
        Ok(Self {
            primary,
            primary_config,
            scripts,
            start_immediately: checkout_config.start_immediately,
        })
    }
}

pub struct Setup<'a> {
    machine: Machine<'a>,
    pub dir: String,
}

#[derive(Serialize)]
pub struct Status {
    pub state: String,
    pub log: String,
}

impl<'a> Setup<'a> {
    pub fn new(machine: Machine<'a>, path: &str) -> Result<Self> {
        let dir = format!("{}/hwt", git::git_dir(machine, path)?);
        Ok(Self { machine, dir })
    }

    pub fn status(&self) -> Result<Status> {
        let out = self.machine.shell(
            r#"
set -e
if [ -f "$1/state" ]; then cat "$1/state"; else printf 'unprepared\n'; fi
if [ -f "$1/setup.log" ]; then tail -c 8192 "$1/setup.log" | tail -n 20; fi
"#,
            &[&self.dir],
        )?;
        let (state, log) = out.split_once('\n').unwrap_or((&out, ""));
        Ok(Status {
            state: state.into(),
            log: log.into(),
        })
    }

    pub fn wait(&self, timeout: Option<u64>) -> Result<Status> {
        let start = Instant::now();
        loop {
            let status = self.status()?;
            if !matches!(status.state.as_str(), "running" | "unprepared")
                || timeout.is_some_and(|seconds| start.elapsed() >= Duration::from_secs(seconds))
            {
                crate::retro::note("setup_ms", start.elapsed().as_millis() as u64);
                crate::retro::note("setup", status.state.as_str());
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(250));
        }
    }

    fn state(&self, state: &str) -> Result<()> {
        self.machine.shell(
            r#"
set -e
umask 077
mkdir -p "$1"
tmp=$(mktemp "$1/.state.XXXXXX")
printf '%s\n' "$2" > "$tmp"
mv -f -- "$tmp" "$1/state"
"#,
            &[&self.dir, state],
        )?;
        Ok(())
    }

    pub fn prepare(
        &self,
        placement: &Placement,
        effective: &Effective,
        skip: bool,
        approve: bool,
    ) -> Result<()> {
        let lock = format!("{}/prepare.lock", self.dir);
        let Some(_guard) = Lock::take(self.machine, &lock)? else {
            bail!("worktree preparation is already in progress");
        };
        let current = self.status()?.state;
        if matches!(current.as_str(), "running" | "done") {
            return Ok(());
        }
        let result = self.prepare_locked(placement, effective, skip, approve);
        if result.is_err()
            && self
                .status()
                .is_ok_and(|status| status.state != "untrusted")
        {
            let _ = self.state("failed");
        }
        result
    }

    fn prepare_locked(
        &self,
        placement: &Placement,
        effective: &Effective,
        skip: bool,
        approve: bool,
    ) -> Result<()> {
        if let Err(error) = repos::remember(self.machine, &effective.primary) {
            eprintln!("hwt: could not record the repository: {error:#}");
        }
        if let Err(error) =
            repos::record_checkout(self.machine, &placement.path, &effective.primary)
        {
            eprintln!("hwt: could not record the checkout: {error:#}");
        }
        let metadata = serde_json::to_string(placement)?;
        self.machine.shell(
            r#"
set -e
umask 077
printf '%s\n' "$2" > "$1/meta.json"
: > "$1/setup.log"
"#,
            &[&self.dir, &metadata],
        )?;
        for (kind, paths) in [
            ("shared", effective.primary_config.shared.clone()),
            (
                "include",
                config::includes(self.machine, &effective.primary)?,
            ),
        ] {
            let mut arguments = vec![
                effective.primary.as_str(),
                placement.path.as_str(),
                "50000",
                "2147483648",
                kind,
            ];
            arguments.extend(paths.iter().map(String::as_str));
            self.machine.shell(include_str!("copy.sh"), &arguments)?;
        }

        let trust = Trust::new(self.machine, &effective.primary);
        if approve && !effective.scripts.empty() {
            trust.approve(self.machine, &effective.scripts)?;
        }
        if skip {
            return self.state("done");
        }
        if !effective.scripts.empty() && !trust.contains(self.machine, &effective.scripts)? {
            self.state("untrusted")?;
            bail!(
                "repository scripts are untrusted. Review or approve them with: {}",
                trust::command(self.machine, &placement.path)
            );
        }
        if effective.scripts.setup.is_empty() {
            return self.state("done");
        }

        self.machine.shell(
            r#"
set -e
umask 077
printf '%s\n' "$2" > "$1/run-setup"
printf '%s\n' "$3" > "$1/setup-script"
"#,
            &[&self.dir, RUNNER, &effective.scripts.setup],
        )?;
        let split = self.machine.herdr(&[
            "pane",
            "split",
            &placement.pane,
            "--direction",
            "down",
            "--cwd",
            &placement.path,
            "--no-focus",
        ])?;
        let pane = string(&split["pane"], "pane_id")?;
        if let Err(error) = self.start_pane(pane, placement, &effective.primary) {
            let _ = self.machine.herdr(&["pane", "close", pane]);
            return Err(error);
        }
        Ok(())
    }

    fn start_pane(&self, pane: &str, placement: &Placement, primary: &str) -> Result<()> {
        self.machine.herdr(&["pane", "rename", pane, "setup"])?;
        self.state("running")?;
        let runner = format!("{}/run-setup", self.dir);
        let command = ["bash", &runner, &self.dir, primary, &placement.path]
            .into_iter()
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ");
        self.machine.herdr(&["pane", "run", pane, &command])?;
        Ok(())
    }
}

pub struct Lock<'a> {
    machine: Machine<'a>,
    path: String,
    owner_file: String,
}

#[derive(serde::Deserialize, Serialize)]
struct Owner {
    pid: u32,
    host: String,
    started: String,
}

fn process_start(pid: u32) -> Result<Option<String>> {
    let output = Command::new("ps")
        .env("LC_ALL", "C")
        .env("TZ", "UTC0")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .output()?;
    if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
        return Ok(None);
    }
    let start = checked(output, "ps")?;
    Ok(Some(start.trim().into()))
}

impl<'a> Lock<'a> {
    pub fn take(machine: Machine<'a>, path: &str) -> Result<Option<Self>> {
        let pid = process::id();
        let host = checked(Command::new("hostname").output()?, "hostname")?;
        let owner = Owner {
            pid,
            host: host.trim().into(),
            started: process_start(pid)?
                .context("could not determine reservation owner start time")?,
        };
        let metadata = serde_json::to_string(&owner)?;
        let mut stale_file = String::new();
        loop {
            let response =
                machine.shell(include_str!("lock.sh"), &[path, &metadata, &stale_file])?;
            let Some((kind, data)) = response.split_once('\n') else {
                bail!("invalid reservation response for {path}");
            };
            match kind {
                "acquired" => {
                    return Ok(Some(Self {
                        machine,
                        path: path.into(),
                        owner_file: data.into(),
                    }));
                }
                "busy" if stale_file.is_empty() => {
                    let Some((file, metadata)) = data.split_once('\n') else {
                        return Ok(None);
                    };
                    let incumbent: Owner = serde_json::from_str(metadata)?;
                    if incumbent.host != owner.host
                        || process_start(incumbent.pid)?.as_deref() == Some(&incumbent.started)
                    {
                        return Ok(None);
                    }
                    stale_file = file.into();
                }
                "busy" => return Ok(None),
                _ => bail!("invalid reservation response for {path}"),
            }
        }
    }
}

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.machine.shell(
            r#"
set -e
rm -- "$1/$2"
# Another caller can replace the empty directory as soon as rm succeeds.
rmdir -- "$1" 2>/dev/null || :
"#,
            &[&self.path, &self.owner_file],
        ) {
            eprintln!("warning: could not release reservation: {error}");
        }
    }
}
