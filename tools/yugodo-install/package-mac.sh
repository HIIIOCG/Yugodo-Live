#!/bin/bash
# Build the Yugodo macOS (Apple Silicon) package: "Yugodo Live.app" in a zip.
#
#   bash tools/yugodo-install/package-mac.sh [--no-build] [--out-dir DIR]
#       [--sign "Developer ID Application: …"] [--notary-profile NAME]
#
# Output (not in git): prototype/yugodo/target/package/Yugodo-macos-arm64.zip (+ .sha256)
#
# Same public contents as package.ps1 (Windows), laid out as an app bundle:
#
#   Yugodo Live.app/Contents/MacOS/yugodo, yugodo-mcp
#   Yugodo Live.app/Contents/MacOS/models -> ../Resources/models
#       (the viewer looks for `models` next to the executable; scenes,
#        workspaces and preferences are found next to the real models folder)
#   Yugodo Live.app/Contents/Resources/models, scenes, workspaces/default,
#       motion-assets, features, skill, VERSION.txt
#
# Everything that is not code lives in Resources: codesign treats files in
# MacOS/ as code. The signed app writes its workspaces to
# ~/Library/Application Support/Yugodo Live (settings.rs window_workspaces).
# Signing: ad hoc by default (runs only on the Mac that built it). With --sign
# the app is signed with that Developer ID (hardened runtime, timestamp); with
# --notary-profile it is also sent to Apple's notary service (a profile made
# once with `xcrun notarytool store-credentials NAME`) and the ticket stapled,
# so Gatekeeper opens it on any Mac without the "damaged" warning.
set -euo pipefail

repo="$(cd "$(dirname "$0")/../.." && pwd)"
viewer="$repo/prototype/yugodo"
out_dir="$viewer/target/package"
build=1
sign_id=""
notary=""
while [ $# -gt 0 ]; do
    case "$1" in
        --no-build) build=0 ;;
        --out-dir) out_dir="$2"; shift ;;
        --sign) sign_id="$2"; shift ;;
        --notary-profile) notary="$2"; shift ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
    shift
done
step() { echo "[package-mac] $*"; }

[ "$(uname -s)" = Darwin ] || { echo "run this on macOS" >&2; exit 1; }

if [ "$build" = 1 ]; then
    # The release package: build.rs stamps the channel (src/build_info.rs);
    # release = label "Yugodo vX.Y.Z 正式版", ports 4191-4206.
    step "cargo build --profile dist --locked (prototype/yugodo), YUGODO_CHANNEL=release"
    (cd "$viewer" && YUGODO_CHANNEL=release cargo build --profile dist --locked --bin yugodo --bin yugodo-mcp)
fi
for bin in yugodo yugodo-mcp; do
    [ -x "$viewer/target/dist/$bin" ] || { echo "missing $viewer/target/dist/$bin; build first" >&2; exit 1; }
done
# Never ship a development or test build (also with --no-build).
identity=$("$viewer/target/dist/yugodo-mcp" --identity)
case "$identity" in
    *'"channel":"release"'*) step "build: $identity" ;;
    *) echo "target/dist/yugodo-mcp is not a release build ($identity); rebuild with YUGODO_CHANNEL=release" >&2; exit 1 ;;
esac

stage="$out_dir/stage"
app="$stage/Yugodo Live.app"
zip="$out_dir/Yugodo-macos-arm64.zip"
rm -rf "$stage"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
res="$app/Contents/Resources"

