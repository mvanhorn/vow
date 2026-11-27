#!/bin/sh
# Build every tests/run program and check it with macOS `leaks`. Exits 1 on any leak.
set -u
vow="${1:-target/debug/vow}"
dir=$(mktemp -d)
status=0
for f in tests/run/*.vow; do
    n=$(basename "$f" .vow)
    "$vow" build "$f" -o "$dir/$n" >/dev/null 2>&1 || continue
    line=$(leaks --atExit -- "$dir/$n" </dev/null 2>/dev/null | grep "leaks for")
    case "$line" in
        *": 0 leaks for"*) ;;
        *) echo "LEAK $n: $line"; status=1 ;;
    esac
done
[ $status = 0 ] && echo "no leaks"
exit $status
