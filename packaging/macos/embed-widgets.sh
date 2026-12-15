#!/bin/sh
# Embed WidgetKit in a staged macOS app and sign inside-out. Xcode extracts
# App Intents metadata. Command Line Tools alone can build the Link variant.
set -eu
APP=$(cd "$1" && pwd)
ARCH=$2
case "$ARCH" in
    aarch64|arm64) ARCH=arm64 ;;
    x86_64) ;;
    *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
esac
cd "$(dirname "$0")/widgets"
GUI=../../../crates/duoray-gui
CONTENTS=$APP/Contents
VERSION=$(plutil -extract CFBundleShortVersionString raw "$CONTENTS/Info.plist")
BUILD_VERSION=$(plutil -extract CFBundleVersion raw "$CONTENTS/Info.plist")
EXT=$CONTENTS/PlugIns/DUORAYWidgets.appex
LIB=$CONTENTS/Frameworks/libDUORAYWidgets.dylib
BUILD=$(mktemp -d)
trap 'rm -rf "$BUILD"' EXIT
unset MACOSX_DEPLOYMENT_TARGET
IDENTITY=${DUORAY_SIGN_IDENTITY:--}
FLAGS=
WIDGET_ENTITLEMENTS=Widget.entitlements
set --
if [ "$IDENTITY" = - ]; then
    FLAGS=LOCAL_SIGNING
    WIDGET_ENTITLEMENTS=Widget-Local.entitlements
    set -- -D "$FLAGS"
fi

mkdir -p "$CONTENTS/Frameworks" "$CONTENTS/PlugIns"
if xcrun --find appintentsmetadataprocessor >/dev/null 2>&1; then
    # Use Apple's standard app-extension build phase for metadata generation.
    xcodebuild -project DUORAYWidgets.xcodeproj -target DUORAYWidgets -configuration Release \
        -sdk macosx -arch "$ARCH" CODE_SIGNING_ALLOWED=NO ONLY_ACTIVE_ARCH=NO SWIFT_ACTIVE_COMPILATION_CONDITIONS="$FLAGS" \
        OBJROOT="$BUILD/obj" SYMROOT="$BUILD/products" CONFIGURATION_BUILD_DIR="$BUILD/out" build
    ditto "$BUILD/out/DUORAYWidgets.appex" "$EXT"
    test -d "$EXT/Contents/Resources/Metadata.appintents"
else
    echo "Building WidgetKit with Command Line Tools (Link actions)"
    mkdir -p "$EXT/Contents/MacOS"
    cp Info.plist "$EXT/Contents/"
    xcrun swiftc -O -whole-module-optimization -parse-as-library -application-extension \
        -target "$ARCH-apple-macosx14.0" -module-name DUORAYWidgets "$@" -D WIDGET_LINKS \
        -Xlinker -e -Xlinker _NSExtensionMain \
        Shared.swift State.swift Views.swift Widgets.swift -o "$EXT/Contents/MacOS/DUORAYWidgets"
    set -- "$@" -D WIDGET_LINKS
fi

xcrun swiftc -O -whole-module-optimization -target "$ARCH-apple-macosx11.0" -parse-as-library \
    -emit-library -module-name DUORAYWidgetBridge -Xlinker -install_name \
    -Xlinker '@rpath/libDUORAYWidgets.dylib' -D DESKTOP "$@" \
    Shared.swift State.swift Views.swift Desktop.swift Bridge.swift -o "$LIB"

RES=$EXT/Contents/Resources
mkdir -p "$RES/Flags"
cp "$GUI"/assets/flags/*.svg "$RES/Flags/"
cp "$GUI"/assets/NOTICE.md "$RES/Flags/"
cp "$GUI"/ui/assets/logo-*.svg "$RES/"
cp -R en.lproj ru.lproj "$RES/"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$EXT/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$BUILD_VERSION" "$EXT/Contents/Info.plist"
plutil -replace CFBundleURLTypes -json '[{"CFBundleURLName":"space.dualizm.duoray.widgets","CFBundleTypeRole":"Viewer","CFBundleURLSchemes":["duoray-widget"]}]' "$CONTENTS/Info.plist"

if [ -n "${DUORAY_APP_PROFILE:-}" ]; then
    cp "$DUORAY_APP_PROFILE" "$CONTENTS/embedded.provisionprofile"
fi
if [ -n "${DUORAY_WIDGET_PROFILE:-}" ]; then
    cp "$DUORAY_WIDGET_PROFILE" "$EXT/Contents/embedded.provisionprofile"
fi
codesign --force --sign "$IDENTITY" "$LIB"
codesign --force --sign "$IDENTITY" --entitlements "$WIDGET_ENTITLEMENTS" "$EXT"
if [ "$IDENTITY" = - ]; then
    codesign --force --sign - "$APP"
else
    codesign --force --sign "$IDENTITY" --entitlements App.entitlements "$APP"
fi
codesign --verify --strict --deep "$APP"
