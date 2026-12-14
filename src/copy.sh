set -e
src=$1
dst=$2
count=$3
bytes=$4
kind=$5
shift 5
os=$(uname -s)

# Leave existing destinations alone, including paths underneath a shared directory.
destination_available() {
    local check=$1
    while [[ "$check" != "$dst" ]]; do
        [ ! -L "$check" ] || return 1
        check=${check%/*}
    done
    [ ! -e "$1" ]
}

for path in "$@"; do
    from=$src/$path
    to=$dst/$path
    [ -e "$from" ] || continue
    if git -C "$src" check-ignore -q -- "$from"; then
        :
    else
        result=$?
        [ "$result" -eq 1 ] || exit "$result"
        continue
    fi
    destination_available "$to" || continue
    if [ "$kind" = shared ]; then
        [ -d "$from" ] || continue
        mkdir -p "${to%/*}"
        ln -s "$from" "$to"
        # A pattern such as `.cache/` matches directories only, so Git shows the link as
        # untracked, and removal would take the checkout for dirty. Git reads info/exclude
        # from the common directory alone; the primary already ignores this path.
        if ! git -C "$dst" check-ignore -q -- "$path"; then
            pattern=/$(printf '%s' "${path#./}" | sed 's/[][\\*?]/\\&/g')
            exclude=$(git -C "$dst" rev-parse --path-format=absolute --git-common-dir)/info/exclude
            mkdir -p "${exclude%/*}"
            grep -qxF -- "$pattern" "$exclude" 2>/dev/null || printf '%s\n' "$pattern" >> "$exclude"
        fi
        continue
    fi

    # Follow a link at the configured path only. Size the copy without following
    # nested symlinks, and refuse special files that cp might block on.
    [ -f "$from" ] || [ -d "$from" ] || continue
    if [ "$os" = Darwin ]; then
        stat_args=(-f %z)
    else
        stat_args=(-c %s)
    fi
    sizing=$(find -H "$from" \( -type f -exec stat "${stat_args[@]}" {} + \) -o \
        \( -type l -o -type d \) -exec printf '0\n%.0s' {} + -o \
        -exec printf '%s\n' unsupported {} \; |
        awk -v limit="$count" '
          !/^[0-9]+$/ { invalid = 1 }
          { entries++; bytes += $1 }
          entries > limit { exit }
          END { printf "%.0f %.0f\n", entries, (invalid ? -1 : bytes + 0) }
        ')
    read -r entries size <<< "$sizing"
    if [ "$entries" -gt "$count" ] || [ "$size" = -1 ]; then
        if [ "$entries" -gt "$count" ]; then count=0; fi
        echo "warning: skipping include $path (entry budget or unsupported data)" >&2
        continue
    fi
    count=$((count - entries))
    mkdir -p "${to%/*}"
    stage=$(mktemp -d "${to%/*}/.hwt-copy.XXXXXX")
    trap 'if [ -n "${stage:-}" ]; then command rm -r -- "$stage"; fi' EXIT
    if [ "$os" = Linux ] && cp --reflink=always -RH "$from" "$stage/item" 2>/dev/null; then
        :
    elif awk -v size="$size" -v bytes="$bytes" 'BEGIN { exit !(size <= bytes) }'; then
        if [ -e "$stage/item" ]; then command rm -r -- "$stage/item"; fi
        if [ "$os" = Darwin ]; then
            # macOS cp -c falls back internally, so charge it to the copy budget.
            cp -cpRH "$from" "$stage/item"
        else
            cp -pRH "$from" "$stage/item"
        fi
        bytes=$(awk -v size="$size" -v bytes="$bytes" 'BEGIN { printf "%.0f", bytes-size }')
    else
        echo "warning: skipping include $path (2 GiB fallback copy budget)" >&2
    fi
    if [ -e "$stage/item" ] && destination_available "$to"; then
        mv -- "$stage/item" "$to"
    fi
    command rm -r -- "$stage"
    stage=
done
