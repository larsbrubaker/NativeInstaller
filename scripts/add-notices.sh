#!/usr/bin/env bash
# Copies the third-party notices of the libraries an app compiles in into one of its packages, so
# every package on every platform (the Linux tar.gz, the Windows zip and the setup exe packed from
# the same folder, the macOS .app) carries the same ones. It is the one place that decides that
# list; .github/workflows/rust-app-release.yml and scripts/package-macos.sh call it, from the
# app's repo root, after the app's build:
#
#   ../NativeInstaller/scripts/add-notices.sh dist/notewell-0.1.0-linux-x86_64
#
# Today the list is agg-gui's, for an app whose workspace uses agg-gui (found with cargo metadata,
# so a sibling checkout patched in and a crates.io copy both count). agg-gui compiles in fonts
# (Font Awesome 4.7, Noto Sans, Noto Sans Symbols2) and a SCOWL word list, and its
# THIRD_PARTY_NOTICES.md asks every app that ships it to include that file:
# - THIRD_PARTY_NOTICES.md goes in as agg-gui-THIRD_PARTY_NOTICES.md (an app may ship its own);
# - each license text in its assets/fonts goes in under its own name. A package that already has
#   that name with the same bytes keeps its copy (apps list FontAwesome-LICENSE-OFL.txt
#   themselves); one with different text gets agg-gui's beside it as agg-gui-<name>. The setup
#   exe's Noto-LICENSE-OFL.txt (ni-pack adds it when the folder has none) has the same name, so
#   the setup exe and the zip hold the same files.
set -euo pipefail

if [ $# -ne 1 ] || [ ! -d "$1" ]; then
    echo "usage: $0 <package folder>, from the app's repo root" >&2
    exit 2
fi
dest="$1"

agg_gui="$(cargo metadata --format-version 1 \
    | jq -r '[.packages[] | select(.name == "agg-gui")][0].manifest_path // empty' \
    | tr -d '\r')"
if [ -z "$agg_gui" ]; then
    echo "no agg-gui in this workspace: no notices to add"
    exit 0
fi
# Windows' cargo gives C:\...; Git Bash's tools want /c/....
if command -v cygpath >/dev/null; then agg_gui="$(cygpath -u "$agg_gui")"; fi
agg_gui="$(dirname "$agg_gui")"

# The file of that name in $dest, in any letter case (Windows would install two names for the
# same file over each other), or nothing.
existing() {
    find "$dest" -maxdepth 1 -type f -iname "$1" | head -n 1
}

add() {
    local from="$1" name="$2" have
    have="$(existing "$name")"
    if [ -z "$have" ]; then
        cp "$from" "$dest/$name"
        echo "added $name"
    # Line endings aside: agg-gui's checkout is always LF (its .gitattributes), an app's may be
    # CRLF on Windows.
    elif cmp -s <(tr -d '\r' <"$from") <(tr -d '\r' <"$have"); then
        echo "kept $(basename "$have"), the same as agg-gui's $name"
    else
        cp "$from" "$dest/agg-gui-$name"
        echo "added agg-gui-$name ($(basename "$have") is a different text)"
    fi
}

# agg-gui before 0.8.2 has no THIRD_PARTY_NOTICES.md.
if [ -f "$agg_gui/THIRD_PARTY_NOTICES.md" ]; then
    cp "$agg_gui/THIRD_PARTY_NOTICES.md" "$dest/agg-gui-THIRD_PARTY_NOTICES.md"
    echo "added agg-gui-THIRD_PARTY_NOTICES.md"
else
    echo "warning: $agg_gui has no THIRD_PARTY_NOTICES.md (agg-gui before 0.8.2): not added" >&2
fi
shopt -s nullglob
for license in "$agg_gui"/assets/fonts/*LICENSE*; do
    add "$license" "$(basename "$license")"
done
