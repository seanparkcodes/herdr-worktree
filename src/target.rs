use crate::{git, machine::Machine, workspaces};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, Serialize)]
pub struct Placement {
    pub pane: String,
    pub workspace: String,
    pub path: String,
}

pub fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .with_context(|| format!("Herdr did not report {field}"))
}

pub fn from_response(result: &Value) -> Result<Placement> {
    Ok(Placement {
        pane: string(&result["root_pane"], "pane_id")?.into(),
        workspace: string(&result["workspace"], "workspace_id")?.into(),
        path: string(&result["worktree"], "path")?.into(),
    })
}

fn workspace_placement(machine: Machine<'_>, workspace: &Value) -> Result<Placement> {
    let id = string(workspace, "workspace_id")?;
    let panes = machine.herdr(&["pane", "list", "--workspace", id])?;
    let pane = panes["panes"]
        .as_array()
        .and_then(|panes| panes.first())
        .context("workspace has no panes")?;
    Ok(Placement {
        workspace: id.into(),
        pane: string(pane, "pane_id")?.into(),
        path: string(&workspace["worktree"], "checkout_path")?.into(),
    })
}

pub fn resolve(machine: Machine<'_>, target: Option<&str>) -> Result<Placement> {
    let current;
    let target = if let Some(target) = target {
        target
    } else {
        current = machine.herdr(&["pane", "current"])?;
        string(&current["pane"], "workspace_id")?
    };
    let all = workspaces::list(machine)?;
    let linked = all.iter().filter(|ws| workspaces::linked(ws));
    let canonical = if target.contains('/') || target == "." {
        git::checkout(machine, target).ok()
    } else {
        None
    };
    for ws in linked.clone() {
        if ws["workspace_id"] == target
            || ws["worktree"]["checkout_path"] == target
            || canonical.as_deref() == ws["worktree"]["checkout_path"].as_str()
                && canonical.is_some()
        {
            return workspace_placement(machine, ws);
        }
    }

    // Herdr's agent lookup accepts registered agent names. Verify that its
    // workspace is a linked checkout before returning it.
    if let Ok(agent) = machine.herdr(&["agent", "get", target]) {
        let pane = &agent["agent"];
        if let Some(workspace) = pane["workspace_id"].as_str()
            && let Some(ws) = linked.clone().find(|ws| ws["workspace_id"] == workspace)
        {
            let mut placement = workspace_placement(machine, ws)?;
            placement.pane = string(pane, "pane_id")?.into();
            return Ok(placement);
        }
    }
    let mut matches = Vec::new();
    for ws in linked {
        let path = string(&ws["worktree"], "checkout_path")?;
        if git::git(
            machine,
            path,
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
        )
        .is_ok_and(|branch| branch.trim_end() == target)
        {
            matches.push(ws);
        }
    }
    match matches.as_slice() {
        [workspace] => workspace_placement(machine, workspace),
        [] => bail!("no Herdr worktree matches {target:?}"),
        _ => bail!("multiple Herdr worktrees match {target:?}; use a workspace ID or path"),
    }
}

pub fn workspace_for_path(machine: Machine<'_>, path: &str) -> Result<Option<Placement>> {
    workspaces::list(machine)?
        .iter()
        .find(|workspace| workspace["worktree"]["checkout_path"] == path)
        .map(|workspace| workspace_placement(machine, workspace))
        .transpose()
}
