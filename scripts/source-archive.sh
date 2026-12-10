#!/usr/bin/env bash
# Makes an app's full source archive, for a release that must ship the source next to the binary
# (an LGPL library linked in statically, say): the committed files of the app's repo at HEAD and of
# each git submodule at the commit the repo pins, under one top-level folder. GitHub's own source
# zip leaves the submodules' folders empty. Only committed files go in, through `git archive`, so
# no build output, untracked file or .git folder can. .github/workflows/rust-app-release.yml calls
# it from the app's repo root:
#
#   ../NativeInstaller/scripts/source-archive.sh notewell-0.1.0 dist/notewell-0.1.0-source.tar.gz "docs/reference"
#
# The third argument lists submodule paths (relative to the app's repo root, separated by spaces)
# to leave out: one the build does not need, or that is not the app's to redistribute. Every other
# submodule must be checked out, or the archive would be missing source: that is an error.
set -euo pipefail

if [ $# -lt 2 ] || [ $# -gt 3 ]; then
    echo "usage: $0 <folder name> <out .tar.gz> [excluded submodule paths], from the app's repo root" >&2
    exit 2
fi
folder="$1"
out="$2"
exclude=" ${3:-} "

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$folder"

# archive <repo dir> <commit> <path in the archive, empty or ending in />
archive() {
    local repo="$1" commit="$2" rel="$3"
    mkdir -p "$stage/$folder/$rel"
    git -C "$repo" archive --format=tar "$commit" | tar -x -C "$stage/$folder/$rel"
    [ -f "$repo/.gitmodules" ] || return 0
    local key path sub pinned
    while read -r key path; do
        sub="${rel}${path}"
        if [[ "$exclude" == *" $sub "* || "$exclude" == *" $sub/ "* ]]; then
            echo "leaving out submodule $sub"
            continue
        fi
        # The commit the repo pins (a gitlink, mode 160000); a stale .gitmodules entry has none.
        pinned="$(git -C "$repo" ls-tree "$commit" -- "$path" | awk '$2 == "commit" { print $3 }')"
        [ -n "$pinned" ] || continue
        # Without its own .git, `git -C` would find the outer repo instead.
        if [ ! -e "$repo/$path/.git" ] || ! git -C "$repo/$path" cat-file -e "$pinned^{commit}" 2>/dev/null; then
            echo "submodule $sub is not checked out at $pinned: check it out, or exclude it" >&2
            exit 1
        fi
        echo "adding submodule $sub at $pinned"
        archive "$repo/$path" "$pinned" "$sub/"
    done < <(git -C "$repo" config -f .gitmodules --get-regexp '^submodule\..*\.path$' | tr -d '\r')
}

archive . HEAD ""
mkdir -p "$(dirname "$out")"
tar -czf "$out" -C "$stage" "$folder"
echo "wrote $out"
