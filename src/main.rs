mod config;
mod events;
mod git;
mod machine;
mod new;
mod removal;
mod repos;
mod retro;
mod setup;
mod target;
mod trust;
mod workspaces;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use machine::Machine;
use serde_json::json;
use setup::{Effective, Setup};
use target::Placement;
use trust::Trust;

#[derive(Parser)]
#[command(name = "hwt", version, about)]
struct Cli {
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, global = true)]
    machine: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create or open a worktree and start setup and an agent in it.
    ///
    /// New checkouts go to <root>/<repo>/<branch> when `git config hwt.worktreeRoot <root>`
    /// is set, and to Herdr's worktree directory otherwise.
    New(new::New),
    Status {
        target: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long, requires = "wait", default_value = "300")]
        timeout: u64,
    },
    Trust(TrustArgs),
    Rm {
        /// Workspace ID, branch, agent name, or checkout path. A checkout whose workspace
        /// is closed matches by path or branch.
        target: String,
        #[arg(long)]
        force: bool,
        /// Remove the checkout but keep its branch, so commits found nowhere else stay in it.
        #[arg(long)]
        keep_branch: bool,
    },
    Ls,
    Sweep {
        #[arg(long)]
        yes: bool,
    },
    Contract,
    /// What each command cost, from records this machine keeps once `hwt retro on` is run.
    Retro(retro::Retro),
    #[command(name = "_hook", hide = true)]
    Hook,
}

#[derive(Args)]
struct TrustArgs {
    #[arg(required_unless_present_any = ["list", "revoke"])]
    repo: Option<String>,
    #[arg(long, requires = "repo")]
    yes: bool,
    #[arg(long, conflicts_with_all = ["repo", "revoke"])]
    list: bool,
    #[arg(long, conflicts_with = "repo")]
    revoke: Option<String>,
    /// Review setup from a commit or branch without checking it out.
    #[arg(long = "ref", requires = "repo")]
    reference: Option<String>,
}

fn print_placement(
    placed: &Placement,
    json_output: bool,
    error: Option<&anyhow::Error>,
    state: Option<&str>,
) {
    if json_output {
        let mut value = json!(placed);
        if let Some(error) = error {
            value["error"] = json!(format!("{error:#}"));
        }
        if let Some(state) = state {
            value["state"] = json!(state);
        }
        println!("{value}");
    } else {
        println!(
            "pane: {}\nworkspace: {}\npath: {}",
            placed.pane, placed.workspace, placed.path
        );
    }
}

fn trust_command(machine: Machine<'_>, args: TrustArgs, json_output: bool) -> Result<()> {
    if args.list {
        let entries = trust::entries(machine)?;
        if json_output {
            println!("{}", json!(entries));
        } else {
            for entry in entries {
                println!(
                    "{} {}",
                    entry["hash"].as_str().unwrap_or_default(),
                    entry["identity"].as_str().unwrap_or_default()
                );
            }
        }
        return Ok(());
    }
    if let Some(repo) = args.revoke {
        let path = git::checkout(machine, &repo)?;
        let primary = git::primary(machine, &path)?;
        let trust = Trust::new(machine, &primary);
        trust.revoke(machine)?;
        if json_output {
            println!("{}", json!({"revoked": trust.identity}));
        } else {
            println!("revoked {}", trust.identity);
        }
        return Ok(());
    }

    let path = git::checkout(machine, &args.repo.context("a repository is required")?)?;
    let mut effective = Effective::load(machine, &path)?;
    if let Some(reference) = args.reference {
        let source = machine.shell(
            r#"
set -e
cd "$1"
oid=$(git rev-parse --verify --end-of-options "$2^{commit}")
mode=$(git ls-tree "$oid" -- orca.yaml)
case "$mode" in 100644*|100755*) git show "$oid:orca.yaml" | head -c 262145;; esac
"#,
            &[&path, &reference],
        )?;
        effective.scripts.setup = if source.len() <= 256 * 1024 {
            config::Config::parse_or_warn(&source, &reference).setup
        } else {
            String::new()
        };
    }
    let trust = Trust::new(machine, &effective.primary);
    let scripts = effective.scripts;
    let review = format!(
        "Repository: {}\nSetup script:\n{}\nArchive script:\n{}",
        trust.identity, scripts.setup, scripts.archive
    );
    if !args.yes {
        eprintln!("{review}");
        trust::confirm()?;
    }
    trust.approve(machine, &scripts)?;
    if json_output {
        println!(
            "{}",
            json!({"identity": trust.identity, "hash": scripts.hash(), "setup": scripts.setup, "archive": scripts.archive})
        );
    } else {
        if args.yes {
            println!("{review}");
        }
        println!("approved {}", scripts.hash());
    }
    Ok(())
}

