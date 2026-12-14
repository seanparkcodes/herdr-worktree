use crate::{
    git,
    machine::{Machine, checked},
    new, repos, retro,
    setup::{Effective, Lock, Setup},
    target,
    trust::{self, Trust},
    workspaces::{self, Closed},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Worktree {
    /// None for an orphan: a checkout hwt prepared whose workspace is no longer open.
    workspace: Option<String>,
    path: String,
}

/// Linked checkouts with an open workspace, then orphans: of every known repository, or with
/// `only` of the repository with that primary checkout.
fn worktrees(machine: Machine<'_>, only: Option<&str>) -> Result<Vec<Worktree>> {
    let open = workspaces::list(machine)?;
    let mut result = open
        .iter()
        .filter(|workspace| workspaces::linked(workspace))
        .map(|workspace| {
            Ok(Worktree {
                workspace: Some(target::string(workspace, "workspace_id")?.into()),
                path: target::string(&workspace["worktree"], "checkout_path")?.into(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    result.extend(
        repos::orphans(machine, &open, only)?
            .into_iter()
            .map(|path| Worktree {
                workspace: None,
                path,
            }),
    );
    Ok(result)
}

fn agents(machine: Machine<'_>) -> Result<Vec<Value>> {
    let mut result = machine.herdr(&["agent", "list"])?;
    match result["agents"].take() {
        Value::Array(agents) => Ok(agents),
        _ => bail!("Herdr did not list agents"),
    }
}

#[derive(Debug, PartialEq)]
struct Head {
    oid: String,
    branch: Option<String>,
}

fn head(machine: Machine<'_>, path: &str) -> Result<Head> {
    let result = machine.shell(
        r#"
set -e
cd "$1"
git rev-parse --verify HEAD
if ref=$(git symbolic-ref --quiet HEAD); then
    printf '%s\n' "$ref"
else
    test "$?" = 1
fi
"#,
        &[path],
    )?;
    let mut lines = result.lines();
    let oid = lines.next().context("missing HEAD oid")?.into();
    let branch = lines
        .next()
        .map(|reference| {
            reference
                .strip_prefix("refs/heads/")
                .map(str::to_owned)
                .context("HEAD does not identify a local branch")
        })
        .transpose()?;
    Ok(Head { oid, branch })
}

#[derive(Debug, Serialize)]
struct Reason {
    code: &'static str,
    detail: String,
}

impl Reason {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

#[derive(Serialize)]
struct Inspection {
    branch: Option<String>,
    state: String,
    merged: bool,
    dirty: bool,
    agent: Vec<Value>,
    reasons: Vec<Reason>,
}

fn inspect(
    machine: Machine<'_>,
    worktree: &Worktree,
    primary: &str,
    head: &Head,
    base: &str,
    known_agents: Option<&[Value]>,
    exempt_pane: Option<&str>,
) -> Result<Inspection> {
    let path = &worktree.path;
    let status = machine.shell_output(
        r#"git -C "$1" status --porcelain=v1 --untracked-files=all --ignore-submodules=none -z"#,
        &[path],
    )?;
    let dirty = !status.stdout.is_empty();
    if !status.status.success() {
        checked(status, "git status")?;
    }
    let branch_ref = head
        .branch
        .as_ref()
        .map(|branch| format!("refs/heads/{branch}"));
    let containing_refs = git::git(
        machine,
        path,
        &[
            "for-each-ref",
            "--contains",
            &head.oid,
            "--format=%(refname)",
            "refs/heads/",
            "refs/remotes/",
        ],
    )?;
    let reachable = containing_refs
        .lines()
        .any(|reference| Some(reference) != branch_ref.as_deref());
    let merged = content_merged(machine, path, &head.oid, base)?;
    let output = machine.shell_output(include_str!("removal-ignored.sh"), &[path, primary])?;
    let ignored = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        checked(output, "ignored file scan")?;
    }
    let at_risk: Vec<_> = ignored.split_terminator('\0').collect();
    let state = Setup::new(machine, path)?.status()?.state;
    let fresh_agents;
    let agents = match known_agents {
        Some(agents) => agents,
        None => {
            fresh_agents = agents(machine)?;
            &fresh_agents
        }
    };
    let inside = |cwd: &Value| {
        cwd.as_str()
            .is_some_and(|cwd| cwd == path || cwd.starts_with(&format!("{path}/")))
    };
    let agent: Vec<_> = agents
        .iter()
        .filter(|agent| match &worktree.workspace {
            Some(workspace) => agent["workspace_id"] == workspace.as_str(),
            // An orphan has no workspace; an agent may still work in it from another one.
            None => inside(&agent["cwd"]) || inside(&agent["foreground_cwd"]),
        })
        // The caller named this agent as the removal target, so removal is meant to end it.
        .filter(|agent| exempt_pane.is_none_or(|pane| agent["pane_id"] != pane))
        .cloned()
        .collect();
    let mut reasons = Vec::new();
    if dirty {
        reasons.push(Reason::new(
            "dirty",
            "uncommitted changes or untracked files",
        ));
    }
    if !reachable && !merged {
        reasons.push(Reason::new("unpushed", "commits are neither preserved by another branch nor content-merged into origin's default branch"));
    }
    if !at_risk.is_empty() {
        reasons.push(Reason::new(
            "ignored",
            format!("ignored files could be lost: {at_risk:?}"),
        ));
    }
    if !agent.is_empty() {
        reasons.push(Reason::new(
            "live_agent",
            "a live agent is in the workspace",
        ));
    }
    if state == "running" {
        reasons.push(Reason::new("setup_running", "setup is still running"));
    }
    Ok(Inspection {
        branch: head.branch.clone(),
        state,
        merged,
        dirty,
        agent,
        reasons,
    })
}

pub fn content_merged(machine: Machine<'_>, path: &str, tip: &str, base: &str) -> Result<bool> {
    let result = machine.shell(include_str!("merged.sh"), &[path, base, tip])?;
    Ok(result == "yes")
}

pub fn refresh(machine: Machine<'_>, primary: &str) -> Result<String> {
    // Prune deleted remote branches before trusting remote-tracking refs.
    git::git(
        machine,
        primary,
        &["fetch", "--all", "--prune", "--no-tags", "--quiet"],
    )?;
    git::fresh_base(machine, primary, None)
}

fn archive_approval(
    machine: Machine<'_>,
    worktree: &Worktree,
    effective: &Effective,
) -> Result<Option<Reason>> {
    if effective.scripts.archive.is_empty() {
        return Ok(None);
    }
    let approval = Trust::new(machine, &effective.primary);
    if approval.contains(machine, &effective.scripts)? {
        return Ok(None);
    }
    Ok(Some(Reason::new(
        "archive_untrusted",
        format!(
            "archive script requires approval: {}",
            trust::command(machine, &worktree.path)
        ),
    )))
}

fn archive(
    machine: Machine<'_>,
    worktree: &Worktree,
    effective: &Effective,
) -> Result<Option<Reason>> {
    if effective.scripts.archive.is_empty() {
        return Ok(None);
    }
    if let Some(reason) = archive_approval(machine, worktree, effective)? {
        return Ok(Some(reason));
    }
    let output = machine.shell_output(
        r#"
set -e
export ORCA_ROOT_PATH=$1 ORCA_WORKTREE_PATH=$2 ORCA_WORKSPACE_NAME=${2##*/}
export HWT_ROOT_PATH=$ORCA_ROOT_PATH HWT_WORKTREE_PATH=$ORCA_WORKTREE_PATH HWT_WORKSPACE_NAME=$ORCA_WORKSPACE_NAME
cd "$ORCA_WORKTREE_PATH"
exec bash -e -c "$3"
"#,
        &[&effective.primary, &worktree.path, &effective.scripts.archive],
    )?;
    if output.status.success() {
        return Ok(None);
    }
    Ok(Some(Reason::new(
        "archive_failed",
        checked(output, "archive script").unwrap_err().to_string(),
    )))
}

#[derive(Serialize)]
struct Removal {
    #[serde(flatten)]
    worktree: Worktree,
    removed: bool,
    reasons: Vec<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    backup: Option<String>,
    /// The branch left in place by --keep-branch, holding commits found nowhere else.
    #[serde(skip_serializing_if = "Option::is_none")]
    kept_branch: Option<String>,
    stopped_processes: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    closed_workspaces: Vec<Closed>,
}

fn remove(
    machine: Machine<'_>,
    worktree: Worktree,
    force: bool,
    sweep: bool,
    keep_branch: bool,
    exempt_pane: Option<&str>,
) -> Result<Removal> {
    let mut result = Removal {
        worktree,
        removed: false,
        reasons: Vec::new(),
        backup: None,
        kept_branch: None,
        stopped_processes: 0,
        closed_workspaces: Vec::new(),
    };
    let worktree = &result.worktree;
    let path = &worktree.path;
    let initial = head(machine, path)?;
    let primary = git::primary(machine, path)?;
    let key = initial.branch.as_deref().unwrap_or(path);
    let lock_path = new::reservation(machine, &primary, key)?;
    let Some(_lock) = Lock::take(machine, &lock_path)? else {
        result.reasons.push(Reason::new(
            "busy",
            "another lifecycle operation is in progress",
        ));
        return Ok(result);
    };
    ensure!(
        initial == head(machine, path)?,
        "HEAD changed while acquiring the removal lock"
    );

    // Without the safety check, --keep-branch keeps the branch whatever it holds.
    let mut branch_needed = force && keep_branch;
    let base = if force {
        None
    } else {
        let base = refresh(machine, &primary)?;
        let mut check = inspect(
            machine,
            worktree,
            &primary,
            &initial,
            &base,
            None,
            exempt_pane,
        )?;
        branch_needed = waive_unpushed(&mut check, keep_branch);
        result.reasons = removal_reasons(check, sweep);
        if !result.reasons.is_empty() {
            return Ok(result);
        }
        Some(base)
    };

    let effective = Effective::load(machine, path)?;
    if let Some(reason) = archive(machine, worktree, &effective)? {
        result.reasons.push(reason);
        if !force {
            return Ok(result);
        }
    }

    ensure!(
        worktrees(machine, Some(&primary))?.contains(worktree),
        "Herdr worktree placement changed during removal"
    );
    let final_head = head(machine, path)?;
    if initial != final_head {
        result.reasons.push(Reason::new(
            "head_changed",
            "branch or HEAD changed during removal",
        ));
        return Ok(result);
    }

    if let Some(base) = base {
        let mut check = inspect(
            machine,
            worktree,
            &primary,
            &final_head,
            &base,
            None,
            exempt_pane,
        )?;
        branch_needed = waive_unpushed(&mut check, keep_branch);
        result.reasons = removal_reasons(check, sweep);
        if !result.reasons.is_empty() {
            return Ok(result);
        }
        if final_head != head(machine, path)? {
            result.reasons.push(Reason::new(
                "head_changed",
                "branch or HEAD changed during the safety check",
            ));
            return Ok(result);
        }
    } else {
        let backup = format!(
            "refs/hwt-backup/{}",
            final_head
                .branch
                .clone()
                .unwrap_or_else(|| format!("detached/{}", final_head.oid))
        );
        // Retain the old backup in the reflog if a branch name is reused.
        git::git(
            machine,
            &primary,
            &["update-ref", "--create-reflog", &backup, &final_head.oid],
        )?;
        result.backup = Some(backup);
    }
    let force_flag = force.then_some("--force");
    // Herdr reports the removal to hwt's own hook. Without the record, the hook leaves the
    // branch to this removal.
    let recorded = repos::take_checkout(machine, path)?;
    let removed = match &worktree.workspace {
        Some(workspace) => {
            let mut args = vec!["worktree", "remove", "--workspace", workspace];
            args.extend(force_flag);
            machine.herdr(&args).map(drop)
        }
        None => {
            let mut args = vec!["worktree", "remove"];
            args.extend(force_flag);
            args.push(path);
            git::git(machine, &primary, &args).map(drop)
        }
    };
    if let Err(error) = removed {
        if let Some(recorded) = recorded {
            let _ = repos::record_checkout(machine, path, &recorded);
        }
        return Err(error);
    }
    result.removed = true;

    let branch_result = match final_head.branch.as_deref() {
        Some(branch) if branch_needed => {
            result.kept_branch = Some(branch.to_string());
            Ok(())
        }
        Some(branch) => git::delete_claim(machine, &primary, branch, &final_head.oid),
        None => Ok(()),
    };
    match machine
        .shell(include_str!("removal-sweep.sh"), &[path])
        .and_then(|count| Ok(count.trim().parse()?))
    {
        Ok(count) => result.stopped_processes = count,
        Err(error) => result
            .reasons
            .push(Reason::new("process_sweep_failed", format!("{error:#}"))),
    }
    if let Err(error) = branch_result {
        result
            .reasons
            .push(Reason::new("branch_kept", format!("{error:#}")));
    }
    Ok(result)
}

/// With --keep-branch, commits found nowhere else stay on the branch, so they do not block
/// removal. Returns whether the branch must be kept for them.
fn waive_unpushed(check: &mut Inspection, keep_branch: bool) -> bool {
    let waived = keep_branch && check.reasons.iter().any(|reason| reason.code == "unpushed");
    if waived {
        check.reasons.retain(|reason| reason.code != "unpushed");
    }
    waived
}

fn removal_reasons(mut check: Inspection, sweep: bool) -> Vec<Reason> {
    if sweep && !check.merged && !check.reasons.iter().any(|reason| reason.code == "unpushed") {
        check.reasons.push(Reason::new(
            "not_merged",
            "worktree is not content-merged into origin's default branch",
        ));
    }
    check.reasons
}

/// How many times each reason code occurs.
fn tally<'a>(codes: impl Iterator<Item = &'a str>) -> Value {
    let mut counts = serde_json::Map::new();
    for code in codes {
        let count = counts.entry(code).or_insert(json!(0));
        *count = json!(count.as_u64().unwrap_or(0) + 1);
    }
    Value::Object(counts)
}

fn print_closed(closed: &[Closed], verb: &str) {
    for closed in closed {
        println!(
            "{verb} repository workspace {} ({})",
            closed.workspace, closed.label
        );
    }
}

fn report_removal(result: &Removal, json_output: bool) -> i32 {
    if json_output {
        println!("{}", json!(result));
    } else {
        if result.removed {
            println!("removed {}", result.worktree.path);
        } else {
            eprintln!("kept {}", result.worktree.path);
        }
        if let Some(backup) = &result.backup {
            println!("backup: {backup}");
        }
        if let Some(branch) = &result.kept_branch {
            println!("kept branch {branch}");
        }
        if result.stopped_processes != 0 {
            println!("stopped {} leftover process(es)", result.stopped_processes);
        }
        print_closed(&result.closed_workspaces, "closed");
        for reason in &result.reasons {
            eprintln!("{}", reason.detail);
        }
    }
    if !result.removed {
        3
    } else if result
        .reasons
        .iter()
        .any(|reason| matches!(reason.code, "branch_kept" | "process_sweep_failed"))
    {
        1
    } else {
        0
    }
}

pub fn rm(
    machine: Machine<'_>,
    input: &str,
    force: bool,
    keep_branch: bool,
    json_output: bool,
) -> Result<i32> {
    let worktree = locate(machine, input)?;
    // A target given as an agent name exempts that agent from the live-agent refusal.
    let named = machine.herdr(&["agent", "get", input]).ok();
    let exempt = named
        .as_ref()
        .filter(|agent| agent["agent"]["name"] == input)
        .and_then(|agent| agent["agent"]["pane_id"].as_str());
    let mut result = remove(machine, worktree, force, false, keep_branch, exempt)?;
    retro::note("worktree", retro::leaf(&result.worktree.path));
    retro::note("removed", result.removed);
    retro::note(
        "kept",
        tally(
            result
                .reasons
                .iter()
                .filter(|_| !result.removed)
                .map(|reason| reason.code),
        ),
    );
    if result.removed {
        result.closed_workspaces = workspaces::close_idle_or_warn(machine, true);
    }
    Ok(report_removal(&result, json_output))
}

/// Resolves `input` like `status`, then as the path or branch of an orphan.
fn locate(machine: Machine<'_>, input: &str) -> Result<Worktree> {
    let error = match target::resolve(machine, Some(input)) {
        Ok(placement) => {
            return Ok(Worktree {
                workspace: Some(placement.workspace),
                path: placement.path,
            });
        }
        Err(error) => error,
    };
    let canonical = if input.contains('/') || input == "." {
        git::checkout(machine, input).ok()
    } else {
        None
    };
    // A path names its repository; a bare branch could be in any of them.
    let only = match &canonical {
        Some(path) => Some(git::primary(machine, path)?),
        None => None,
    };
    let mut matches = Vec::new();
    for worktree in worktrees(machine, only.as_deref())? {
        if worktree.workspace.is_none()
            && (canonical.as_deref() == Some(&worktree.path)
                || head(machine, &worktree.path)
                    .is_ok_and(|head| head.branch.as_deref() == Some(input)))
        {
            matches.push(worktree);
        }
    }
    match matches.len() {
        0 => Err(error),
        1 => Ok(matches.remove(0)),
        _ => bail!("multiple worktrees match {input:?}; use a checkout path"),
    }
}

pub fn list(machine: Machine<'_>, sweep: Option<bool>, json_output: bool) -> Result<i32> {
    let worktrees = worktrees(machine, None)?;
    let agents = agents(machine)?;
    let mut bases = HashMap::new();
    let mut rows = Vec::new();
    let mut exit = 0;
    for worktree in worktrees {
        let inspection = (|| {
            let primary = git::primary(machine, &worktree.path)?;
            let base = bases.entry(primary.clone()).or_insert_with(|| {
                refresh(machine, &primary).map_err(|error| format!("{error:#}"))
            });
            let base = base.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            let head = head(machine, &worktree.path)?;
            let mut check = inspect(
                machine,
                &worktree,
                &primary,
                &head,
                base,
                Some(&agents),
                None,
            )?;
            if sweep.is_some() && check.merged && check.reasons.is_empty() {
                let effective = Effective::load(machine, &worktree.path)?;
                if let Some(reason) = archive_approval(machine, &worktree, &effective)? {
                    check.reasons.push(reason);
                }
            }
            Ok::<_, anyhow::Error>(check)
        })();
        let mut row = json!(&worktree);
        match inspection {
            Ok(check) => {
                if sweep.is_some() {
                    let eligible = check.merged && check.reasons.is_empty();
                    row["eligible"] = json!(eligible);
                    if eligible && sweep == Some(true) {
                        match remove(machine, worktree, false, true, false, None) {
                            Ok(removed) => {
                                if !json_output {
                                    exit = exit.max(report_removal(&removed, false));
                                } else if !removed.removed {
                                    exit = exit.max(3);
                                } else if !removed.reasons.is_empty() {
                                    exit = exit.max(1);
                                }
                                row["removal"] = json!(removed);
                            }
                            Err(error) => {
                                row["error"] = json!(format!("{error:#}"));
                                exit = exit.max(1);
                            }
                        }
                    }
                    row["reasons"] = json!(removal_reasons(check, true));
                } else if let Value::Object(fields) = json!(check) {
                    row.as_object_mut()
                        .expect("worktree is an object")
                        .extend(fields);
                }
            }
            Err(error) => {
                row["error"] = json!(format!("{error:#}"));
                exit = exit.max(1);
            }
        }
        rows.push(row);
    }
    if let Some(apply) = sweep {
        let kept = tally(
            rows.iter()
                .flat_map(|row| row["reasons"].as_array().into_iter().flatten())
                .filter_map(|reason| reason["code"].as_str()),
        );
        let removed = rows
            .iter()
            .filter(|row| row["removal"]["removed"] == true)
            .count();
        retro::note("apply", apply);
        retro::note("removed", removed);
        retro::note("kept", kept);
    }
    // Sweep also closes the repository workspaces hwt opened, once idle. Its JSON
    // output stays a list of worktrees.
    let closed = match sweep {
        Some(apply) => workspaces::close_idle_or_warn(machine, apply),
        None => Vec::new(),
    };
    if json_output {
        println!("{}", json!(rows));
    } else {
        for row in rows {
            let path = row["path"].as_str().unwrap_or_default();
            if let Some(error) = row["error"].as_str() {
                eprintln!("{path}: {error}");
            } else if sweep == Some(false) && row["eligible"] == true {
                println!("would remove {path}");
            } else if sweep.is_none() {
                println!(
                    "{path}\t{}\t{}\tmerged={}\tdirty={}\tagents={}{}",
                    row["branch"].as_str().unwrap_or("(detached)"),
                    row["state"].as_str().unwrap_or_default(),
                    row["merged"],
                    row["dirty"],
                    row["agent"].as_array().map_or(0, Vec::len),
                    if row["workspace"].is_null() {
                        "\tno workspace"
                    } else {
                        ""
                    }
                );
            }
        }
        print_closed(
            &closed,
            if sweep == Some(true) {
                "closed"
            } else {
                "would close"
            },
        );
    }
    Ok(exit)
}
