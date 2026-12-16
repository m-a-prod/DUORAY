#!/bin/sh
# Builds dist/DUORAY-<version>-macos-<arch>.dmg with DUORAY.app inside
# (duoray, duoray-helper and the official xray in Contents/MacOS).
# Runs on macOS (the GitHub Actions macos runners). The app is not signed or
# notarized: on first start the user opens it with right click → Open.
#
# Usage: packaging/macos/build.sh [aarch64|x86_64]   (default: this machine)
# Building the embedded DUOTUN netstack requires Go with cgo and Clang.
# MACOS_MIN=10.15 builds for an older macOS (a test build for old Intel Macs;
# the bundled xray is built with a Go that officially wants macOS 11).
set -eu
cd "$(dirname "$0")/../.."

ARCH=${1:-$(uname -m)}
[ "$ARCH" = arm64 ] && ARCH=aarch64
# The newest stable xray-core (wintun and the geo databases come in its
# archive); XRAY_VERSION=vX.Y.Z pins one.
. packaging/latest.sh
XRAY_VERSION=${XRAY_VERSION:-$(latest_xray)}
case "$ARCH" in
    aarch64) XRAY_ZIP=Xray-macos-arm64-v8a.zip ;;
    x86_64) XRAY_ZIP=Xray-macos-64.zip ;;
    *) echo "unsupported arch: $ARCH (aarch64|x86_64)" >&2; exit 1 ;;
esac
TARGET=$ARCH-apple-darwin
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/duoray-gui/Cargo.toml | head -1)
WORK=packaging/macos/work-$ARCH
APP=$WORK/DUORAY.app
MACOS_MIN=${MACOS_MIN:-11.0}
if [ "$MACOS_MIN" = 11.0 ]; then
    OUT=dist/DUORAY-$VERSION-macos-$ARCH.dmg
else
    OUT=dist/DUORAY-$VERSION-macos$MACOS_MIN-$ARCH.dmg
fi

# Match the oldest macOS we claim in Info.plist.
export MACOSX_DEPLOYMENT_TARGET=$MACOS_MIN
cargo build --release --target "$TARGET" -p duoray-gui -p duoray-helper
BIN=target/$TARGET/release

rm -rf "$WORK"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" dist
XRAY_SHA256=$(xray_sha256 "$XRAY_VERSION" "$XRAY_ZIP")
curl -fsSL --retry 3 --retry-delay 5 --connect-timeout 20 --max-time 600 -o "$WORK/xray.zip" "https://github.com/XTLS/Xray-core/releases/download/$XRAY_VERSION/$XRAY_ZIP"
echo "$XRAY_SHA256  $WORK/xray.zip" | shasum -a 256 -c -
unzip -q "$WORK/xray.zip" -d "$WORK/xray"

install -m 755 "$BIN/duoray" "$BIN/duoray-helper" "$WORK/xray/xray" "$APP/Contents/MacOS/"
install -m 644 "$WORK/xray/geoip.dat" "$WORK/xray/geosite.dat" "$APP/Contents/MacOS/"
install -m 644 "$WORK/xray/LICENSE" "$APP/Contents/Resources/LICENSE-xray.txt"
install -m 644 ../DUOTUN/netstack/LICENSES.txt "$APP/Contents/Resources/LICENSE-netstack.txt"
install -m 644 LICENSE LICENSE-EXCEPTION.md THIRD-PARTY-NOTICES.md THIRD-PARTY-CRATES.txt "$APP/Contents/Resources/"

# Reuse the two paths and their original placement at every resolution.
# On macOS 26, a solid rounded tile acquires an extra bevel on the grey D.
# A subtle gradient keeps the mark flat in Finder and the Dock.
ICONSET=$WORK/duoray.iconset
mkdir -p "$ICONSET"
MARK=$(xmllint --xpath '/*[local-name()="svg"]/*[local-name()="g"]' crates/duoray-gui/ui/assets/duoray-icon.svg)
cat > "$WORK/duoray.svg" <<EOF
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
  <defs>
    <linearGradient id="background" x2="100%" y2="100%">
      <stop offset="0" stop-color="#302d37"/>
      <stop offset="1" stop-color="#1c1923"/>
    </linearGradient>
  </defs>
  <rect width="256" height="256" rx="56" fill="url(#background)"/>
  $MARK
</svg>
EOF
for s in 16 32 128 256 512; do
    retina=$((s * 2))
    sips -s format png -z "$s" "$s" "$WORK/duoray.svg" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
    sips -s format png -z "$retina" "$retina" "$WORK/duoray.svg" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/duoray.icns"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>DUORAY</string>
    <key>CFBundleDisplayName</key><string>DUORAY</string>
    <key>CFBundleIdentifier</key><string>space.dualizm.duoray</string>
    <key>CFBundleVersion</key><string>$VERSION</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleExecutable</key><string>duoray</string>
    <key>CFBundleIconFile</key><string>duoray</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>LSMinimumSystemVersion</key><string>$MACOS_MIN</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSHumanReadableCopyright</key><string>© 2026 DUALIZM. GNU GPL v3.</string>
</dict>
</plist>
EOF

# Sign nested code first so that the sandboxed extension keeps its own
# entitlements. Ad-hoc signatures still require first-launch approval.
for item in duoray-helper xray geoip.dat geosite.dat; do
    codesign --force --sign "${DUORAY_SIGN_IDENTITY:--}" "$APP/Contents/MacOS/$item"
done
case "$MACOS_MIN" in
    10.*) codesign --force --sign "${DUORAY_SIGN_IDENTITY:--}" "$APP" ;;
    *) packaging/macos/embed-widgets.sh "$APP" "$ARCH" ;;
esac

# The disk image: the app plus a link to /Applications to drag it onto.
mkdir -p "$WORK/dmg"
cp -R "$APP" "$WORK/dmg/"
ln -s /Applications "$WORK/dmg/Applications"
rm -f "$OUT"
hdiutil create -volname DUORAY -srcfolder "$WORK/dmg" -ov -format UDZO "$OUT" >/dev/null
ls -la "$OUT"
