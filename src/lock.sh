set -e
umask 077
parent=${1%/*}
name=${1##*/}
mkdir -p -- "$parent"
stage=$(mktemp -d "$parent/.lock.XXXXXXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
mkdir -- "$stage/$name"
owner=owner-${stage##*.}
printf '%s\n' "$2" > "$stage/$name/$owner"

# Remove only the exact generation observed by the caller. If another caller
# has already replaced it, this cannot remove the new owner's file.
if [ -n "$3" ] && rm -- "$1/$3" 2>/dev/null; then
    printf 'warning: recovered stale reservation %s\n' "$1" >&2
fi

# Passing the parent as mv's destination makes rename replace an empty lock
# directory (including old mkdir-only locks) and reject a nonempty one.
if mv -f -- "$stage/$name" "$parent/" 2>/dev/null; then
    printf 'acquired\n%s' "$owner"
elif [ -d "$1" ]; then
    printf 'busy\n'
    for incumbent in "$1"/owner-*; do
        if content=$(cat -- "$incumbent" 2>/dev/null); then
            printf '%s\n%s' "${incumbent##*/}" "$content"
            break
        fi
    done
else
    echo "cannot create reservation $1" >&2
    exit 1
fi
