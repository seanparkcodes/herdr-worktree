# herdr-worktree

`hwt` manages Git worktrees in Herdr on macOS and Linux. It requires Git 2.38+, Herdr 0.9.5+, and Bash. Keep OpenSSH available if you use a remote machine.

```sh
herdr plugin install seanparkcodes/herdr-worktree
hwt new ~/src/project feature --agent codex --name feature
hwt status feature --wait --timeout 60
hwt trust ~/src/project
hwt ls
hwt rm feature
hwt sweep
```

`new` refreshes the base from origin and uses origin’s default branch unless you pass `--base`. It preserves the tip of an existing branch. It opens an existing checkout or creates one, prepares ignored files, and runs any approved setup in a pane named **setup**. By default, it waits for setup to succeed before starting an agent. Use `--setup skip` to prepare files without running the script. `--no-wait` returns without waiting for setup unless an agent needs to wait under the configured startup policy.

`--label <text>` names the workspace when `new` opens it; the default is `<repo>:<branch>`, and a workspace that is already open keeps its label. `--env KEY=VALUE`, repeatable, exports a variable in the workspace pane's shell before the agent starts, whichever startup policy applies. hwt writes the exports to a private file in the checkout's Git metadata directory, has the shell source and delete it, and waits until it is gone, so the pane shows the file name but not the values, and nothing keeps them afterwards. The shell must accept POSIX `export` lines (bash, zsh, sh), and the pane must be at its shell prompt: hwt refuses to type into a pane that runs an agent.

Everything after a lone `--` goes to the agent unchanged, so the caller picks its model and reasoning effort: `hwt new ~/src/project feature --agent codex --name feature -- -m gpt-5.5 -c model_reasoning_effort=high`. Each argument reaches `herdr agent start` as one argument, without passing through a shell on the way, whichever startup policy applies and also with `--machine`. Arguments after `--` require `--agent`; without them the agent starts with its own defaults.

Use `hwt new --setup-timeout <secs>` to set how long `new` waits for setup. The default is 1800 seconds, and 0 waits indefinitely. On timeout, `new` prints the placement and the `running` state, shows the `hwt status <target> --wait` command, and exits 1. The checkout and setup pane remain available for inspection while setup continues. Horch reports this as a failed start.

## Choose where worktrees go

Set a worktree root once. `new` then creates each checkout at `<root>/<repo>/<branch>`, with `/` in the branch name replaced by `-`. If that name is taken, hwt adds `-2`, `-3`, and so on. Without the setting, Herdr chooses the place: its `[worktrees] directory`, `~/.herdr/worktrees` by default, in the same layout.

```sh
mkdir -p ~/src/worktrees
git config --global hwt.worktreeRoot ~/src/worktrees
```

Choose a directory beside your projects and outside any repository. A checkout there still sees what its parent directories provide, such as agent instructions (`AGENTS.md`, `CLAUDE.md`), direnv's `source_up`, and editor settings. Tools that scan a repository, such as search, linters, test runners, and file watchers, do not see it a second time. If the root sits inside a directory that is itself a Git repository, ignore it there.

`hwt.worktreeRoot` is an ordinary Git setting, so you can scope it:

- For every repository: `git config --global hwt.worktreeRoot <dir>`.
- For the repositories under one directory, with a conditional include in `~/.gitconfig`:

  ```ini
  [includeIf "gitdir:~/src/work/"]
      path = ~/.gitconfig-work
  ```

  and in `~/.gitconfig-work`:

  ```ini
  [hwt]
      worktreeRoot = ~/src/work/worktrees
  ```

- For one repository: `git -C <repo> config hwt.worktreeRoot <dir>`. An empty value (`git -C <repo> config hwt.worktreeRoot ''`) gives that repository back to Herdr's default.

