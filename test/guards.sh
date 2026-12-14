#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
bin=$PWD/target/release/hwt
fixture_script=$PWD/test/fixture.sh
root=$(mktemp -d)
root=$(cd "$root" && pwd -P)
trap 'if [ -n "${owner:-}" ]; then kill "$owner" 2>/dev/null || true; fi; command rm -r -- "$root"' EXIT
export HWT_TEST_ROOT="$root"
export XDG_STATE_HOME="$root/state"
mkdir "$root/bin"
export PATH="$root/bin:$PATH"
"$fixture_script" "$root"
repo=$root/repo
origin=$root/origin.git
worktree=$root/checkout
cat > "$root/bin/herdr" <<'MOCK'
#!/usr/bin/env bash
set -euo pipefail
root=$HWT_TEST_ROOT
worktree=$root/checkout
printf '%s\n' "$*" >> "$root/calls"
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
    case "${HWT_TEST_HERDR_FAIL:-}" in
      create) exit 1;;
      advance)
        oid=$(git -C "$repo" rev-parse "$branch")
        tree=$(git -C "$repo" rev-parse "$oid^{tree}")
        advanced=$(git -C "$repo" commit-tree "$tree" -p "$oid" -m advanced)
        git -C "$repo" update-ref "refs/heads/$branch" "$advanced" "$oid"
        exit 1
        ;;
    esac
    git -C "$repo" worktree add -q "$worktree" "$branch"
    printf '{"result":{"root_pane":{"pane_id":"w1:p1"},"workspace":{"workspace_id":"w1"},"worktree":{"path":"%s"}}}\n' "$worktree"
    ;;
  'worktree remove')
    if [[ " $* " == *' --force '* ]]; then
      git -C "$root/repo" worktree remove --force "$worktree"
    elif ! git -C "$root/repo" worktree remove "$worktree" 2>/dev/null; then
      printf '{"error":{"code":"dirty_worktree_requires_force"}}\n'
      exit 1
    fi
    printf '{"result":{}}\n'
    ;;
  'pane split') printf '{"result":{"pane":{"pane_id":"w1:p2"}}}\n';;
  'pane rename'|'pane close') printf '{"result":{}}\n';;
  'pane run')
    if [ "$3" = w1:p1 ]; then
      # The workspace's own pane: an --env export, run as its shell would.
      [ "${HWT_TEST_ENV:-}" = ignore ] ||
        bash -c "$4"'; printf "%s\0" "$HWT_A" "$HWT_B"' > "$root/pane-env"
      printf '{"result":{}}\n'
      exit
    fi
    case "${HWT_TEST_SETUP:-}" in
      pending) ;;
      delayed) (sleep 1; bash -c "$4") </dev/null >"$root/runner.log" 2>&1 & ;;
      *) bash -c "$4" >&2 ;;
    esac
    printf '{"result":{}}\n'
    ;;
  'workspace list')
    printf '{"result":{"workspaces":[{"workspace_id":"w1","worktree":{"checkout_path":"%s","is_linked_worktree":true}}]}}\n' "$worktree"
    ;;
  'pane list') printf '{"result":{"panes":[{"pane_id":"w1:p1","agent_status":"%s"}]}}\n' "${HWT_TEST_PANE_AGENT:-unknown}";;
  'agent start')
    printf '%s\0' "$@" > "$root/agent-argv"
    printf '{"error":{"code":"agent_not_ready","message":"blocked on startup"}}\n' >&2
    exit 1
    ;;
  'agent get') exit 1;;
  *) printf 'unexpected mock Herdr call: %s\n' "$*" >&2; exit 1;;
esac
MOCK
chmod +x "$root/bin/herdr"

