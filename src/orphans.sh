# Prints, NUL-separated, the linked checkouts that hwt prepared (their Git directory holds
# hwt/state) and that no open Herdr workspace shows. $1 is "read" to add the recorded
# repositories, dropping records of repositories that are gone, or "skip"; $2 counts the
# repositories that follow; the remaining arguments are the checkout paths of open workspaces.
set -e
registry=${XDG_STATE_HOME:-"$HOME/.local/state"}/hwt/repos
use_registry=$1
shift
repos=("${@:2:$1}")
shift "$(($1 + 1))"
canonical() { (cd -P -- "$1" 2>/dev/null && pwd -P); }
open=$'\n'
for path in "$@"; do
    open="$open$(canonical "$path" || printf '%s' "$path")"$'\n'
done
for file in "$registry"/*; do
    [ "$use_registry" = read ] && [ -f "$file" ] || continue
    repo=$(cat -- "$file")
    if git -C "$repo" rev-parse --git-dir >/dev/null 2>&1; then
        repos+=("$repo")
    else
        rm -f -- "$file"
    fi
done
# Many open workspaces share a repository; list each repository once.
seen=$'\n'
for repo in "${repos[@]}"; do
    case "$seen" in *$'\n'"$repo"$'\n'*) continue ;; esac
    seen="$seen$repo"$'\n'
    printf 'repo\0'
    git -C "$repo" worktree list --porcelain -z 2>/dev/null || true
done | {
    # Each repository's first record is its primary checkout.
    while IFS= read -r -d '' line; do
        case "$line" in
            repo) primary=1 ;;
            'worktree '*)
                if [ "$primary" = 1 ]; then primary=0; continue; fi
                path=$(canonical "${line#worktree }") || continue
                case "$open" in *$'\n'"$path"$'\n'*) continue ;; esac
                git_dir=$(git -C "$path" rev-parse --absolute-git-dir 2>/dev/null) || continue
                [ -f "$git_dir/hwt/state" ] && printf '%s\0' "$path"
                ;;
        esac
    done
} | sort -zu
