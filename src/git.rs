use crate::machine::Machine;
use anyhow::{Context, Result, bail};

pub fn git(machine: Machine<'_>, repo: &str, args: &[&str]) -> Result<String> {
    let mut arguments = vec![repo];
    arguments.extend_from_slice(args);
    machine.shell(r#"repo=$1; shift; git -C "$repo" "$@""#, &arguments)
}

pub fn checkout(machine: Machine<'_>, path: &str) -> Result<String> {
    if machine.label.is_some() && !path.starts_with('/') && !path.starts_with("~/") && path != "~" {
        bail!("a remote repository path must be absolute or start with ~");
    }
    Ok(machine
        .shell(
            r#"
set -e
path=$1
case "$path" in '~') path=$HOME;; '~/'*) path=$HOME/${path:2};; esac
root=$(git -C "$path" rev-parse --show-toplevel)
cd "$root"
pwd -P
"#,
            &[path],
        )?
        .trim_end_matches('\n')
        .into())
}

pub fn primary(machine: Machine<'_>, repo: &str) -> Result<String> {
    let listing = git(machine, repo, &["worktree", "list", "--porcelain", "-z"])?;
    Ok(listing
        .split('\0')
        .next()
        .and_then(|line| line.strip_prefix("worktree "))
        .context("Git did not report a primary checkout")?
        .into())
}

pub fn git_dir(machine: Machine<'_>, path: &str) -> Result<String> {
    Ok(git(machine, path, &["rev-parse", "--absolute-git-dir"])?
        .trim_end_matches('\n')
        .into())
}

pub fn fresh_base(machine: Machine<'_>, repo: &str, base: Option<&str>) -> Result<String> {
    let output = machine.shell(r#"
set -e
cd "$1"
symref=$(git ls-remote --symref origin HEAD)
default=$(printf '%s\n' "$symref" | awk '$1 == "ref:" && $3 == "HEAD" {print $2; exit}')
case "$default" in refs/heads/*) ;; *) echo "could not read origin's default branch" >&2; exit 1;; esac
base=${2:-origin/${default#refs/heads/}}
git fetch -q --no-tags origin "+$default:refs/remotes/origin/${default#refs/heads/}"
git remote set-head origin --auto >/dev/null
case "$base" in
  origin/HEAD|refs/remotes/origin/HEAD)
    base=refs/remotes/origin/HEAD
    ;;
  origin/*|refs/remotes/origin/*)
    branch=${base#refs/remotes/}
    branch=${branch#origin/}
    base=refs/remotes/origin/$branch
    if [ "refs/heads/$branch" != "$default" ]; then
      git check-ref-format "refs/heads/$branch"
      git fetch -q --no-tags origin "+refs/heads/$branch:$base"
    fi
    ;;
esac
git rev-parse --verify --end-of-options "$base^{commit}"
"#, &[repo, base.unwrap_or_default()])?;
    Ok(output.trim().into())
}

pub fn claim(machine: Machine<'_>, repo: &str, branch: &str, oid: &str) -> Result<bool> {
    if branch.starts_with('-') {
        bail!("invalid branch: {branch}");
    }
    let output = machine.shell(
        r#"
set -e
cd "$1"
ref=refs/heads/$2
git check-ref-format "$ref"
if git show-ref --verify --quiet "$ref"; then exit 0; fi
if error=$(git update-ref "$ref" "$3" "" 2>&1); then
  printf 'created\n'
elif ! git show-ref --verify --quiet "$ref"; then
  printf '%s\n' "$error" >&2
  exit 1
fi
"#,
        &[repo, branch, oid],
    )?;
    Ok(output.trim() == "created")
}

pub fn branch_checkout(machine: Machine<'_>, repo: &str, branch: &str) -> Result<Option<String>> {
    let listing = git(machine, repo, &["worktree", "list", "--porcelain", "-z"])?;
    let reference = format!("branch refs/heads/{branch}");
    Ok(listing.split("\0\0").find_map(|entry| {
        let path = entry.strip_prefix("worktree ")?.split('\0').next()?;
        entry
            .split('\0')
            .any(|line| line == reference)
            .then(|| path.into())
    }))
}

pub fn delete_claim(machine: Machine<'_>, repo: &str, branch: &str, oid: &str) -> Result<()> {
    if branch_checkout(machine, repo, branch)?.is_some() {
        bail!("kept branch {branch}: still checked out");
    }
    git(
        machine,
        repo,
        &["update-ref", "-d", &format!("refs/heads/{branch}"), oid],
    )?;
    Ok(())
}

/// The directory that `git config hwt.worktreeRoot` names for this repository, read with its
/// includes so a conditional include can scope it. None when unset or empty: Herdr then
/// chooses the place.
pub fn worktree_root(machine: Machine<'_>, repo: &str) -> Result<Option<String>> {
    let root = machine.shell(
        r#"
set -e
cd "$1"
root=$(git config --type=path --default '' --get hwt.worktreeRoot)
[ -n "$root" ] || exit 0
case "$root" in
  /*) ;;
  *) echo "hwt.worktreeRoot must be an absolute path or start with ~/: $root" >&2; exit 1;;
esac
if [ ! -d "$root" ]; then
  echo "hwt.worktreeRoot names a directory that does not exist: $root (create it, or fix the setting)" >&2
  exit 1
fi
printf '%s' "${root%/}"
"#,
        &[repo],
    )?;
    Ok((!root.is_empty()).then_some(root))
}

/// `<root>/<repo name>/<branch with / as ->`, the layout Herdr uses in its own directory,
/// with `-2`, `-3`, … added while the name is taken.
pub fn free_checkout_path(
    machine: Machine<'_>,
    root: &str,
    repo: &str,
    branch: &str,
) -> Result<String> {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let base = format!("{root}/{name}/{}", branch.replace('/', "-"));
    machine.shell(
        r#"
path=$1
n=2
while [ -e "$path" ] || [ -L "$path" ]; do path=$1-$n; n=$((n + 1)); done
printf '%s' "$path"
"#,
        &[&base],
    )
}

pub fn common_dir(machine: Machine<'_>, path: &str) -> Result<String> {
    Ok(git(
        machine,
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?
    .trim_end_matches('\n')
    .into())
}

pub fn unset_upstream(machine: Machine<'_>, repo: &str, branch: &str) -> Result<()> {
    machine.shell(
        r#"
set -e
cd "$1"
for suffix in remote merge; do
    key=branch.$2.$suffix
    if git config --local --get "$key" >/dev/null; then
        git config --local --unset-all "$key"
    fi
done
"#,
        &[repo, branch],
    )?;
    Ok(())
}