test "$("$bin" contract)" = 'horch-backend 3'
# A reader that is gone ends hwt quietly, not with a panic.
closed=$({ sh -c 'sleep 0.3; exec "$0" contract' "$bin" | true; } 2>&1 || true)
test -z "$closed"
test "$("$bin" --version)" = "hwt $(sed -n 's/^version = "\(.*\)"$/\1/p' herdr-plugin.toml)"
"$bin" trust "$repo" --yes --json > "$root/approved"
"$bin" trust --list --json | grep -q '"hash":'
"$bin" new "$repo" core-copy --json | grep -q '"workspace":"w1"'
"$bin" status core-copy --wait --json | grep -q 'setup ran for checkout'
cmp "$repo/.secret" "$worktree/.secret"
cmp "$repo/private/file" "$worktree/private/file"
test -L "$worktree/private/link"
test -L "$worktree/.cache"
# .gitignore says `.cache/`, which misses a link: hwt excludes it so the checkout stays clean.
test -z "$(git -C "$worktree" status --porcelain --untracked-files=all -- .cache)"
grep -qx '/.cache' "$repo/.git/info/exclude"
test ! -L "$worktree/.secret"
printf 'independent\n' > "$worktree/private/file"
grep -qx private "$repo/private/file"
git -C "$repo" worktree remove --force "$worktree"
grep -q -- '--label repo:core-copy ' "$root/calls"
# Without hwt.worktreeRoot, Herdr chooses where the checkout goes.
if grep -qF -- '--path' "$root/calls"; then exit 1; fi

# hwt.worktreeRoot puts the checkout at <root>/<repo>/<branch with / as ->, after any taken name.
mkdir -p "$root/home/trees/repo/feat-root"
git -C "$repo" config hwt.worktreeRoot '~/trees/'
: > "$root/calls"
HOME=$root/home "$bin" new "$repo" feat/root --setup skip
grep -qF -- "--path $root/home/trees/repo/feat-root-2 " "$root/calls"
git -C "$repo" worktree remove --force "$worktree"
# An empty value turns it off again, as for one repository under a global setting.
git -C "$repo" config hwt.worktreeRoot ''
: > "$root/calls"
"$bin" new "$repo" root-off --setup skip
if grep -qF -- '--path' "$root/calls"; then exit 1; fi
git -C "$repo" worktree remove --force "$worktree"
# A relative or missing root fails before the branch exists.
for bad in trees "$root/missing"; do
  git -C "$repo" config hwt.worktreeRoot "$bad"
  if "$bin" new "$repo" root-bad --setup skip 2> "$root/error"; then exit 1; fi
  grep -q 'hwt.worktreeRoot' "$root/error"
  if git -C "$repo" show-ref --verify --quiet refs/heads/root-bad; then exit 1; fi
done
git -C "$repo" config --unset hwt.worktreeRoot

# --env reaches the pane's shell before the agent starts, on both startup policies, without
# its values in what the pane is sent. --label names the workspace. Arguments after a lone
# -- reach the agent unchanged, one each and unevaluated.
value_a="it's \"quoted\" \$HOME
and on two lines"
printf '%s\0%s\0' "$value_a" plain > "$root/expected-env"
agent_arg="it's \"two words\" \$(touch $root/evaluated)"
env_start() {
  : > "$root/calls"
  rm -f "$root/pane-env"
  local branch=$1
  shift
  "$bin" new "$repo" "$branch" --agent codex --name "$branch" --label "team · $branch" \
    --env "HWT_A=$value_a" --env HWT_B=plain "$@" -- --model gpt-test "$agent_arg"
  cmp "$root/expected-env" "$root/pane-env"
  printf '%s\0' agent start "$branch" --kind codex --pane w1:p1 -- --model gpt-test "$agent_arg" |
    cmp - "$root/agent-argv"
  test ! -e "$root/evaluated"
  grep -q -- "--label team · $branch " "$root/calls"
  if grep -q 'quoted' "$root/calls"; then exit 1; fi
  grep -n '' "$root/calls" | grep -E 'pane run w1:p1|agent start' > "$root/order"
  grep -q 'pane run w1:p1' <(head -1 "$root/order")
  grep -q 'agent start' <(tail -1 "$root/order")
  test -z "$(find "$(git -C "$worktree" rev-parse --absolute-git-dir)/hwt" -name 'env.*')"
  git -C "$repo" worktree remove --force "$worktree"
}
env_start env-wait
printf 'setupAgentStartupPolicy: start-immediately\n' >> "$repo/orca.yaml"
git -C "$repo" commit -qam 'start immediately'
git -C "$repo" push -q origin main
# Setup never finishes here, so only the start-immediately policy reaches the agent.
HWT_TEST_SETUP=pending env_start env-immediate --no-wait --setup-timeout 2
git -C "$repo" revert --no-edit HEAD >/dev/null
git -C "$repo" push -q origin main
if "$bin" new "$repo" env-bad --env 1X=y 2> "$root/error"; then exit 1; fi
grep -q 'invalid variable name' "$root/error"
# Agent arguments need an agent.
if "$bin" new "$repo" args-no-agent -- --model x 2> "$root/error"; then exit 1; else test "$?" -eq 2; fi
grep -q -- '--agent' "$root/error"
! git -C "$repo" show-ref --verify --quiet refs/heads/args-no-agent
# An agent's pane must not receive the export as a prompt.
if HWT_TEST_PANE_AGENT=idle "$bin" new "$repo" env-agent --setup skip --env HWT_A=x 2> "$root/error"; then exit 1; fi
grep -q 'runs an agent' "$root/error"
test ! -e "$worktree"
# A shell that never reads the export fails the start and leaves no file behind.
if HWT_TEST_ENV=ignore "$bin" new "$repo" env-ignored --setup skip --env HWT_A=x 2> "$root/error"; then exit 1; fi
grep -q 'did not read --env' "$root/error"
test ! -e "$worktree"
test -z "$(find "$repo/.git" -name 'env.*')"
# The same for a checkout that already existed and so stays.
"$bin" new "$repo" env-kept --setup skip
if HWT_TEST_ENV=ignore "$bin" new "$repo" env-kept --env HWT_A=x 2> "$root/error"; then exit 1; fi
grep -q 'did not read --env' "$root/error"
test -z "$(find "$(git -C "$worktree" rev-parse --absolute-git-dir)/hwt" -name 'env.*')"
git -C "$repo" worktree remove --force "$worktree"

