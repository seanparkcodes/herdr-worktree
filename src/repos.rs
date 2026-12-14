//! Repositories where hwt prepared checkouts, so that a checkout stays in reach after its
//! workspace closes. Herdr forgets a closed workspace, and hwt closes the repository
//! workspace it opened once idle, so open workspaces alone can lose sight of a repository.

use crate::machine::Machine;
use anyhow::Result;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Records `primary` in the registry on the target machine.
pub fn remember(machine: Machine<'_>, primary: &str) -> Result<()> {
    let key = format!("{:x}", Sha256::digest(primary.as_bytes()));
    machine.shell(
        r#"set -e
umask 077
registry=${XDG_STATE_HOME:-"$HOME/.local/state"}/hwt/repos
mkdir -p "$registry"
printf '%s' "$2" > "$registry/.$1.$$"
mv -f "$registry/.$1.$$" "$registry/$1""#,
        &[&key, primary],
    )?;
    Ok(())
}

/// Checkouts that hwt prepared in a known repository and that no workspace in `open` shows.
/// With `only`, the primary checkout of one repository, looks in that repository alone.
pub fn orphans(machine: Machine<'_>, open: &[Value], only: Option<&str>) -> Result<Vec<String>> {
    let field = |key| {
        open.iter()
            .filter_map(move |workspace| workspace["worktree"][key].as_str())
    };
    let repos: Vec<_> = match only {
        Some(primary) => vec![primary],
        None => field("repo_root").collect(),
    };
    let registry = if only.is_some() { "skip" } else { "read" };
    let count = repos.len().to_string();
    let mut args = vec![registry, count.as_str()];
    args.extend(repos);
    args.extend(field("checkout_path"));
    let listing = machine.shell(include_str!("orphans.sh"), &args)?;
    Ok(listing.split_terminator('\0').map(str::to_owned).collect())
}

const CHECKOUTS: &str = r#"registry=${XDG_STATE_HOME:-"$HOME/.local/state"}/hwt/checkouts"#;

fn checkout_key(path: &str) -> String {
    format!("{:x}", Sha256::digest(path.as_bytes()))
}

/// Records that hwt prepared the checkout at `path`, of the repository with primary checkout
/// `primary`. Git deletes the checkout's metadata with the checkout, so this record is what
/// tells a removal that Herdr reports afterwards which repository the branch belongs to.
pub fn record_checkout(machine: Machine<'_>, path: &str, primary: &str) -> Result<()> {
    machine.shell(
        &format!(
            r#"set -e
umask 077
{CHECKOUTS}
mkdir -p "$registry"
printf '%s' "$2" > "$registry/.$1.$$"
mv -f "$registry/.$1.$$" "$registry/$1""#
        ),
        &[&checkout_key(path), primary],
    )?;
    Ok(())
}

/// Takes the record of the checkout at `path`: its primary checkout, when hwt prepared it.
pub fn take_checkout(machine: Machine<'_>, path: &str) -> Result<Option<String>> {
    let primary = machine.shell(
        &format!(
            r#"{CHECKOUTS}
file=$registry/$1
[ -f "$file" ] || exit 0
cat "$file"
rm -f "$file""#
        ),
        &[&checkout_key(path)],
    )?;
    Ok((!primary.is_empty()).then_some(primary))
}
