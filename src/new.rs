use crate::{
    git,
    machine::{Machine, has_herdr_code, quote},
    setup::{Effective, Lock, Setup},
    target::{self, Placement},
    trust, workspaces,
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, ValueEnum};
use sha2::{Digest, Sha256};

#[derive(ValueEnum, Clone, Copy)]
pub enum SetupMode {
    Run,
    Skip,
}

#[derive(Args)]
pub struct New {
    repo: String,
    branch: String,
    #[arg(long)]
    base: Option<String>,
    #[arg(long, requires = "name")]
    agent: Option<String>,
    #[arg(long, requires = "agent")]
    name: Option<String>,
    #[arg(long, value_enum, default_value = "run")]
    setup: SetupMode,
    #[arg(long)]
    trust: bool,
    #[arg(long)]
    no_wait: bool,
    /// Seconds to wait for setup (0 waits indefinitely).
    #[arg(long, default_value_t = 1800, value_name = "SECS")]
    setup_timeout: u64,
    /// Export a variable in the pane's shell before the agent starts (repeatable).
    #[arg(long = "env", value_name = "KEY=VALUE", value_parser = parse_env)]
    env: Vec<(String, String)>,
    /// Workspace label when hwt opens the workspace [default: <repo>:<branch>].
    #[arg(long)]
    label: Option<String>,
    /// Arguments for the agent, such as its model, passed unchanged after a lone `--`.
    #[arg(last = true, requires = "agent", value_name = "AGENT_ARG")]
    agent_args: Vec<String>,
}

fn parse_env(pair: &str) -> Result<(String, String), String> {
    let (key, value) = pair.split_once('=').ok_or("expected KEY=VALUE")?;
    let mut chars = key.chars();
    if !chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(format!("invalid variable name {key:?}"));
    }
    Ok((key.into(), value.into()))
}

pub fn reservation(machine: Machine<'_>, repo: &str, branch: &str) -> Result<String> {
    let common = git::common_dir(machine, repo)?;
    let key = format!("{:x}", Sha256::digest(branch.as_bytes()));
    Ok(format!("{common}/hwt/new/{key}"))
}

