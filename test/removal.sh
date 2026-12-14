#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
bin=$PWD/target/release/hwt
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
root=$(cd "$root" && pwd -P)
export HWT_TEST_ROOT=$root XDG_STATE_HOME=$root/state
export PATH="$root/bin:$PATH"
mkdir "$root/bin"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo"
repo=$root/repo checkout=$root/checkout
git -C "$repo" config user.name hwt-test
git -C "$repo" config user.email hwt-test@example.invalid
printf '.env\ncache/\nnode_modules/\n' > "$repo/.gitignore"
git -C "$repo" add .
git -C "$repo" commit -qm base
git -C "$repo" push -qu origin main
base=$(git -C "$repo" rev-parse HEAD)

cat > "$root/bin/herdr" <<'MOCK'
#!/usr/bin/env bash
set -euo pipefail
root=$HWT_TEST_ROOT
case "$1 $2" in
  'workspace list')
    printf '{"result":{"workspaces":['
    if [ -d "$root/checkout" ]; then
      printf '{"workspace_id":"w1","worktree":{"checkout_path":"%s","is_linked_worktree":true}}' "$root/checkout"
    fi
    printf ']}}\n'
    ;;
  'pane list') printf '{"result":{"panes":[{"pane_id":"w1:p1"}]}}\n';;
  'agent list')
    if [ -f "$root/agent" ]; then
      printf '{"result":{"agents":[{"workspace_id":"w1","pane_id":"w1:p1","agent":"claude","agent_status":"idle"}]}}\n'
    else
      printf '{"result":{"agents":[]}}\n'
    fi
    ;;
  'agent get')
    if [ "$3" = worker ] && [ -f "$root/agent" ]; then
      printf '{"result":{"agent":{"name":"worker","workspace_id":"w1","pane_id":"w1:p1","agent":"claude"}}}\n'
    else
      exit 1
    fi
    ;;
  'worktree remove')
    shift 4
    git -C "$root/repo" worktree remove "$@" "$root/checkout"
    if [ -f "$root/advance" ]; then
      git -C "$root/repo" update-ref refs/heads/topic "$(cat "$root/advance")"
    fi
    printf '{"result":{}}\n'
    ;;
  *) exit 1;;
esac
MOCK
chmod +x "$root/bin/herdr"

refuses() {
  local code=0 result
  result=$("$bin" rm w1 --json) || code=$?
  if [ "$code" != 3 ] || [[ $result != *"\"$1\""* ]] || [ ! -d "$checkout" ]; then
    printf 'expected refusal %s, got exit %s: %s\n' "$1" "$code" "$result" >&2
    exit 1
  fi
}

add() { git -C "$repo" worktree add -qb topic "$checkout" "${1:-$base}"; }
topic_commit() {
  printf '%s\n' "$1" > "$checkout/topic"
  git -C "$checkout" add topic
  git -C "$checkout" commit -qm "$1"
}
removed() {
  test ! -d "$checkout"
  ! git -C "$repo" show-ref --verify --quiet refs/heads/topic
}

add
touch "$checkout/untracked"
refuses dirty
rm "$checkout/untracked"
printf "# local edit\n" >> "$checkout/.gitignore"
refuses dirty
git -C "$checkout" restore .gitignore
touch "$root/agent"
refuses live_agent
# Naming the agent as the target (horch clean) exempts it, but other checks still apply.
touch "$checkout/untracked"
code=0; result=$("$bin" rm worker --json) || code=$?
if [ "$code" != 3 ] || [[ $result == *'"live_agent"'* ]] || [[ $result != *'"dirty"'* ]]; then
  printf 'expected only dirty for named agent, got exit %s: %s\n' "$code" "$result" >&2
  exit 1
fi
rm "$checkout/untracked" "$root/agent"
printf different > "$checkout/.env"
refuses ignored
ln -s "$checkout/.env" "$repo/.env"
refuses ignored
rm "$repo/.env"
cp "$checkout/.env" "$repo/.env"
mkdir -p "$checkout/cache/nested/node_modules"
touch "$checkout/cache/nested/node_modules/dependency"
touch "$checkout/cache/nested/token"
refuses ignored
rm "$checkout/cache/nested/token"
mkdir "$checkout/node_modules"
touch "$checkout/node_modules/dependency"
"$bin" ls --json | grep -q '"merged":true'
"$bin" sweep --json | grep -q '"eligible":true'
test -d "$checkout"
"$bin" sweep --yes
removed

