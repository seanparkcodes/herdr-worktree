#!/usr/bin/env bash
# The repository workspace that Herdr opens for a worktree hwt created closes once idle.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=$PWD/target/release/hwt
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
root=$(cd "$root" && pwd -P)
export HWT_TEST_ROOT=$root XDG_STATE_HOME=$root/state
export PATH="$root/bin:$PATH"
unset HERDR_PANE_ID
mkdir "$root/bin" "$root/ws"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo"
repo=$root/repo
git -C "$repo" config user.name hwt-test
git -C "$repo" config user.email hwt-test@example.invalid
git -C "$repo" commit -q --allow-empty -m base
git -C "$repo" push -qu origin main
git clone -q "$root/origin.git" "$root/other"

# ws <id> <checkout> <linked> <repo> [agent_status] [pane_count] [focused]
cat > "$root/bin/ws" <<'WS'
#!/usr/bin/env bash
printf '{"workspace_id":"%s","label":"%s","agent_status":"%s","pane_count":%s,"focused":%s,"worktree":{"checkout_path":"%s","is_linked_worktree":%s,"repo_key":"%s/.git","repo_root":"%s"}}' \
  "$1" "${2##*/}" "${5:-unknown}" "${6:-1}" "${7:-false}" "$2" "$3" "$4" "$4" > "$HWT_TEST_ROOT/ws/$1"