impl New {
    pub fn run(&self, machine: Machine<'_>, json: bool) -> Result<i32> {
        let checkout = git::checkout(machine, &self.repo)?;
        let repo = git::primary(machine, &checkout)?;
        crate::retro::note("repo", crate::retro::leaf(&repo));
        let reservation = reservation(machine, &repo, &self.branch)?;
        let Some(_guard) = Lock::take(machine, &reservation)? else {
            bail!("creation already in progress for {:?}", self.branch);
        };
        let root = git::worktree_root(machine, &repo)?;
        let oid = git::fresh_base(machine, &repo, self.base.as_deref())?;
        let claimed = git::claim(machine, &repo, &self.branch, &oid)?;
        let mut placement = None;
        let mut created_checkout = false;
        let mut opened_workspace = false;
        let mut agent_started = false;
        let mut start_oid = String::new();
        let result = (|| {
            if claimed {
                git::unset_upstream(machine, &repo, &self.branch)?;
            }
            start_oid = git::git(
                machine,
                &repo,
                &[
                    "rev-parse",
                    "--verify",
                    &format!("refs/heads/{}", self.branch),
                ],
            )?;
            let existing_checkout = git::branch_checkout(machine, &repo, &self.branch)?;
            if existing_checkout.as_deref() == Some(&repo) {
                bail!(
                    "branch {:?} is checked out in the primary checkout",
                    self.branch
                );
            }
            let found = match &existing_checkout {
                Some(path) => target::workspace_for_path(machine, path)?,
                None => None,
            };
            let placed = placement.insert(if let Some(found) = found {
                found
            } else {
                let label = self.label.clone().unwrap_or_else(|| {
                    format!(
                        "{}:{}",
                        repo.rsplit('/').next().unwrap_or(&repo),
                        self.branch
                    )
                });
                let before = workspaces::snapshot(machine).ok();
                let response = match existing_checkout.as_deref() {
                    Some(path) => machine.herdr(&[
                        "worktree",
                        "open",
                        "--cwd",
                        &repo,
                        "--path",
                        path,
                        "--label",
                        &label,
                        "--no-focus",
                    ])?,
                    None => {
                        let path = root
                            .as_deref()
                            .map(|root| git::free_checkout_path(machine, root, &repo, &self.branch))
                            .transpose()?;
                        let mut args = vec![
                            "worktree",
                            "create",
                            "--cwd",
                            &repo,
                            "--branch",
                            &self.branch,
                            "--base",
                            &oid,
                        ];
                        if let Some(path) = &path {
                            args.extend(["--path", path]);
                        }
                        args.extend(["--label", &label, "--no-focus"]);
                        machine.herdr(&args)?
                    }
                };
                created_checkout = existing_checkout.is_none();
                opened_workspace = !response["already_open"].as_bool().unwrap_or(false);
                let placed = target::from_response(&response)?;
                if let Some(before) = before
                    && let Err(error) = workspaces::adopt(machine, &before, &placed.workspace)
                {
                    eprintln!("hwt: could not record the repository workspace: {error:#}");
                }
                placed
            });
            self.start(machine, placed, &mut agent_started)
        })();

        if let Some(placed) = &placement {
            crate::retro::note("worktree", crate::retro::leaf(&placed.path));
            let error = result.as_ref().err();
            let state = error
                .and_then(|error| error.downcast_ref::<SetupTimeout>())
                .map(|timeout| timeout.state.as_str());
            super::print_placement(placed, json, error, state);
        }
        if let Err(error) = result {
            if error.is::<SetupTimeout>() {
                eprintln!("hwt: {error:#}");
                return Ok(1);
            }
            if let Some(placed) = &placement {
                let cleanup = if created_checkout {
                    rollback_checkout(machine, placed, &start_oid, agent_started)
                } else if opened_workspace {
                    machine.herdr(&["workspace", "close", &placed.workspace])
                } else {
                    Ok(serde_json::Value::Null)
                };
                if let Err(error) = cleanup {
                    eprintln!("rollback of {} failed: {error}", placed.path);
                }
                workspaces::close_idle_or_warn(machine, true);
            }
            if claimed && let Err(error) = git::delete_claim(machine, &repo, &self.branch, &oid) {
                eprintln!("branch rollback failed: {error}");
            }
            if placement.is_none() {
                return Err(error);
            }
            eprintln!("hwt: {error:#}");
            return Ok(1);
        }
        Ok(0)
    }

    fn start(
        &self,
        machine: Machine<'_>,
        placed: &Placement,
        agent_started: &mut bool,
    ) -> Result<()> {
        let effective = Effective::load(machine, &placed.path)?;
        let setup = Setup::new(machine, &placed.path)?;
        let skip = matches!(self.setup, SetupMode::Skip);
        if let Err(error) = setup.prepare(placed, &effective, skip, self.trust) {
            if setup
                .status()
                .is_ok_and(|status| status.state == "untrusted")
            {
                let oid = git::git(machine, &placed.path, &["rev-parse", "HEAD"])?;
                let approve = trust::command(machine, &effective.primary);
                bail!(
                    "{error}. To approve the committed setup after rollback, run {approve} --ref {}",
                    oid.trim()
                );
            }
            return Err(error);
        }
        if !self.env.is_empty() {
            export_env(machine, placed, &setup.dir, &self.env)?;
        }

        if !effective.start_immediately && self.agent.is_some() {
            self.require_done(&setup, machine, placed)?;
        }
        if let (Some(kind), Some(name)) = (&self.agent, &self.name) {
            let mut start = vec![
                "agent",
                "start",
                name,
                "--kind",
                kind,
                "--pane",
                &placed.pane,
            ];
            if !self.agent_args.is_empty() {
                start.push("--");
                start.extend(self.agent_args.iter().map(String::as_str));
            }
            if let Err(error) = machine.herdr(&start) {
                if !has_herdr_code(&error, "agent_not_ready") {
                    return Err(error);
                }
                eprintln!(
                    "hwt: agent {name} is waiting for startup interaction in {}",
                    placed.pane
                );
            }
            *agent_started = true;
        }
        if !self.no_wait && (self.agent.is_none() || effective.start_immediately) {
            self.require_done(&setup, machine, placed)?;
        }
        Ok(())
    }

