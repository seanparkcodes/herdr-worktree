#!/usr/bin/env bash
set -euo pipefail
root=$1
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo"
git -C "$root/repo" config user.name hwt-test
git -C "$root/repo" config user.email hwt-test@example.invalid
cd "$root/repo"
cat > .gitignore <<'IGNORE'
.secret
.cache/
private/
IGNORE
cat > orca.yaml <<'YAML'
scripts:
  setup: |
    test "$PWD" = "$HWT_WORKTREE_PATH"
    test -f .secret
    test -L .cache
    printf 'setup ran for %s\n' "$ORCA_WORKSPACE_NAME"
  archive: 'echo archive'
worktree:
  sharedDirectories: [.cache]
YAML
cat > .worktreeinclude <<'INCLUDE'
# one literal path per line
./.secret
.cache
private/
private/file
*.txt
!.excluded
../outside
.git/config
tracked.txt
INCLUDE
mkdir .cache private
printf 'test secret\n' > .secret
printf 'shared\n' > .cache/shared
printf 'private\n' > private/file
ln -s file private/link
printf 'tracked\n' > tracked.txt
git add .
git commit -qm fixture
git push -qu origin main