WS
# Herdr 0.9.5: worktree create opens a workspace for the repository when none is open,
# and worktree remove leaves it open.
cat > "$root/bin/herdr" <<'MOCK'
#!/usr/bin/env bash
set -euo pipefail
root=$HWT_TEST_ROOT
next() { n=$(cat "$root/next" 2>/dev/null || echo 0); echo $((n + 1)) > "$root/next"; echo "w$n"; }
case "$1 $2" in
  'worktree create')
    shift 2
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --cwd) repo=$2; shift 2;;
        --branch) branch=$2; shift 2;;
        *) shift;;
      esac
    done
    path=$root/wt-$branch
    git -C "$repo" worktree add -q "$path" "$branch"
    if ! grep -qs "\"is_linked_worktree\":false,\"repo_key\":\"$repo/.git\"" "$root"/ws/*; then
      ws "$(next)" "$repo" false "$repo"
    fi
    id=$(next)
    ws "$id" "$path" true "$repo"
    printf '{"result":{"root_pane":{"pane_id":"%s:p1"},"workspace":{"workspace_id":"%s"},"worktree":{"path":"%s"}}}\n' "$id" "$id" "$path"
    ;;
  'worktree remove')
    id=$4
    path=$(sed 's/.*"checkout_path":"\([^"]*\)".*/\1/' "$root/ws/$id")
    common=$(git -C "$path" rev-parse --path-format=absolute --git-common-dir)
    if [ "${5:-}" = --force ]; then
      git -C "$common/.." worktree remove --force "$path"
    elif ! git -C "$common/.." worktree remove "$path" 2>/dev/null; then
      printf '{"error":{"code":"dirty_worktree_requires_force"}}\n'
      exit 1
    fi
    rm "$root/ws/$id"
    printf '{"result":{}}\n'
    ;;
  'workspace list')
    printf '{"result":{"workspaces":['
    first=1
    for file in "$root"/ws/*; do
      [ -f "$file" ] || continue
      [ "$first" = 1 ] || printf ,
      first=0
      cat "$file"
    done
    printf ']}}\n'
    ;;
  'workspace close')
    rm "$root/ws/$3"
    echo "$3" >> "$root/closed"
    printf '{"result":{}}\n'
    ;;
  'pane list') printf '{"result":{"panes":[{"pane_id":"%s:p1"}]}}\n' "$4";;
  'agent list') printf '{"result":{"agents":[%s]}}\n' "$(cat "$root/agents" 2>/dev/null)";;
  'agent get') exit 1;;
  *) printf 'unexpected mock Herdr call: %s\n' "$*" >&2; exit 1;;
esac
MOCK
chmod +x "$root/bin/herdr" "$root/bin/ws"

open() { (cd "$root/ws" && ls) | tr '\n' ' '; }
expect() {
  if [ "$(open)" != "$1" ]; then
    printf 'expected open workspaces "%s", got "%s"\n' "$1" "$(open)" >&2
    exit 1
  fi
}

# A first worktree in a repository: Herdr opens w0 for the repository, and rm closes it.
"$bin" new "$repo" first --setup skip --json | grep -q '"workspace":"w1"'
expect 'w0 w1 '
"$bin" rm w1 --json | grep -q '"closed_workspaces":\[{"label":"repo","workspace":"w0"}\]'
expect ''

# A repository workspace that was open before stays open.
ws user "$repo" false "$repo"
"$bin" new "$repo" kept --setup skip
expect 'user w2 '
"$bin" rm w2
"$bin" sweep --yes
expect 'user '
rm "$root/ws/user"

# It stays open while another worktree of the repository is open.
"$bin" new "$repo" one --setup skip
"$bin" new "$repo" two --setup skip
expect 'w3 w4 w5 '
"$bin" rm w4
expect 'w3 w5 '
"$bin" rm w5
expect ''

# It stays open while it has more panes, an agent, or the pane running hwt.
# Sweep closes it once idle, focused or not.
"$bin" new "$repo" busy --setup skip
expect 'w6 w7 '
ws w6 "$repo" false "$repo" unknown 2
"$bin" rm w7
expect 'w6 '
ws w6 "$repo" false "$repo" idle 1
"$bin" sweep --yes
expect 'w6 '
ws w6 "$repo" false "$repo"
HERDR_PANE_ID=w6:p1 "$bin" sweep --yes
expect 'w6 '
ws w6 "$repo" false "$repo" unknown 1 true
HERDR_PANE_ID=w1:p1 "$bin" sweep --yes | grep -q 'closed repository workspace w6'
expect ''

# A recorded ID that now names another repository's workspace is forgotten, not closed.
"$bin" new "$repo" reused --setup skip
expect 'w8 w9 '
git -C "$repo" worktree remove "$root/wt-reused"
rm "$root/ws/w9" "$root/ws/w8"
ws w8 "$root/other" false "$root/other"
"$bin" sweep --yes
expect 'w8 '
ws w8 "$repo" false "$repo"
"$bin" sweep --yes
expect 'w8 '
rm "$root/ws/w8"

# A failed new rolls back the repository workspace it opened.
printf 'scripts: {setup: "true"}\n' > "$repo/orca.yaml"
git -C "$repo" add orca.yaml
git -C "$repo" commit -qm setup
git -C "$repo" push -q origin main
if "$bin" new "$repo" rollback 2> "$root/error"; then
  echo 'untrusted setup should fail' >&2
  exit 1
fi
grep -q 'repository scripts are untrusted' "$root/error"
expect ''
test ! -e "$root/wt-rollback"

# Orphans: a checkout hwt prepared stays in reach after its workspace is closed by hand,
# here together with the repository workspace, so only hwt's own record knows the repository.
closed_by_hand() { rm -f "$root"/ws/*; }
refused() {
  local code=0 result
  result=$("$bin" rm "$1" --json) || code=$?
  if [ "$code" != 3 ] || [[ $result != *"\"$2\""* ]] || [ ! -d "$orphan" ]; then
    printf 'expected refusal %s for %s, got exit %s: %s\n' "$2" "$1" "$code" "$result" >&2
    exit 1
  fi
}
orphan=$root/wt-orphan
"$bin" new "$repo" orphan --setup skip
"$bin" ls > "$root/listed"
test "$(grep -c "^$orphan	" "$root/listed")" = 1
if grep -q 'no workspace' "$root/listed"; then exit 1; fi
closed_by_hand
# A checkout hwt did not prepare is not hwt's to list or remove.
git -C "$repo" worktree add -q "$root/foreign" -b foreign
"$bin" ls > "$root/listed"
test "$(cat "$root/listed")" = "$orphan	orphan	done	merged=true	dirty=false	agents=0	no workspace"
"$bin" ls --json | grep -q '"workspace":null'
if "$bin" rm "$root/foreign" 2> "$root/error"; then exit 1; fi
grep -q 'no Herdr worktree matches' "$root/error"
# The same checks as for a worktree with a workspace.
touch "$orphan/untracked"
refused "$orphan" dirty
rm "$orphan/untracked"
printf 'work\n' > "$orphan/work"
git -C "$orphan" add work
git -C "$orphan" commit -qm unmerged
refused orphan unpushed
git -C "$orphan" reset -q --hard origin/main
git_dir=$(git -C "$orphan" rev-parse --absolute-git-dir)
echo running > "$git_dir/hwt/state"
refused orphan setup_running
echo done > "$git_dir/hwt/state"
# An agent working in the checkout from another workspace still blocks removal.
printf '{"workspace_id":"elsewhere","pane_id":"x:p1","cwd":"%s/sub"}' "$orphan" > "$root/agents"
refused "$orphan" live_agent
rm "$root/agents"
"$bin" rm orphan --json > "$root/result"
grep -q '"removed":true,.*"workspace":null' "$root/result"
test ! -e "$orphan"
if git -C "$repo" show-ref --verify --quiet refs/heads/orphan; then exit 1; fi
# By path, and by sweep.
"$bin" new "$repo" orphan --setup skip
closed_by_hand
"$bin" rm "$orphan/"
test ! -e "$orphan"
"$bin" new "$repo" orphan --setup skip
closed_by_hand
"$bin" sweep | grep -qx "would remove $orphan"
"$bin" sweep --yes
test ! -e "$orphan"
# An open workspace of the repository also leads to its orphans.
"$bin" new "$repo" orphan --setup skip
closed_by_hand
rm -r "$root/state/hwt/repos"
test -z "$("$bin" ls)"
ws user "$repo" false "$repo"
"$bin" ls | grep -q "^$orphan	.*no workspace$"
"$bin" rm orphan
rm "$root/ws/user"

# rm of one checkout stays in its own repository: it runs no git in another registered
# repository or in that repository's checkouts, here an orphan hwt prepared there.
"$bin" new "$root/other" stray --setup skip
rm -f "$root"/ws/*
real_git=$(command -v git)
printf '#!/usr/bin/env bash\nprintf "%%s\\n" "$*" >> "%s/gitlog"\nexec "%s" "$@"\n' "$root" "$real_git" > "$root/bin/git"
chmod +x "$root/bin/git"
id=$("$bin" new "$repo" scoped --setup skip --json | sed 's/.*"workspace":"\([^"]*\)".*/\1/')
: > "$root/gitlog"
"$bin" rm "$id"
"$bin" new "$repo" scoped --setup skip
rm -f "$root"/ws/*
cp "$root/gitlog" "$root/gitlog.id"
"$bin" rm "$root/wt-scoped"
rm "$root/bin/git"
test ! -e "$root/wt-scoped"
if grep -E -- "-C ($root/other|$root/wt-stray)( |$)" "$root/gitlog.id" "$root/gitlog"; then
  echo 'rm ran git in an unrelated repository' >&2
  exit 1
fi
"$bin" rm stray
test ! -e "$root/wt-stray"

test "$("$bin" contract)" = 'horch-backend 3'
printf 'repository workspace checks passed\n'
