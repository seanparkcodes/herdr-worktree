# Git collapses wholly ignored directories so regenerable trees need no walk.
set -e
cd "$1"
root=$(pwd -P)
primary=$2
shopt -s dotglob nullglob
count=0
remaining_bytes=$((32 * 1024 * 1024))
listed=$(mktemp)
trap 'rm -f -- "$listed"' EXIT
git ls-files -z --others --ignored --exclude-standard --directory --no-empty-directory > "$listed"

regenerable_directory() {
    case "$1" in
        node_modules|bower_components|.pnpm-store|.yarn|dist|build|out|.next|.nuxt|.svelte-kit|.angular|.expo|.output|.vite|.turbo|.parcel-cache|.cache|target|.gradle|.dart_tool|Pods|vendor|_build|.terraform|DerivedData|.build|.venv|venv|__pycache__|.pytest_cache|.mypy_cache|.ruff_cache|.tox|coverage|.nyc_output) return 0;;
        *) return 1;;
    esac
}

# Resolve the primary copy on both BSD and GNU userlands, including
# symlinked parents. Cap final-component symlink traversal.
resolve_copy() (
    file=$1
    for ((hops = 0; hops < 40; hops++)); do
        cd -P -- "${file%/*}" || exit 1
        file=./${file##*/}
        if [ ! -L "$file" ]; then
            [ -f "$file" ] || exit 1
            printf '%s/%s' "$PWD" "${file#./}"
            exit 0
        fi
        file=$(readlink "$file" && printf .) || exit 1
        file=${file%$'\n.'}
        case "$file" in /*) ;; *) file=./$file;; esac
    done
    exit 1
)

inspect() {
    local entry=$1 child copy bytes
    count=$((count + 1))
    if [ "$count" -gt 1000 ]; then
        printf 'check incomplete: too many ignored entries\0'
        exit 0
    fi
    [ ! -L "$entry" ] || return 0
    if [ -d "$entry" ]; then
        regenerable_directory "${entry##*/}" && return 0
        if [ ! -r "$entry" ] || [ ! -x "$entry" ]; then
            printf '%s\0' "$entry"
            return 0
        fi
        for child in "$entry"/*; do
            inspect "$child"
        done
        return 0
    fi
    case "${entry##*/}" in
        .DS_Store|Thumbs.db|desktop.ini|.eslintcache|*.pyc|*.pyo|*.tsbuildinfo|*.log) return 0;;
    esac
    # An identical source must resolve outside this checkout to survive removal.
    if [ -f "$entry" ] &&
        copy=$(resolve_copy "$primary/$entry" 2>/dev/null && printf .); then
        copy=${copy%.}
        case "$copy" in
            "$root"|"$root/"*) ;;
            *)
                # Bound each comparison. Larger files remain protected.
                if [ "$remaining_bytes" -gt 0 ]; then
                    bytes=$(head -c 4194305 "$entry" | wc -c)
                    remaining_bytes=$((remaining_bytes - 2 * bytes))
                    if [ "$bytes" -le 4194304 ] && [ "$remaining_bytes" -ge 0 ] &&
                        cmp -s -- "$entry" "$copy"; then
                        return 0
                    fi
                fi
                ;;
        esac
    fi
    printf '%s\0' "$entry"
}

while IFS= read -r -d '' path; do
    path=${path%/}
    parent=$path
    while [[ $parent == */* ]]; do
        parent=${parent%/*}
        regenerable_directory "${parent##*/}" && continue 2
    done
    # Prefix paths so Bash and utilities never interpret filenames as options.
    inspect "./$path"
done < "$listed"