The root must be an absolute path or start with `~/`, and it must exist. Otherwise `new` fails before it creates the branch. `git -C <repo> config --show-origin --get hwt.worktreeRoot` shows the value in effect and the file it comes from. With `--machine`, hwt reads the setting on that machine and the path refers to that machine. The setting applies to checkouts that `new` creates. Existing checkouts stay where they are. Worktrees that you create in Herdr itself follow Herdr's `[worktrees] directory`. When that is not inside the root, hwt tells you once per repository, so you can set both to the same directory.

## Worktrees made in Herdr

Herdr's sidebar can make, open, and delete worktrees itself: **New worktree** and **Open worktree...** on a repository's row, **Delete worktree checkout...** on a worktree's row. The `herdr worktree` commands do the same. hwt hears of each through a plugin hook and does its part afterwards. It shows what it did as Herdr notifications titled **herdr-worktree: setup** and **herdr-worktree: cleanup**.

- **New worktree.** Herdr creates the checkout in its own `[worktrees] directory`, from its own base. hwt then prepares it as `new` would: shared directories, included files, and the approved setup script in a pane named **setup**. Herdr starts no agent. If the scripts need approval or setup fails, a notification shows the error and how to approve.
- **Open worktree...** A checkout that hwt has not prepared, including one another tool made, is prepared the same way. A checkout that was already open is left as it is. Once prepared, the checkout is hwt's: `ls`, `rm`, and `sweep` cover it like one that `new` made.
- **Delete worktree checkout...** Herdr runs `git worktree remove`, asking before it forces a dirty checkout, and keeps the branch. If hwt prepared the checkout, it then checks the branch as `rm` does: when origin's default branch holds its changes, hwt deletes the branch and the notification shows the `git branch` command that restores it; otherwise the branch stays and the notification says so. hwt also closes the repository workspaces it opened once they are idle.

Herdr reports a deletion only after it is done, so hwt cannot run the archive script or protect ignored files first. Use `hwt rm` when those matter.

## Inspect a worktree

`status` accepts a Herdr workspace ID, branch, registered agent name, or checkout path. Without a target it uses the current pane’s workspace. A linked checkout’s Git metadata directory holds `hwt/state`, `hwt/setup.log`, and `hwt/meta.json`.

## Remove worktrees

`hwt ls` shows linked Herdr worktrees with their path, branch, setup state, merge status, dirty status, and agents. `hwt rm <target>` accepts the same targets as `status`.

A checkout outlives its workspace when someone closes the workspace by hand. `ls`, `rm`, and `sweep` still cover such a checkout when hwt prepared it (its Git metadata directory holds `hwt/state`), in a repository with an open workspace or one recorded under `hwt/repos` in the state directory, which `new` and the Herdr hook write. `ls` ends its row with `no workspace`, and `--json` gives it `"workspace": null`. `rm` accepts its path or branch, runs the same checks, counts an agent whose working directory is inside it as live, and removes it with `git worktree remove`. Checkouts that other tools made in the same repository are left alone until you open them in Herdr (see below).

Removal checks for uncommitted changes, untracked files, ignored files that would be lost, and live agents. When the target is an agent name, that agent does not block its own removal; other agents in the workspace still do. It fetches and prunes remote branches before checking where the worktree tip is preserved. If no other branch contains the tip, Git must produce the same tree when it merges the tip into origin’s default branch. Failing that, merging the tip into one of the default branch's first-parent commits since the fork, among those touching the branch's files, must leave that commit's tree unchanged. This lets hwt remove squash-merged and rebased worktrees, also after later commits changed the same lines or reverted them: the changes remain in the default branch's history.

An approved archive script runs before removal. If the script needs approval or fails, hwt keeps the worktree. `--force` bypasses these checks and saves the tip under `refs/hwt-backup/<branch>` before removing the checkout. This ref protects committed work. Recover it with `git branch <recovery-branch> refs/hwt-backup/<branch>`. `--keep-branch` removes the checkout but leaves its branch in place, so commits found nowhere else stay on that branch; every other check still applies.

`hwt sweep` previews eligible worktrees. Pass `--yes` to remove them. Sweep requires each worktree to be merged into origin’s default branch and to pass the removal checks.

