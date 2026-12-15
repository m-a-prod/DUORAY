#!/bin/sh
# Builds DUORAY for Linux and lays it out as installed (the same paths as
# install.sh), under packaging/linux/root-<arch>/. The packages (rpm, deb, the
# tarball AUR uses) are made from this tree by packages.sh.
#
# Usage: packaging/linux/stage.sh [x86_64|aarch64]   (default: this machine)
# Needs: rustup target for <arch>-unknown-linux-gnu, zig, cargo-zigbuild,
# Go with cgo, a target C compiler and curl.
set -eu
cd "$(dirname "$0")/../.."

ARCH=${1:-$(uname -m)}
# The newest stable xray-core (wintun and the geo databases come in its
# archive); XRAY_VERSION=vX.Y.Z pins one.
. packaging/latest.sh
XRAY_VERSION=${XRAY_VERSION:-$(latest_xray)}
case "$ARCH" in
    x86_64) XRAY_ZIP=Xray-linux-64.zip ;;
    aarch64|arm64) ARCH=aarch64; XRAY_ZIP=Xray-linux-arm64-v8a.zip ;;
    *) echo "unsupported arch: $ARCH (x86_64|aarch64)" >&2; exit 1 ;;
esac
# Old glibc on purpose: binaries built against it run on any newer one.
TARGET=$ARCH-unknown-linux-gnu
GLIBC=2.28
CACHE=packaging/linux/cache
ROOT=packaging/linux/root-$ARCH

cargo zigbuild --release --target "$TARGET.$GLIBC" -p duoray-gui -p duoray-helper
BIN=target/$TARGET/release

mkdir -p "$CACHE"
XRAY_SHA256=$(xray_sha256 "$XRAY_VERSION" "$XRAY_ZIP")
if [ ! -f "$CACHE/$XRAY_ZIP" ] || ! echo "$XRAY_SHA256  $CACHE/$XRAY_ZIP" | sha256sum -c - >/dev/null 2>&1; then
    curl -fsSL --retry 3 --retry-delay 5 --connect-timeout 20 --max-time 600 -o "$CACHE/$XRAY_ZIP" "https://github.com/XTLS/Xray-core/releases/download/$XRAY_VERSION/$XRAY_ZIP"
    echo "$XRAY_SHA256  $CACHE/$XRAY_ZIP" | sha256sum -c -
fi
rm -rf "$CACHE/xray-$ARCH"
python3 -c "import sys,zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])" "$CACHE/$XRAY_ZIP" "$CACHE/xray-$ARCH"

rm -rf "$ROOT"
install -Dm755 "$BIN/duoray" "$ROOT/usr/lib/duoray/duoray"
install -Dm755 "$BIN/duoray-helper" "$ROOT/usr/libexec/duoray/duoray-helper"
# xray and its databases next to duoray: that is where the app looks first.
install -Dm755 "$CACHE/xray-$ARCH/xray" "$ROOT/usr/lib/duoray/xray"
install -Dm644 -t "$ROOT/usr/lib/duoray" "$CACHE/xray-$ARCH/geoip.dat" "$CACHE/xray-$ARCH/geosite.dat"
install -Dm644 "$CACHE/xray-$ARCH/LICENSE" "$ROOT/usr/share/licenses/duoray/LICENSE-xray.txt"
install -d "$ROOT/usr/bin"
ln -sfn ../lib/duoray/duoray "$ROOT/usr/bin/duoray"
install -Dm644 packaging/linux/duoray.desktop "$ROOT/usr/share/applications/duoray.desktop"
install -Dm644 crates/duoray-gui/assets/duoray-256.png "$ROOT/usr/share/icons/hicolor/256x256/apps/duoray.png"
install -Dm644 ../DUOTUN/netstack/LICENSES.txt "$ROOT/usr/share/licenses/duoray/LICENSE-netstack.txt"
install -Dm644 -t "$ROOT/usr/share/licenses/duoray" LICENSE LICENSE-EXCEPTION.md THIRD-PARTY-NOTICES.md THIRD-PARTY-CRATES.txt
echo "staged $ROOT"