    fn require_done(
        &self,
        setup: &Setup<'_>,
        machine: Machine<'_>,
        placed: &Placement,
    ) -> Result<()> {
        let timeout = (self.setup_timeout != 0).then_some(self.setup_timeout);
        let status = setup.wait(timeout)?;
        match status.state.as_str() {
            "done" => Ok(()),
            "running" | "unprepared" => {
                let machine_arg = machine
                    .label
                    .map(|label| format!(" --machine {}", quote(label)))
                    .unwrap_or_default();
                Err(SetupTimeout {
                    state: status.state,
                    command: format!(
                        "hwt status {} --wait{machine_arg}",
                        quote(&placed.workspace)
                    ),
                    log: status.log,
                }
                .into())
            }
            _ => bail!("setup state: {}\n{}", status.state, status.log),
        }
    }
}

#[derive(Debug)]
struct SetupTimeout {
    state: String,
    command: String,
    log: String,
}

impl std::fmt::Display for SetupTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "setup timed out (state: {}). Continue waiting with: {}",
            self.state, self.command
        )?;
        if !self.log.is_empty() {
            write!(formatter, "\n{}", self.log.trim_end())?;
        }
        Ok(())
    }
}

impl std::error::Error for SetupTimeout {}

fn rollback_checkout(
    machine: Machine<'_>,
    placed: &Placement,
    start_oid: &str,
    agent_started: bool,
) -> Result<serde_json::Value> {
    let remove = ["worktree", "remove", "--workspace", &placed.workspace];
    let result = machine.herdr(&remove);
    if result
        .as_ref()
        .is_err_and(|error| has_herdr_code(error, "dirty_worktree_requires_force"))
        && !agent_started
        && git::git(machine, &placed.path, &["rev-parse", "HEAD"]).is_ok_and(|oid| oid == start_oid)
    {
        // This invocation created the checkout and only preparation has written
        // into it. Herdr considers ignored copies dirty on removal.
        machine.herdr(&[
            "worktree",
            "remove",
            "--workspace",
            &placed.workspace,
            "--force",
        ])
    } else {
        result
    }
}

/// Exports `env` in the placement's pane. The values go through a private file that the
/// pane's shell sources and deletes, so the scrollback shows only the file name. Returns
/// once the shell has read it.
fn export_env(
    machine: Machine<'_>,
    placed: &Placement,
    dir: &str,
    env: &[(String, String)],
) -> Result<()> {
    let panes = machine.herdr(&["pane", "list", "--workspace", &placed.workspace])?;
    let pane = panes["panes"]
        .as_array()
        .and_then(|panes| {
            panes
                .iter()
                .find(|pane| pane["pane_id"] == placed.pane.as_str())
        })
        .context("Herdr did not list the placement pane")?;
    // Typing into an agent would send it the command as a prompt.
    ensure!(
        pane["agent_status"] == "unknown",
        "pane {} runs an agent; --env needs a shell prompt",
        placed.pane
    );
    let exports: String = env
        .iter()
        .map(|(key, value)| format!("export {key}={}\n", quote(value)))
        .collect();
    let file = machine.shell_input(
        r#"set -e
umask 077
mkdir -p "$1"
file=$(mktemp "$1/env.XXXXXX")
cat > "$file"
printf '%s' "$file""#,
        &[dir],
        exports.as_bytes(),
    )?;
    let quoted = quote(&file);
    // The leading space keeps the command out of shell history where the shell honors it.
    let sourced = machine
        .herdr(&[
            "pane",
            "run",
            &placed.pane,
            &format!(" . {quoted}; command rm -f -- {quoted}"),
        ])
        .and_then(|_| {
            machine
                .shell(
                    r#"for _ in $(seq 300); do [ -e "$1" ] || exit 0; sleep 0.1; done; exit 1"#,
                    &[&file],
                )
                .context("the pane's shell did not read --env within 30 seconds")
        });
    if sourced.is_err() {
        machine.shell(r#"rm -f -- "$1""#, &[&file])?;
    }
    sourced.map(drop)
}
