# Prints "yes" when tip $3's changes are already in base $2's history (squash, rebase, or later superseded).
set -e
cd "$1"
contains() {
    if tree=$(git merge-tree --write-tree --allow-unrelated-histories "$1" "$2"); then
        [ "$tree" = "$(git rev-parse "$1^{tree}")" ]
    else
        # Conflict means no proof from this commit. Other errors leave the check incomplete.
        status=$?
        [ "$status" = 1 ] || exit "$status"
        return 1
    fi
}
if contains "$2" "$3"; then printf yes; exit 0; fi
# Later commits may have changed the same lines again. The changes are preserved if a
# first-parent commit of the base since the fork already contained them. Only commits
# touching the branch's files can, so the scan stays short.
fork=$(git merge-base "$2" "$3") || exit 0
files=()
while IFS= read -r -d '' file; do
    files+=(":(literal)$file")
done < <(git diff --name-only -z "$fork" "$3")
[ "${#files[@]}" -gt 0 ] || exit 0
for commit in $(git rev-list --first-parent --max-count=200 "$2" --not "$3" -- "${files[@]}"); do
    if contains "$commit" "$3"; then printf yes; exit 0; fi
done
