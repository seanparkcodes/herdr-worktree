//! Repository workspaces that Herdr opens on its own.
//!
//! `herdr worktree create` opens a workspace for the source repository when none is open, so
//! that worktree workspaces group under it, and `herdr worktree remove` leaves it open. hwt
//! records each one its own `new` caused, in a registry on the target machine, and closes it
//! once it is idle. A repository workspace that was already open is never recorded.

use crate::machine::Machine;
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;

const REGISTRY: &str = r#"registry=${XDG_STATE_HOME:-"$HOME/.local/state"}/hwt/repo-workspaces"#;

#[derive(Serialize)]
pub struct Closed {
    pub workspace: String,
    pub label: String,
}

pub fn list(machine: Machine<'_>) -> Result<Vec<Value>> {
    let mut result = machine.herdr(&["workspace", "list"])?;
    match result["workspaces"].take() {
        Value::Array(workspaces) => Ok(workspaces),
        _ => bail!("Herdr did not list workspaces"),
    }
}

fn id(workspace: &Value) -> &str {
    workspace["workspace_id"].as_str().unwrap_or_default()
}

fn repo_key(workspace: &Value) -> Option<&str> {
    workspace["worktree"]["repo_key"].as_str()
}

pub fn linked(workspace: &Value) -> bool {
    workspace["worktree"]["is_linked_worktree"] == true
}

/// IDs of the workspaces open now, to compare after Herdr places a worktree.
pub fn snapshot(machine: Machine<'_>) -> Result<Vec<String>> {
    Ok(list(machine)?.iter().map(|w| id(w).into()).collect())
}

/// Records a repository workspace that appeared with the placed worktree workspace.
pub fn adopt(machine: Machine<'_>, before: &[String], placed: &str) -> Result<()> {
    let now = list(machine)?;
    let Some(key) = now.iter().find(|w| id(w) == placed).and_then(repo_key) else {
        return Ok(());
    };
    for workspace in &now {
        let id = id(workspace);
        if id != placed
            && !linked(workspace)
            && repo_key(workspace) == Some(key)
            && !before.iter().any(|seen| seen == id)
        {
            // The ID becomes a file name.
            ensure!(
                !id.is_empty()
                    && id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_:".contains(c)),
                "unexpected Herdr workspace ID {id:?}"
            );
            machine.shell(
                &format!(
                    r#"set -e
umask 077
{REGISTRY}
mkdir -p "$registry"
printf '%s\n' "$2" > "$registry/.$1.$$"
mv -f "$registry/.$1.$$" "$registry/$1""#
                ),
                &[id, key],
            )?;
        }
    }
    Ok(())
}

fn forget(machine: Machine<'_>, id: &str) -> Result<()> {
    machine.shell(&format!(r#"{REGISTRY}; rm -f "$registry/$1""#), &[id])?;
    Ok(())
}

/// Closes recorded repository workspaces that are idle: no linked worktree of the
/// repository open, no agent, and one pane. Forgets records whose workspace is gone or now
/// belongs to something else. With `apply` false, only reports. The workspace holding the
/// pane that runs hwt stays open and recorded, so a later run from elsewhere closes it.
pub fn close_idle(machine: Machine<'_>, apply: bool) -> Result<Vec<Closed>> {
    let records = machine.shell(
        &format!(
            r#"{REGISTRY}
for file in "$registry"/*; do
  [ -f "$file" ] && printf '%s\t%s\n' "${{file##*/}}" "$(cat "$file")"
done
true"#
        ),
        &[],
    )?;
    let mut closed = Vec::new();
    if records.is_empty() {
        return Ok(closed);
    }
    let caller = std::env::var("HERDR_PANE_ID")
        .ok()
        .filter(|_| machine.label.is_none());
    let caller = caller
        .as_deref()
        .and_then(|pane| pane.split_once(':'))
        .map(|(id, _)| id);
    let all = list(machine)?;
    for record in records.lines() {
        let (recorded, key) = record.split_once('\t').context("malformed record")?;
        let Some(workspace) = all
            .iter()
            .find(|w| id(w) == recorded && !linked(w) && repo_key(w) == Some(key))
        else {
            if apply {
                forget(machine, recorded)?;
            }
            continue;
        };
        let worktree_open = all.iter().any(|w| linked(w) && repo_key(w) == Some(key));
        let idle = workspace["agent_status"] == "unknown" && workspace["pane_count"] == 1;
        if worktree_open || !idle || caller == Some(recorded) {
            continue;
        }
        if apply {
            if let Err(error) = machine.herdr(&["workspace", "close", recorded]) {
                eprintln!("hwt: could not close repository workspace {recorded}: {error:#}");
                continue;
            }
            forget(machine, recorded)?;
        }
        closed.push(Closed {
            workspace: recorded.into(),
            label: workspace["label"].as_str().unwrap_or_default().into(),
        });
    }
    Ok(closed)
}

/// Like `close_idle`, but a failure is a warning: the worktree operation already succeeded.
pub fn close_idle_or_warn(machine: Machine<'_>, apply: bool) -> Vec<Closed> {
    close_idle(machine, apply).unwrap_or_else(|error| {
        eprintln!("hwt: could not close idle repository workspaces: {error:#}");
        Vec::new()
    })
}