fn run(cli: Cli) -> Result<i32> {
    match &cli.command {
        Command::Contract => {
            println!("horch-backend 3");
            return Ok(0);
        }
        Command::Retro(args) => return args.run(cli.json),
        _ => {}
    }
    let started = retro::begin();
    let name = match cli.command {
        Command::New(_) => "new",
        Command::Status { .. } => "status",
        Command::Trust(_) => "trust",
        Command::Rm { .. } => "rm",
        Command::Ls => "ls",
        Command::Sweep { .. } => "sweep",
        Command::Hook => "hook",
        Command::Contract | Command::Retro(_) => unreachable!(),
    };
    if cli.machine.is_some() {
        retro::note("remote", true);
    }
    let result = dispatch(cli);
    retro::finish(started, name, *result.as_ref().unwrap_or(&1));
    result
}

fn dispatch(cli: Cli) -> Result<i32> {
    let ssh_target = cli
        .machine
        .as_deref()
        .map(machine::ssh_target)
        .transpose()?;
    let machine = Machine {
        label: cli.machine.as_deref(),
        ssh_target: ssh_target.as_deref(),
    };
    match cli.command {
        Command::New(args) => return args.run(machine, cli.json),
        Command::Status {
            target,
            wait,
            timeout,
        } => {
            let placement = target::resolve(machine, target.as_deref())?;
            let setup = Setup::new(machine, &placement.path)?;
            let status = if wait {
                setup.wait(Some(timeout))?
            } else {
                setup.status()?
            };
            if cli.json {
                let mut value = json!(status);
                value["placement"] = json!(placement);
                println!("{value}");
            } else {
                print_placement(&placement, false, None, None);
                println!("state: {}", status.state);
                if !status.log.is_empty() {
                    print!("{}", status.log);
                }
            }
            if wait && status.state != "done" {
                return Ok(1);
            }
        }
        Command::Trust(args) => trust_command(machine, args, cli.json)?,
        Command::Hook => {
            events::hook(machine)?;
            if cli.json {
                println!("{}", json!({"ok": true}));
            }
        }
        Command::Rm {
            target,
            force,
            keep_branch,
        } => return removal::rm(machine, &target, force, keep_branch, cli.json),
        Command::Ls => return removal::list(machine, None, cli.json),
        Command::Sweep { yes } => return removal::list(machine, Some(yes), cli.json),
        Command::Contract | Command::Retro(_) => unreachable!(),
    }
    Ok(0)
}

/// A reader that stopped early, as in `hwt ls | head`, ends hwt quietly with the status a
/// SIGPIPE would give. The signal itself stays ignored, so a write to a child's input that fails
/// is still reported as an error.
fn quiet_on_closed_stdout() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info.payload().downcast_ref::<String>();
        if message.is_some_and(|m| m.starts_with("failed printing to stdout: Broken pipe")) {
            std::process::exit(141);
        }
        default(info)
    }));
}

fn main() {
    quiet_on_closed_stdout();
    let cli = Cli::parse();
    let json_output = cli.json;
    match run(cli) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            if json_output {
                println!("{}", json!({"error": format!("{error:#}")}));
            }
            eprintln!("hwt: {error:#}");
            std::process::exit(1);
        }
    }
}