git -C "$repo" switch -qc stable
printf 'scripts: {setup: "echo fresh-script"}\n' > "$repo/orca.yaml"
git -C "$repo" add orca.yaml
git -C "$repo" commit -qm changed
git -C "$repo" push -qu origin stable
git --git-dir="$origin" symbolic-ref HEAD refs/heads/stable
git -C "$repo" switch -q main
git -C "$repo" update-ref -d refs/remotes/origin/stable
git -C "$repo" tag origin/stable main
if "$bin" new "$repo" core-untrusted --json > "$root/result" 2> "$root/error"; then
  echo 'changed setup should be untrusted' >&2
  exit 1
fi
grep -q '"workspace":"w1"' "$root/result"
grep -q 'repository scripts are untrusted' "$root/error"
test ! -e "$worktree"
! git -C "$repo" show-ref --verify --quiet refs/heads/core-untrusted
test "$(git -C "$repo" symbolic-ref refs/remotes/origin/HEAD)" = refs/remotes/origin/stable
new_oid=$(git -C "$repo" rev-parse stable)
"$bin" trust "$repo" --yes --ref "$new_oid" --json > "$root/changed"
hash_of() { sed -n 's/.*"hash":"\([a-f0-9]*\)".*/\1/p' "$1"; }
test -n "$(hash_of "$root/approved")"
test -n "$(hash_of "$root/changed")"
test "$(hash_of "$root/approved")" != "$(hash_of "$root/changed")"
git -C "$repo" config branch.core-fresh.remote origin
git -C "$repo" config branch.core-fresh.merge refs/heads/stable
"$bin" new "$repo" core-fresh
test "$(git -C "$worktree" rev-parse HEAD)" = "$new_oid"
! git -C "$worktree" rev-parse --verify '@{upstream}' >/dev/null 2>&1
git -C "$repo" worktree remove --force "$worktree"

"$bin" new "$repo" core-blocked --agent codex --name core-blocked --json > "$root/blocked"
grep -q '"pane":"w1:p1"' "$root/blocked"
# Without -- the agent starts with no arguments.
printf '%s\0' agent start core-blocked --kind codex --pane w1:p1 | cmp - "$root/agent-argv"
test -d "$worktree"
git -C "$repo" worktree remove --force "$worktree"

# A waiting new must return placement without rolling back a running setup.
if HWT_TEST_SETUP=pending "$bin" new "$repo" core-timeout --setup-timeout 1 --json > "$root/result" 2> "$root/error"; then
  echo 'setup timeout should exit 1' >&2
  exit 1
