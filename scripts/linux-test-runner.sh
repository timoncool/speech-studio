#!/usr/bin/env bash
# A fork in another Rust test can retain a file lock or writer until exec,
# breaking concurrent lock/lease checks. Run independent libtest processes
# in parallel, with no unrelated test forking inside each process.
set -euo pipefail
case "${1##*/}" in
    speech_server-*) ;;
    *) exec "$@" ;;
esac
if (( $# != 1 )); then exec "$@"; fi
listing=$("$1" --list --format terse)
names=$(printf '%s\n' "$listing" | sed -n 's/: test$//p')
if [[ -z "$names" ]]; then exec "$@"; fi
if [[ $(uname -s) == Darwin ]]; then
    printf '%s\n' "$names" | tr '\n' '\0' | xargs -0 -P "$(sysctl -n hw.logicalcpu)" -n 16 "$1" --test-threads=1 --exact
else
    printf '%s\n' "$names" | xargs -d '\n' -P "$(nproc)" -n 16 "$1" --test-threads=1 --exact
fi
