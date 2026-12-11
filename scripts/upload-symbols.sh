#!/usr/bin/env bash
# Upload a release build's Breakpad symbols to the CrashReporter service, so crash reports from
# that build (raw frames: module, debug id, offset, sent by the crash-report crate) can be named.
#
# usage: upload-symbols.sh <debug file>...
#   A debug file is what Mozilla's dump_syms reads: the PDB (Windows), the .dSYM bundle (macOS,
#   one per architecture) or the unstripped ELF (Linux). Each becomes a gzip'd Breakpad .sym
#   posted to $CRASH_REPORTER_URL/api/v1/symbols with the app's ingest key.
#
# Environment:
#   CRASH_REPORTER_KEY  the app's ingest key (required; the caller's secret)
#   CRASH_REPORTER_URL  default https://fast.matterhackers.com/crash-reporter
#
# rust-app-release.yml runs it after the build when the caller passes CRASH_REPORTER_KEY; it
# needs dump_syms on PATH (`cargo install dump_syms --locked`) and curl.
set -euo pipefail

if [ -z "${CRASH_REPORTER_KEY:-}" ]; then
    echo "CRASH_REPORTER_KEY is not set" >&2
    exit 1
fi
url="${CRASH_REPORTER_URL:-https://fast.matterhackers.com/crash-reporter}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The key goes in a header read from a file in the private temporary folder, never on the
# command line or in the log. (Not a `<(...)` pipe: the Windows curl cannot read Git Bash's
# /proc path.)
(umask 077 && printf 'X-CrashReporter-Key: %s\n' "$CRASH_REPORTER_KEY" > "$work/header")

index=0
for input in "$@"; do
    if [ ! -e "$input" ]; then
        echo "::error::no debug file at $input" >&2
        exit 1
    fi
    # Numbered: macOS's two dSYMs (one per architecture) share a name.
    index=$((index + 1))
    name="$(basename "$input").sym"
    sym="$work/$index-$name"
    dump_syms "$input" > "$sym"
    head -1 "$sym"
    gzip -9 "$sym"
    # From inside the folder, with bare names: the Windows curl cannot open Git Bash's /tmp
    # paths inside `@...` arguments.
    (cd "$work" && curl --silent --show-error --fail-with-body \
        -H @header \
        -F "file=@$index-$name.gz;filename=$name.gz" \
        "$url/api/v1/symbols")
    echo
done
