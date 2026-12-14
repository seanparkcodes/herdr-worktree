# Stop same-user processes that retain this worktree as their working directory.
path=${1%/}
[ -n "$path" ] && [ "$path" != "$HOME" ] && [ "$path" != / ] || exit 1
keep=" "
parent=$$
while [ "$parent" -gt 1 ] 2>/dev/null; do
    keep="$keep$parent "
    parent=$(ps -o ppid= -p "$parent" | tr -d ' ')
done
pids() {
    if [ -d /proc/self ]; then
        for entry in /proc/[0-9]*; do
            [ -O "$entry" ] || continue
            cwd=$(readlink "$entry/cwd" 2>/dev/null) || continue
            cwd=${cwd% (deleted)}
            case "$cwd" in "$path"|"$path/"*) printf '%s\n' "${entry#/proc/}";; esac
        done
    else
        lsof -a -u "$(id -u)" -d cwd -Fpn 2>/dev/null | awk -v p="$path" '
            /^p/ { pid = substr($0, 2) }
            /^n/ { n = substr($0, 2); if (n == p || index(n, p "/") == 1) print pid }'
    fi | while read -r pid; do
        case "$keep" in *" $pid "*) ;; *) printf '%s\n' "$pid";; esac
    done
}
list=$(pids)
if [ -z "$list" ]; then
    printf '0\n'
    exit 0
fi
kill -TERM $list 2>/dev/null
sleep 1
for pid in $(pids); do
    case $'\n'"$list"$'\n' in *$'\n'"$pid"$'\n'*) kill -KILL "$pid" 2>/dev/null;; esac
done
printf '%s\n' "$list" | wc -l
