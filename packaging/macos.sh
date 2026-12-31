#!/bin/bash
# Build BaudBench.app for Apple silicon and Intel, and put it on a disk image:
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin
#   packaging/macos.sh
# It also builds the probe firmware, see packaging/firmware.sh for what that needs.
#
# The app is signed ad hoc unless SIGN_ID names a Developer ID. It is not notarized.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
targets=(aarch64-apple-darwin x86_64-apple-darwin)
out=target/macos
dmg="$out/BaudBench-$version-macos.dmg"
app="$out/image/BaudBench.app"

packaging/firmware.sh

export MACOSX_DEPLOYMENT_TARGET=11.0
# Panic messages would otherwise name the folders of whoever built this.
export RUSTFLAGS="--remap-path-prefix=$PWD=baudbench --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$HOME=home"
cargo build --release --locked "${targets[@]/#/--target=}" \
    -p baudbench -p bbench-ingest -p bbench-probe-sigrok -p bbench-probe-digilent

rm -rf "$out/image" "$dmg"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# Workers and plugins are looked for next to the app's own binary.
for f in baudbench bbench bbench-probe-sigrok libbbench_probe_digilent.dylib; do
    lipo -create -output "$app/Contents/MacOS/$f" "target/${targets[0]}/release/$f" "target/${targets[1]}/release/$f"
    strip -x "$app/Contents/MacOS/$f"
done
install_name_tool -id @rpath/libbbench_probe_digilent.dylib "$app/Contents/MacOS/libbbench_probe_digilent.dylib" 2>/dev/null
cp -R target/firmware "$app/Contents/Resources/firmware"
if grep -raqF "$HOME" "$app"; then
    echo "The app contains the path of your home folder:" >&2
    grep -ralF "$HOME" "$app" >&2
    exit 1
fi
# macOS 26 and later use the layered icon in Assets.car, older versions the other.
cp host/desktop-app/icon/out/{BaudBench.icns,Assets.car} "$app/Contents/Resources/"
cp LICENSE-MIT LICENSE-APACHE "$app/Contents/Resources/"
python3 packaging/licenses.py "${targets[@]}" > "$app/Contents/Resources/THIRD-PARTY-LICENSES.txt"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>io.github.fivevoltfizz.baudbench</string>
    <key>CFBundleName</key><string>BaudBench</string>
    <key>CFBundleExecutable</key><string>baudbench</string>
    <key>CFBundleIconFile</key><string>BaudBench</string>
    <key>CFBundleIconName</key><string>BaudBench</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
    <key>CFBundleVersion</key><string>${version%%-*}</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key><string>BaudBench connects to probes on your network.</string>
    <key>NSRemovableVolumesUsageDescription</key><string>BaudBench puts its firmware on boards that show up as a drive.</string>
</dict>
</plist>
PLIST

for f in bbench bbench-probe-sigrok libbbench_probe_digilent.dylib; do
    codesign --force --sign "${SIGN_ID:--}" "$app/Contents/MacOS/$f"
done
codesign --force --sign "${SIGN_ID:--}" "$app"
codesign --verify --strict --deep "$app"

ln -s /Applications "$out/image/Applications"
hdiutil create -quiet -volname BaudBench -srcfolder "$out/image" -format UDZO "$dmg"
(cd "$out" && shasum -a 256 "$(basename "$dmg")" | tee "$(basename "$dmg").sha256")