else
  test "$?" -eq 1
fi
grep -q '"workspace":"w1"' "$root/result"
grep -q '"state":"running"' "$root/result"
grep -q "hwt status 'w1' --wait" "$root/error"
git -C "$repo" show-ref --verify --quiet refs/heads/core-timeout
"$bin" status core-timeout --json | grep -q '"state":"running"'
git -C "$repo" worktree remove --force "$worktree"

HWT_TEST_SETUP=delayed "$bin" new "$repo" core-unlimited --setup-timeout 0
"$bin" status core-unlimited --json | grep -q '"state":"done"'
git -C "$repo" worktree remove --force "$worktree"

# Keep a real owner alive while the fixture holds its creation reservation.
HWT_TEST_SETUP=pending "$bin" new "$repo" core-stale --setup-timeout 0 > "$root/owner-out" 2> "$root/owner-error" &
owner=$!
for attempt in {1..100}; do
  git_dir=$(git -C "$worktree" rev-parse --absolute-git-dir 2>/dev/null) &&
    test -f "$git_dir/hwt/state" && break
  sleep 0.05
done
test -f "$git_dir/hwt/state"
if "$bin" new "$repo" core-stale --setup skip > "$root/result" 2> "$root/error"; then
  echo 'live reservation should reject concurrent creation' >&2
  exit 1
fi
grep -q 'creation already in progress' "$root/error"
kill -KILL "$owner"
wait "$owner" 2>/dev/null || true
owner=
git -C "$repo" worktree remove --force "$worktree"
"$bin" new "$repo" core-stale --setup skip > "$root/result" 2> "$root/error"
grep -q 'warning: recovered stale reservation' "$root/error"
git -C "$repo" worktree remove --force "$worktree"

if HWT_TEST_HERDR_FAIL=create "$bin" new "$repo" core-rollback --setup skip; then exit 1; fi
! git -C "$repo" show-ref --verify --quiet refs/heads/core-rollback
if HWT_TEST_HERDR_FAIL=advance "$bin" new "$repo" core-advanced --setup skip; then exit 1; fi
test "$(git -C "$repo" log -1 --format=%s core-advanced)" = advanced
git -C "$repo" branch core-existing main
if HWT_TEST_HERDR_FAIL=create "$bin" new "$repo" core-existing --setup skip; then exit 1; fi
test "$(git -C "$repo" rev-parse core-existing)" = "$(git -C "$repo" rev-parse main)"
"$bin" trust --revoke "$repo"
test "$("$bin" trust --list --json)" = '[]'

# retro: off until asked, then one private line per command, without paths.
events=$XDG_STATE_HOME/hwt/events.jsonl
test ! -e "$events"
"$bin" retro | grep -q '^retro is off'
"$bin" retro on | grep -q '^retro is on'
"$bin" new "$repo" core-retro --setup skip > /dev/null
if "$bin" rm no-such-target 2> /dev/null; then exit 1; fi
test "$(wc -l < "$events" | tr -d ' ')" = 2
head -1 "$events" | grep -q '"cmd":"new"'
head -1 "$events" | grep -q '"repo":"repo"'
head -1 "$events" | grep -q '"worktree":"checkout"'
head -1 "$events" | grep -q '"exit":0'
tail -1 "$events" | grep -q '"cmd":"rm".*"exit":1'
if grep -q "$root\|core-retro" "$events"; then
  echo 'retro records must not hold paths or arguments' >&2
  exit 1
fi
test "$(ls -l "$events" | cut -c1-10)" = '-rw-------'
"$bin" retro | grep -q '^hwt retro (on): 2 command(s) recorded'
"$bin" retro | grep -Eq '^  new +1 +0 '
test "$("$bin" retro --json --since 4000000000)" = '{"events":[],"on":true}'
"$bin" retro --json | grep -q '"cmd":"new"'
"$bin" retro off | grep -q '^retro is off'
"$bin" trust --list > /dev/null
test "$(wc -l < "$events" | tr -d ' ')" = 2
git -C "$repo" worktree remove --force "$worktree"
printf 'hwt guards passed\n'
