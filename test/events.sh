#!/usr/bin/env bash
# Herdr's own worktree actions (sidebar New worktree, Open worktree..., Delete worktree
# checkout...) reach hwt as plugin events: hwt prepares what Herdr created or opened, and
# cleans up after what Herdr removed.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=$PWD/target/release/hwt
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
root=$(cd "$root" && pwd -P)
export HWT_TEST_ROOT=$root XDG_STATE_HOME=$root/state HOME=$root/home
export PATH="$root/bin:$PATH"
unset HERDR_PANE_ID
mkdir -p "$root/bin" "$root/ws" "$root/home" "$root/herdr-trees" "$root/home/trees"
git config --global user.name hwt-test
git config --global user.email hwt-test@example.invalid
git config --global init.defaultBranch main
git init -q --bare "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
repo=$root/repo
cat > "$repo/orca.yaml" <<'YAML'
scripts:
  setup: printf 'ran\n' > .setup-ran
YAML
printf '.setup-ran\n' > "$repo/.gitignore"
git -C "$repo" add orca.yaml .gitignore
git -C "$repo" commit -qm base
git -C "$repo" push -qu origin main

# Herdr 0.9.5, as far as the hook uses it. Notifications go to $root/notes, one per line as
# title|body|sound.
cat > "$root/bin/herdr" <<'MOCK'
#!/usr/bin/env bash
set -euo pipefail
root=$HWT_TEST_ROOT
case "$1 $2" in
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
  'pane list') printf '{"result":{"panes":[{"pane_id":"%s:p1"}]}}\n' "$4";;
  'pane split') printf '{"result":{"pane":{"pane_id":"split:p2"}}}\n';;
  'pane rename'|'pane close') printf '{"result":{}}\n';;
  'pane run') bash -c "$4" >/dev/null 2>&1; printf '{"result":{}}\n';;
  'notification show')
    body=$(printf '%s' "$5" | tr '\n' '~')
    printf '%s|%s|%s\n' "$3" "$body" "$7" >> "$root/notes"
    printf '{"result":{}}\n'
    ;;
  'workspace close') rm -f "$root/ws/$3"; printf '{"result":{}}\n';;
  'worktree remove')
    id=$4
    path=$(sed 's/.*"checkout_path":"\([^"]*\)".*/\1/' "$root/ws/$id")
    branch=$(git -C "$path" symbolic-ref --short HEAD)
    git -C "$root/repo" worktree remove "$path"
    rm "$root/ws/$id"
    # Herdr runs the plugin's hook for the removal it reports, on its own time: the test
    # delivers it after hwt rm has finished.
    printf '{"data":{"type":"worktree_removed","workspace_id":"%s","forced":false,"worktree":{"path":"%s","branch":"%s","is_linked_worktree":true}}}' "$id" "$path" "$branch" > "$root/pending-event"
    printf '{"result":{}}\n'
    ;;
  'agent list') printf '{"result":{"agents":[]}}\n';;
  'agent get') exit 1;;
  *) printf 'unexpected mock Herdr call: %s\n' "$*" >&2; exit 1;;
esac
MOCK
chmod +x "$root/bin/herdr"

# open <id> <path>: a linked workspace for the checkout at <path>.
open() {
  printf '{"workspace_id":"%s","label":"x","agent_status":"unknown","pane_count":1,"worktree":{"checkout_path":"%s","is_linked_worktree":true,"repo_key":"%s/.git","repo_root":"%s"}}' \
    "$1" "$2" "$repo" "$repo" > "$root/ws/$1"
}
# event <type> <id> <path> <branch> [already_open]
event() {
  HERDR_PLUGIN_EVENT_JSON=$(printf '{"data":{"type":"%s","workspace_id":"%s","workspace":{"workspace_id":"%s"},"already_open":%s,"forced":false,"worktree":{"path":"%s","branch":"%s","is_linked_worktree":true}}}' \
    "$1" "$2" "$2" "${5:-false}" "$3" "$4") "$bin" _hook
}
# herdr_create <id> <branch>: what the sidebar's New worktree does, in Herdr's directory.
herdr_create() {
  local path=$root/herdr-trees/repo/$2
  git -C "$repo" worktree add -q -b "$2" "$path" origin/main
  open "$1" "$path"
  event worktree_created "$1" "$path" "$2"
}
# herdr_delete <id> <branch>: what Delete worktree checkout... does. The branch stays.
herdr_delete() {
  local path=$root/herdr-trees/repo/$2
  git -C "$repo" worktree remove --force "$path"
  rm -f "$root/ws/$1"
  event worktree_removed "$1" "$path" "$2"
}
notes() { cat "$root/notes" 2>/dev/null || true; }
expect_notes() {
  if [ "$(notes | wc -l | tr -d ' ')" != "$1" ]; then
    printf 'expected %s notifications, got:\n%s\n' "$1" "$(notes)" >&2
    exit 1
  fi
}

