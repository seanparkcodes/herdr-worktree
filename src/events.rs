//! What hwt does when Herdr reports its own worktree actions: the sidebar's New worktree,
//! Open worktree... and Delete worktree checkout..., and the same `herdr worktree` commands.
//! hwt's own `new` and `rm` hold the locks and records that make this hook stand aside.

use crate::{
    git,
    machine::Machine,
    new, removal, repos,
    setup::{Effective, Lock, Setup},
    target, workspaces,
};
use anyhow::{Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Notification titles, prefixed so people who do not know the `hwt` command see where they
/// come from.
const SETUP: &str = "herdr-worktree: setup";
const CLEANUP: &str = "herdr-worktree: cleanup";

pub fn hook(machine: Machine<'_>) -> Result<()> {
    let raw = std::env::var("HERDR_PLUGIN_EVENT_JSON").context("missing Herdr event")?;
    let event: Value = serde_json::from_str(&raw)?;
    let data = &event["data"];
    let worktree = &data["worktree"];
    if worktree["is_linked_worktree"] == false {
        return Ok(());
    }
    match data["type"].as_str() {
        Some("worktree_created") => prepare(machine, data, true),
        Some("worktree_opened") if data["already_open"] != true => prepare(machine, data, false),
        Some("worktree_removed") => clean_up(machine, worktree),
        _ => Ok(()),
    }
}

fn notify(machine: Machine<'_>, title: &str, body: &str, sound: &str) -> Result<()> {
    machine.herdr(&[
        "notification",
        "show",
        title,
        "--body",
        body,
        "--sound",
        sound,
    ])?;
    Ok(())
}

/// Prepares a checkout that Herdr created or opened and that hwt has not prepared, as `new`
/// would. While `new` places a checkout it holds the reservation, so this stands aside.
fn prepare(machine: Machine<'_>, data: &Value, created: bool) -> Result<()> {
    let path = target::string(&data["worktree"], "path")?;
    let key = data["worktree"]["branch"].as_str().unwrap_or(path);
    let workspace = target::string(&data["workspace"], "workspace_id")?;
    let reserve = new::reservation(machine, path, key)?;
    let Some(_guard) = Lock::take(machine, &reserve)? else {
        return Ok(());
    };
    let setup = Setup::new(machine, path)?;
    if setup.status()?.state != "unprepared" {
        return Ok(());
    }
    let placement = target::resolve(machine, Some(workspace))?;
    let effective = Effective::load(machine, path)?;
    if created && let Err(error) = note_placement(machine, path, &effective.primary) {
        eprintln!("hwt: could not compare the checkout with hwt.worktreeRoot: {error:#}");
    }
    if let Err(error) = setup.prepare(&placement, &effective, false, false) {
        notify(machine, SETUP, &format!("{error:#}"), "request")?;
        return Err(error);
    }
    Ok(())
}

/// Tells once per repository when Herdr created a checkout outside the directory that
/// `hwt.worktreeRoot` names, so that `new` and Herdr's sidebar put checkouts in two places.
fn note_placement(machine: Machine<'_>, path: &str, primary: &str) -> Result<()> {
    let Some(root) = git::worktree_root(machine, primary)? else {
        return Ok(());
    };
    // Herdr lays checkouts out as <directory>/<repo>/<branch>.
    let directory = path.rsplitn(3, '/').nth(2).unwrap_or(path);
    let key = format!("{:x}", Sha256::digest(primary.as_bytes()));
    let places = machine.shell(
        r#"
set -e
real=$(cd "$1" && pwd -P)
case "$2/" in "$1"/*|"$real"/*) exit 0;; esac
notice=${XDG_STATE_HOME:-"$HOME/.local/state"}/hwt/placement-notices/$4
[ ! -e "$notice" ] || exit 0
mkdir -p "${notice%/*}"
: > "$notice"
home() { case "$1" in "$HOME"/*) printf '~/%s' "${1#"$HOME"/}";; *) printf '%s' "$1";; esac; }
printf '%s\n%s' "$(home "$3")" "$(home "$1")"
"#,
        &[&root, path, directory, &key],
    )?;
    let Some((herdr, hwt)) = places.split_once('\n') else {
        return Ok(());
    };
    notify(
        machine,
        SETUP,
        &format!(
            "Herdr created this checkout in {herdr}, but herdr-worktree is set to use {hwt}. \
             To use one place, set [worktrees] directory in Herdr's config.toml."
        ),
        "none",
    )
}

/// After Herdr removed a checkout that hwt prepared, deletes its branch when origin's
/// default branch holds its changes, as `rm` would, and closes the repository workspaces hwt
/// opened once idle. Herdr keeps branches, so an unmerged branch stays.
fn clean_up(machine: Machine<'_>, worktree: &Value) -> Result<()> {
    let path = target::string(worktree, "path")?;
    let result = match (
        repos::take_checkout(machine, path)?,
        worktree["branch"].as_str(),
    ) {
        (Some(primary), Some(branch)) => clean_up_branch(machine, &primary, branch),
        _ => Ok(()),
    };
    workspaces::close_idle_or_warn(machine, true);
    result
}

fn clean_up_branch(machine: Machine<'_>, primary: &str, branch: &str) -> Result<()> {
    let reserve = new::reservation(machine, primary, branch)?;
    let Some(_guard) = Lock::take(machine, &reserve)? else {
        return Ok(());
    };
    let reference = format!("refs/heads/{branch}");
    let Ok(tip) = git::git(
        machine,
        primary,
        &["rev-parse", "--verify", "--quiet", &reference],
    ) else {
        return Ok(());
    };
    let tip = tip.trim();
    if git::branch_checkout(machine, primary, branch)?.is_some() {
        return Ok(());
    }
    let base = removal::refresh(machine, primary)?;
    let base_name = git::git(
        machine,
        primary,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )?;
    let base_name = base_name.trim();
    if !removal::content_merged(machine, primary, tip, &base)? {
        return notify(
            machine,
            CLEANUP,
            &format!("Kept branch {branch}: not merged into {base_name}."),
            "none",
        );
    }
    git::delete_claim(machine, primary, branch, tip)?;
    notify(
        machine,
        CLEANUP,
        &format!(
            "Deleted branch {branch} (merged into {base_name}).\nRestore: git branch {branch} {}",
            &tip[..7]
        ),
        "none",
    )
}
