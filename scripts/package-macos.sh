#!/usr/bin/env bash
# Builds <Name>.app for macOS and zips it as <Name>-<version>-macos-universal.zip: a universal
# (Apple Silicon + Intel) binary made with lipo, an Info.plist written here, the app's icon (an
# .icns, or one made from a PNG with sips and iconutil), its documents in Contents/Resources and an
# optional assets folder beside them, with the third-party notices scripts/add-notices.sh adds.
# The bundle is ad-hoc signed only (no Developer ID), so Gatekeeper asks before the first launch.
#
# Generalised from HDTreeMap's scripts/package-macos.sh for every app of the rust-apps family;
# .github/workflows/rust-app-release.yml calls it from the app's repo root, and it runs locally the
# same way:
#
#   ../NativeInstaller/scripts/package-macos.sh --name Notewell --id notewell \
#       --package notewell-native --bin notewell --version 0.1.0 --png assets/icon/notewell-1024.png
#
# Options:
#   --name <Name>         the app's display name: the bundle's and the zip's name (required)
#   --id <id>             lower-case id, for the bundle identifier com.larsbrubaker.<id> (required)
#   --package <package>   the cargo package to build (required)
#   --bin <bin>           its binary (required)
#   --version <version>   the app's version (required)
#   --icns <file>         the app's .icns; or
#   --png <file>          a square PNG (1024 pixels is best) to make the .icns from
#   --files "<a b>"       documents for Contents/Resources (default: "README.md LICENSE"; a
#                         missing one is an error)
#   --assets <dir>        a folder the app reads at run time, copied into Contents/Resources
#   --category <type>     LSApplicationCategoryType (default: public.app-category.utilities)
#   --publisher <name>    for the copyright line (default: Lars Brubaker)
#   --plist-extra <file>  more Info.plist entries (<key>...</key> and its value, as in a plist),
#                         added inside the top-level <dict>. A top-level key it has twice, or
#                         one this script writes, is an error (checked before the build).
#   --out <dir>           where the .app and the zip go (default: dist)
#
# Needs both Rust targets: rustup target add aarch64-apple-darwin x86_64-apple-darwin
set -euo pipefail

name="" id="" package="" bin="" version="" icns="" png="" assets="" plist_extra=""
files="README.md LICENSE"
category="public.app-category.utilities"
publisher="Lars Brubaker"
out="dist"
while [ $# -gt 0 ]; do
    if [ $# -lt 2 ]; then
        echo "$1 needs a value" >&2
        exit 2
    fi
    case "$1" in
        --name) name="$2" ;;
        --id) id="$2" ;;
        --package) package="$2" ;;
        --bin) bin="$2" ;;
        --version) version="$2" ;;
        --icns) icns="$2" ;;
        --png) png="$2" ;;
        --files) files="$2" ;;
        --assets) assets="$2" ;;
        --category) category="$2" ;;
        --publisher) publisher="$2" ;;
        --out) out="$2" ;;
        --plist-extra) plist_extra="$2" ;;
        *)
            echo "unknown option $1 (see the top of $0)" >&2
            exit 2
            ;;
    esac
    shift 2
done
for required in name id package bin version; do
    if [ -z "${!required}" ]; then
        echo "--$required is required (see the top of $0)" >&2
        exit 2
    fi
done
if [ -z "$icns" ] && [ -z "$png" ]; then
    echo "give the icon: --icns <file> or --png <file>" >&2
    exit 2
fi
if [ -n "$plist_extra" ] && [ ! -f "$plist_extra" ]; then
    echo "--plist-extra: no file $plist_extra" >&2
    exit 2
fi

# Text for the plist's XML.
xml() {
    printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'
}

# The Info.plist up to the end of its top-level <dict>'s own keys; the extra entries and the
# closing tags follow.
plist_head() {
    cat <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>$(xml "$name")</string>
	<key>CFBundleName</key>
	<string>$(xml "$name")</string>
	<key>CFBundleExecutable</key>
	<string>$(xml "$bin")</string>
	<key>CFBundleIconFile</key>
	<string>$(xml "$id")</string>
	<key>CFBundleIdentifier</key>
	<string>com.larsbrubaker.$(xml "$id")</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$(xml "$version")</string>
	<key>CFBundleVersion</key>
	<string>$(xml "$version")</string>
	<key>LSApplicationCategoryType</key>
	<string>$(xml "$category")</string>
	<key>LSMinimumSystemVersion</key>
	<string>11.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSHumanReadableCopyright</key>
	<string>Copyright (c) $(xml "$publisher").</string>
EOF
}

# The top-level keys of the plist entries in file $1, one a line: a key inside a nested <dict>
# (a CFBundleURLTypes entry's, say) is not one.
top_keys() {
    # A fragment with no keys at all (empty, or only a comment) has none: grep's "no match" is
    # not an error here.
    { grep -oE '<key>[^<]*</key>|</?dict[[:space:]]*>' "$1" || true; } \
        | awk '/^<dict/ { depth++; next } /^<\/dict/ { depth--; next } depth == 0'
}

# Before the build, so a mistake fails in seconds: a repeated key is not caught by plutil -lint,
# and which copy macOS reads is not defined.
if [ -n "$plist_extra" ]; then
    repeated="$(top_keys "$plist_extra" | sort | uniq -d)"
    if [ -n "$repeated" ]; then
        echo "--plist-extra $plist_extra has these keys more than once:" >&2
        echo "$repeated" >&2
        exit 1
    fi
    repeated="$(comm -12 <(plist_head | grep -o '<key>[^<]*</key>' | sort) \
        <(top_keys "$plist_extra" | sort))"
    if [ -n "$repeated" ]; then
        echo "--plist-extra $plist_extra repeats keys this script writes:" >&2
        echo "$repeated" >&2
        exit 1
    fi
fi

for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release -p "$package" --bin "$bin" --target "$target"
done

mkdir -p "$out"
app="$out/$name.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create \
    "target/aarch64-apple-darwin/release/$bin" \
    "target/x86_64-apple-darwin/release/$bin" \
    -output "$app/Contents/MacOS/$bin"

if [ -n "$icns" ]; then
    cp "$icns" "$app/Contents/Resources/$id.icns"
else
    iconset="$(mktemp -d)/$id.iconset"
    mkdir -p "$iconset"
    for size in 16 32 128 256 512; do
        sips -z "$size" "$size" "$png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
        double=$((size * 2))
        sips -z "$double" "$double" "$png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
    done
    iconutil -c icns "$iconset" -o "$app/Contents/Resources/$id.icns"
fi

for file in $files; do
    cp "$file" "$app/Contents/Resources/"
done
if [ -n "$assets" ]; then
    # Without a trailing slash, BSD cp -R copies the folder itself, not only its contents.
    cp -R "${assets%/}" "$app/Contents/Resources/"
fi
# The third-party notices of the libraries compiled in, as in every package of the app.
bash "$(dirname "$0")/add-notices.sh" "$app/Contents/Resources"

plist="$app/Contents/Info.plist"
plist_head > "$plist"
if [ -n "$plist_extra" ]; then
    cat "$plist_extra" >> "$plist"
    # $(...) drops a trailing newline, so this is empty when the file ends with one.
    [ -z "$(tail -c 1 "$plist_extra")" ] || echo >> "$plist"
fi
printf '</dict>\n</plist>\n' >> "$plist"
plutil -lint "$plist"
codesign --force --deep --sign - "$app"

zip="$out/$name-$version-macos-universal.zip"
rm -f "$zip"
ditto -c -k --keepParent "$app" "$zip"
lipo -info "$app/Contents/MacOS/$bin"
echo "packaged $zip"