When no workspace is open for the source repository, Herdr opens one alongside the worktree's workspace and leaves it open after removal. `new` records such a workspace under `hwt/repo-workspaces` in the state directory (`$XDG_STATE_HOME`, or `~/.local/state`) on the target machine. `rm`, `sweep --yes`, and a rolled-back `new` close each recorded workspace that is idle. Idle means no linked worktree of that repository is open, it has one pane, and runs no agent. On the local machine, hwt skips the workspace that holds its own pane (`$HERDR_PANE_ID`) and closes it on a later run from elsewhere. `rm --json` lists them under `closed_workspaces`. The sweep preview lists the ones it would close. hwt never records a repository workspace that was already open, so it leaves workspaces you opened alone.

## Repository configuration

| Orca setting | Checkout | Behavior |
| --- | --- | --- |
| `scripts.setup` | New | Runs with Bash `set -e` after approval. |
| `setupAgentStartupPolicy` | New | Supports `start-immediately` and `wait-for-setup`. The hwt default is `wait-for-setup`. |
| `worktree.sharedDirectories` | Primary | Symlinks existing, ignored directories. A pattern with a trailing slash, such as `.cache/`, does not match a link, so hwt adds `/<path>` to the repository's `info/exclude` to keep the checkout clean. |
| `.worktreeinclude` | Primary | Privately copies existing, ignored paths. Reflinks are tried before ordinary copies. |
| `scripts.archive` | Primary | Runs with Bash `set -e` before removal after approval. |
| Other `orca.yaml` keys | — | Ignored. |

The include file takes one literal path per line. Setup and archive receive `ORCA_ROOT_PATH`, `ORCA_WORKTREE_PATH`, and `ORCA_WORKSPACE_NAME` and the corresponding `HWT_*` aliases.

Approval applies to the repository identity and the exact effective setup and archive scripts. Use `hwt trust <checkout>` to review them, `--yes` to record approval without a prompt, and `hwt new --trust` to approve the new checkout’s effective scripts. Use `hwt trust --list` to see saved approvals and `hwt trust --revoke <repo>` to remove them. If a failed creation rolls back the checkout, the error includes a trust command that reviews setup at its commit. If an agent pauses at a startup prompt, hwt returns the placement so the caller can continue in that pane.

## What commands cost

hwt can keep a record of what each command cost, so you can see where worktree time goes. The record is off until you turn it on, per machine:

```sh
hwt retro on     # start recording on this machine
hwt retro        # summary: count, non-zero exits, median and longest time per command
hwt retro off    # stop recording; earlier records stay
```

While the record is off, a command only checks that the switch file is absent. While it is on, each command appends one line to `hwt/events.jsonl` in the state directory of the machine that ran `hwt`, in a file only you can read. A line holds the time, the command name, its duration and exit code, whether `--machine` was used, the folder names of the repository and the worktree, how long `new` or `status --wait` waited for setup, and the reason codes that kept a worktree at removal. It holds no arguments, full paths, environment values or script output, and hwt sends it nowhere. The file is cut to its newer half when it passes 5 MB.

`hwt retro --json` prints the recorded lines, and `--since` and `--until` take Unix times. `horch retro` uses these to show hwt's share of a run.

## Automation

Pass `--machine <label-or-id>` to select a saved Herdr machine. Git, repository files, and approval records are accessed on that machine over SSH. Use `--json` for structured output. Exit code 0 indicates success, 1 indicates an operational failure or an unsuccessful status wait, 2 indicates invalid arguments, and 3 indicates that a removal was refused.

Herdr Orchestration (`horch`) can discover hwt through `hwt contract` and use it for worktree lifecycle operations. Each contract version includes the ones before it:

| Contract | Adds |
| --- | --- |
| `horch-backend 1` | `new`, `status`, `rm`, `ls`, `sweep`, and their exit codes |
| `horch-backend 2` | `rm --keep-branch` |
| `horch-backend 3` | `rm` of a checkout whose workspace was closed, by path or branch; `new --env`, `new --label`, and agent arguments after `new ... --agent <kind> --` |