# Git-tracked data only, so models/private, caches and preferences never get in.
copy_tracked() { # <repo path> <path under Resources>
    local from="$1" to="$2" rel dst n=0
    while IFS= read -r rel; do
        [ -n "$rel" ] || continue
        case "/$rel/" in */private/*) echo "refusing to package a private file: $rel" >&2; exit 1 ;; esac
        [ -f "$repo/$rel" ] || continue
        # Left out of the package (kept in the dev repo for tests): the first two are not redistributable
        # (see prototype/yugodo/scenes/SOURCES.md: Unsplash / IKEA textures, no licence file);
        # hubs-surrounded-lake (7.5 MB) is left out to keep the download small.
        case "$rel" in prototype/yugodo/scenes/shapespark-example-room/*|prototype/yugodo/scenes/ipoly3d-concert-stage/*|prototype/yugodo/scenes/hubs-surrounded-lake/*) continue ;; esac
        if [ "${from%/}" = "$from" ]; then dst="$res/$to"; else dst="$res/$to${rel#"$from"}"; fi
        mkdir -p "$(dirname "$dst")"
        cp "$repo/$rel" "$dst"
        n=$((n + 1))
    done < <(git -C "$repo" -c core.quotepath=off ls-files -- "$from")
    count=$((count + n))
}
count=0
copy_tracked prototype/yugodo/models/vroid-hairsample-female/ models/vroid-hairsample-female/
copy_tracked prototype/yugodo/models/SOURCES.md models/SOURCES.md
copy_tracked prototype/yugodo/scenes/ scenes/
copy_tracked prototype/yugodo/workspaces/default/ workspaces/default/
copy_tracked prototype/motion-assets/chatvrm-idle-loop/ motion-assets/chatvrm-idle-loop/
copy_tracked prototype/motion-assets/SOURCES.md motion-assets/SOURCES.md
mkdir -p "$res/features" "$res/skill"
find "$viewer/features" -maxdepth 1 -type f \( -name '*.md' -o -name '*.json' \) -exec cp {} "$res/features/" \;
cp -R "$repo/tools/yugodo-install/skill/." "$res/skill/"
step "copied $count data files"

cp "$viewer/target/dist/yugodo" "$viewer/target/dist/yugodo-mcp" "$app/Contents/MacOS/"
ln -s ../Resources/models "$app/Contents/MacOS/models"
cp "$viewer/assets/app-icon/yugodo.icns" "$res/yugodo.icns"  # App icon, made by docs/brand/2026-12-11/make_assets.py

commit="$(git -C "$repo" rev-parse --short HEAD)"
version="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$viewer/Cargo.toml" | head -n 1)"
dirty=""
[ -z "$(git -C "$repo" status --porcelain -- prototype/yugodo/src)" ] || dirty=" (+ uncommitted changes in prototype/yugodo/src)"
printf 'Yugodo macOS arm64 package\nversion %s\nbuilt from commit %s%s\npackaged %s\n' "${version:-0.0.0}" "$commit" "$dirty" "$(date '+%Y-%m-%d %H:%M')" > "$res/VERSION.txt"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Yugodo Live</string>
  <key>CFBundleDisplayName</key><string>Yugodo Live</string>
  <key>CFBundleIdentifier</key><string>live.yugodo.viewer</string>
  <key>CFBundleExecutable</key><string>yugodo</string>
  <key>CFBundleIconFile</key><string>yugodo</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version:-0.0.0}</string>
  <key>CFBundleVersion</key><string>${commit}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# AppleDouble files (._*) break the one-VRM check and the signature.
xattr -cr "$app"
if [ -n "$sign_id" ]; then
    step "signing with $sign_id"
    # Inner executable first, then the bundle (whose main executable is yugodo).
    codesign --force --options runtime --timestamp --sign "$sign_id" "$app/Contents/MacOS/yugodo-mcp"
    codesign --force --options runtime --timestamp --sign "$sign_id" "$app"
else
    [ -z "$notary" ] || { echo "--notary-profile needs --sign" >&2; exit 1; }
    codesign --force --deep --sign - "$app"
fi
codesign --verify --deep --strict "$app"

rm -f "$zip" "$zip.sha256"
(cd "$stage" && ditto -c -k --norsrc --noextattr --keepParent "Yugodo Live.app" "$zip")
if [ -n "$notary" ]; then
    step "notarising (xcrun notarytool, profile $notary)"
    xcrun notarytool submit "$zip" --keychain-profile "$notary" --wait --timeout 30m
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    rm -f "$zip"
    (cd "$stage" && ditto -c -k --norsrc --noextattr --keepParent "Yugodo Live.app" "$zip")
fi
if [ -n "$sign_id" ]; then
    spctl --assess --type execute --verbose=2 "$app" || step "warning: Gatekeeper does not accept the app yet (not notarised?)"
fi

# Check: no private files, required entries there, exactly the one public VRM.
names="$(unzip -Z1 "$zip")"
if grep -Eq '(^|/)private(/|$)' <<<"$names"; then rm -f "$zip"; echo "private files ended up in the zip" >&2; exit 1; fi
for need in "Yugodo Live.app/Contents/MacOS/yugodo" "Yugodo Live.app/Contents/MacOS/yugodo-mcp" \
            "Yugodo Live.app/Contents/Resources/skill/SKILL.md" "Yugodo Live.app/Contents/Resources/features/README.md" \
            "Yugodo Live.app/Contents/Resources/workspaces/default/workspace.json" \
            "Yugodo Live.app/Contents/Resources/motion-assets/chatvrm-idle-loop/idle_loop.vrma"; do
    grep -qxF "$need" <<<"$names" || { echo "zip is missing $need" >&2; exit 1; }
done
vrms="$(grep -E '\.vrm$' <<<"$names" || true)"
[ "$vrms" = "Yugodo Live.app/Contents/Resources/models/vroid-hairsample-female/HairSample_Female.vrm" ] \
    || { echo "zip must hold only HairSample_Female.vrm, got: $vrms" >&2; exit 1; }

hash="$(shasum -a 256 "$zip" | cut -d' ' -f1)"
echo "$hash  Yugodo-macos-arm64.zip" > "$zip.sha256"
step "ok: $zip ($(du -h "$zip" | cut -f1), $(wc -l <<<"$names" | tr -d ' ') entries)"
step "sha256 $hash"