add
topic_commit squash
tip=$(git -C "$checkout" rev-parse HEAD)
refuses unpushed
git -C "$checkout" push -q origin topic
git -C "$repo" fetch -q origin
git -C "$repo" push -q origin :topic
refuses unpushed
git -C "$repo" merge --squash topic >/dev/null
git -C "$repo" commit -qm "squashed topic"
git -C "$repo" push -q origin main
"$bin" rm w1
removed

# A later main commit changes the same line: the squash commit still holds the change.
printf 'superseded\n' > "$repo/topic"
git -C "$repo" commit -qam "supersede topic"
git -C "$repo" push -q origin main
add "$tip"
"$bin" rm w1
removed

# Main reverting the change keeps it in history, like a reverted merge.
git -C "$repo" revert --no-edit HEAD~1 >/dev/null 2>&1 || {
  git -C "$repo" checkout -q HEAD~2 -- topic 2>/dev/null || git -C "$repo" rm -q topic
  git -C "$repo" commit -qam "revert topic"
}
git -C "$repo" push -q origin main
add "$tip"
"$bin" rm w1
removed

# Work never in main is still protected, and --force keeps a backup.
add
topic_commit never-merged
tip=$(git -C "$checkout" rev-parse HEAD)
refuses unpushed
"$bin" rm w1 --force
test "$(git -C "$repo" rev-parse refs/hwt-backup/topic)" = "$tip"
removed

# --keep-branch removes the checkout and leaves the commits on the branch; other checks still apply.
add
topic_commit kept-on-branch
tip=$(git -C "$checkout" rev-parse HEAD)
touch "$checkout/untracked"
code=0; result=$("$bin" rm w1 --keep-branch --json) || code=$?
if [ "$code" != 3 ] || [[ $result != *'"dirty"'* ]] || [[ $result == *'"unpushed"'* ]] || [ ! -d "$checkout" ]; then
  printf 'expected only dirty with --keep-branch, got exit %s: %s\n' "$code" "$result" >&2
  exit 1
fi
rm "$checkout/untracked"
result=$("$bin" rm w1 --keep-branch)
[[ $result == *"kept branch topic"* ]]
test ! -d "$checkout"
test "$(git -C "$repo" rev-parse refs/heads/topic)" = "$tip"
git -C "$repo" branch -qD topic
# A branch whose commits are on the remote is not needed, so --keep-branch still deletes it.
add
topic_commit pushed-then-kept
git -C "$checkout" push -q origin topic
result=$("$bin" rm w1 --keep-branch)
[[ $result != *"kept branch"* ]]
removed
git -C "$repo" push -q origin :topic

add
topic_commit rebased
git -C "$repo" cherry-pick topic >/dev/null
git -C "$repo" commit --amend -qm "rebased topic"
git -C "$repo" push -q origin main
"$bin" rm w1
removed

add
topic_commit remotely-saved
git -C "$checkout" push -q origin topic
"$bin" sweep --yes
test -d "$checkout"
"$bin" rm w1
removed

add
topic_commit locally-saved
git -C "$repo" branch saved topic
"$bin" rm w1
removed

add
printf 'scripts: {archive: "exit 2"}\n' > "$repo/orca.yaml"
refuses archive_untrusted
"$bin" sweep --json | grep -q '"eligible":false'
"$bin" trust "$checkout" --yes >/dev/null
refuses archive_failed
"$bin" rm w1 --force
removed

add
printf 'scripts: {archive: "touch untracked"}\n' > "$repo/orca.yaml"
"$bin" trust "$checkout" --yes >/dev/null
refuses dirty
rm "$checkout/untracked" "$repo/orca.yaml"
printf '%s\n' "$tip" > "$root/advance"
code=0
"$bin" rm w1 || code=$?
test "$code" = 1
test ! -d "$checkout"
test "$(git -C "$repo" rev-parse refs/heads/topic)" = "$tip"
printf 'removal guards passed\n'