# Untrusted setup scripts: the hook fails and asks for approval, with a sound.
! herdr_create w1 untrusted 2>/dev/null
expect_notes 1
notes | grep -q '^herdr-worktree: setup|repository scripts are untrusted.*hwt trust.*|request$'
herdr_delete w1 untrusted
rm "$root/notes"
"$bin" trust "$repo" --yes >/dev/null

# Created by Herdr: prepared, and setup ran.
herdr_create w2 merged
test -f "$root/herdr-trees/repo/merged/.setup-ran"
expect_notes 0

# With hwt.worktreeRoot elsewhere, Herdr's place is reported once per repository.
git -C "$repo" config hwt.worktreeRoot '~/trees'
herdr_create w3 elsewhere
expect_notes 1
notes | grep -qF "herdr-worktree: setup|Herdr created this checkout in $root/herdr-trees, but herdr-worktree is set to use ~/trees. To use one place, set [worktrees] directory in Herdr's config.toml.|none"
herdr_create w4 again
expect_notes 1
# Inside the root: nothing to report.
rm -r "$XDG_STATE_HOME/hwt/placement-notices"
mkdir -p "$HOME/trees/repo"
git -C "$repo" worktree add -q -b inside "$HOME/trees/repo/inside" origin/main
open w5 "$HOME/trees/repo/inside"
event worktree_created w5 "$HOME/trees/repo/inside" inside
expect_notes 1
git -C "$repo" config --unset hwt.worktreeRoot
rm "$root/notes"

# Opened by Herdr: a checkout another tool made is prepared; one already open is left alone.
git -C "$repo" worktree add -q -b other "$root/other" origin/main
open w6 "$root/other"
event worktree_opened w6 "$root/other" other true
test ! -e "$root/other/.setup-ran"
event worktree_opened w6 "$root/other" other
test -f "$root/other/.setup-ran"
"$bin" status w6 --json | grep -q '"state":"done"'

# Deleted by Herdr: a merged branch goes, with a way back.
tip=$(git -C "$repo" rev-parse merged)
herdr_delete w2 merged
! git -C "$repo" rev-parse --verify --quiet refs/heads/merged >/dev/null
notes | grep -qF "herdr-worktree: cleanup|Deleted branch merged (merged into origin/main).~Restore: git branch merged ${tip:0:7}|none"
rm "$root/notes"

# An unmerged branch stays, and the notification says so.
printf 'work\n' > "$root/herdr-trees/repo/elsewhere/work"
git -C "$root/herdr-trees/repo/elsewhere" add work
git -C "$root/herdr-trees/repo/elsewhere" commit -qm work
herdr_delete w3 elsewhere
git -C "$repo" rev-parse --verify --quiet refs/heads/elsewhere >/dev/null
notes | grep -qF "herdr-worktree: cleanup|Kept branch elsewhere: not merged into origin/main.|none"
rm "$root/notes"

# A checkout hwt did not prepare: Herdr's removal is left as it is.
git -C "$repo" worktree add -q -b foreign "$root/foreign" origin/main
git -C "$repo" worktree remove "$root/foreign"
event worktree_removed w9 "$root/foreign" foreign
git -C "$repo" rev-parse --verify --quiet refs/heads/foreign >/dev/null
expect_notes 0

# hwt rm handles its own removal: the event Herdr sends for it changes nothing more, so an
# unmerged branch that --keep-branch keeps brings no notification.
herdr_create w7 by-rm
checkout=$root/herdr-trees/repo/by-rm
rm "$checkout/.setup-ran"
printf 'unmerged\n' > "$checkout/unmerged"
git -C "$checkout" add unmerged
git -C "$checkout" commit -qm unmerged
"$bin" rm w7 --keep-branch >/dev/null
HERDR_PLUGIN_EVENT_JSON=$(cat "$root/pending-event") "$bin" _hook
test ! -e "$checkout"
git -C "$repo" rev-parse --verify --quiet refs/heads/by-rm >/dev/null
expect_notes 0
echo "events ok"
