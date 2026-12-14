---
name: verify
description: Verify hwt Git guards and live Herdr creation, setup, status, and removal on a disposable repository.
---

# Verify hwt

Run `cargo fmt --check`, `cargo test --locked`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo build --release --locked`, `test/guards.sh`, `test/removal.sh`, `test/repo-workspace.sh`, and `test/events.sh`. The guard suite uses real Git repositories and a Herdr command fixture.

Use the worktree build directly for a live drive. Run from a Herdr-managed pane. Create a disposable fixture with its own bare origin.

```sh
fixture=$(mktemp -d /tmp/hwt-verify.XXXXXX)
test/fixture.sh "$fixture"
export XDG_STATE_HOME="$fixture/state"
target/release/hwt new "$fixture/repo" hwt-verify --trust --json
target/release/hwt status hwt-verify --wait --timeout 60 --json
```

Record the placement and verify the setup pane and its log. The expected state is `done` and the log contains `setup ran for hwt-verify`. For an agent drive, pass `--agent <kind> --name hwt-verify-agent` and verify Herdr reports the agent ready. Use an agent with existing approval for the test repository or its per-process configuration. Leave persistent agent trust settings alone.

For a remote drive, create the fixture with `ssh <host> 'mktemp -d /tmp/hwt-verify.XXXXXX'` and send `test/fixture.sh` to `bash -s -- <fixture-path>` over SSH. Add `--machine <label>` to both hwt commands and use the remote fixture path.

## Verify removal

Use the fixture above. Add a commit in the linked checkout and run `target/release/hwt rm hwt-verify --json`. Expect exit 3 and reason `unpushed`. From the fixture's primary checkout, squash-merge the branch, commit, and push the default branch to the fixture origin. Approve the archive script in the linked checkout if needed. Run `hwt rm` again and verify that the workspace, checkout, and local branch are gone.

For a remote drive, run the Git commands on the remote host and add `--machine <label>` to each hwt command. Use a fixture with no `orca.yaml` to test removal without writing to the remote trust store.

Remove only the workspace returned by the test. If verification stops early, use `herdr worktree remove --workspace <id> --force` on that fixture, with the same machine selection. Revoke any remote approval created by the test before deleting the fixture. Remove the fixture directories when done.
