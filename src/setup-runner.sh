#!/bin/bash
set -e
set -o pipefail
umask 077
dir=$1
finish() {
    local result=$? state=failed tmp
    if [ "$result" = 0 ]; then state=done; fi
    tmp=$(mktemp "$dir/.state.XXXXXX")
    printf '%s\n' "$state" > "$tmp"
    mv -f -- "$tmp" "$dir/state"
    exit "$result"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP
export ORCA_ROOT_PATH=$2 ORCA_WORKTREE_PATH=$3 ORCA_WORKSPACE_NAME=${3##*/}
export HWT_ROOT_PATH=$ORCA_ROOT_PATH HWT_WORKTREE_PATH=$ORCA_WORKTREE_PATH HWT_WORKSPACE_NAME=$ORCA_WORKSPACE_NAME
cd "$ORCA_WORKTREE_PATH"
bash -e "$dir/setup-script" 2>&1 | tee "$dir/setup.log"
