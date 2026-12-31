#!/bin/bash
# Build the Windows installer, and a zip of the same files, into target/windows.
# Run it in Git Bash. It needs NSIS (https://nsis.sourceforge.io), Python, and the
# firmware images of this version in target/firmware, see packaging/firmware.sh.
#
# PYTHON and MAKENSIS name those programs if they are not where they usually are.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml | tr -d '\r')
target=x86_64-pc-windows-msvc
out=target/windows
name=BaudBench-$version-windows-x64
makensis=${MAKENSIS:-/c/Program Files (x86)/NSIS/makensis.exe}

for f in bbench-rp2040.uf2 bbench-rp2350.uf2 bbench-esp32s3.bin bbench-esp32s3-uart.bin; do
    if ! grep -aqF "$version" "target/firmware/$f"; then
        echo "target/firmware/$f is missing or not from $version" >&2
        exit 1
    fi
done

# No separate Visual C++ runtime, and no folder names of whoever built this in panic messages.
home=$(cygpath -w "$HOME")
sep=$'\x1f'
flags="-Ctarget-feature=+crt-static"
flags+="$sep--remap-path-prefix=$home=home"
flags+="$sep--remap-path-prefix=$(cygpath -w "${CARGO_HOME:-$HOME/.cargo}")=cargo"
flags+="$sep--remap-path-prefix=$(cygpath -w "$PWD")=baudbench"
CARGO_ENCODED_RUSTFLAGS=$flags cargo build --release --locked --target $target --target-dir $out \
    -p baudbench -p bbench-ingest -p bbench-probe-sigrok -p bbench-probe-digilent

rm -rf "${out:?}/$name" "$out/$name.zip"* "$out/$name-setup.exe"* "$out/art"
mkdir -p "$out/$name" "$out/art"
cp "$out/$target/release/"{baudbench.exe,bbench.exe,bbench-probe-sigrok.exe,bbench_probe_digilent.dll} "$out/$name/"
cp LICENSE-MIT LICENSE-APACHE "$out/$name/"
cp -R target/firmware "$out/$name/firmware"
# The firmware folders ask for other toolchains, which reading their licenses does not need.
RUSTUP_TOOLCHAIN=stable PYTHONUTF8=1 "${PYTHON:-python}" packaging/licenses.py $target > "$out/$name/THIRD-PARTY-LICENSES.txt"
if grep -raqF "$home" "$out/$name"; then
    echo "The package contains the path of your home folder" >&2
    exit 1
fi

# The picture beside the first and last page: the icon on the app's own near-black.
powershell -NoProfile -Command '
    Add-Type -AssemblyName System.Drawing
    $icon = [Drawing.Image]::FromFile((Resolve-Path "host/desktop-app/icon/out/hicolor/256x256/apps/org.baudbench.app.png"))
    $side = New-Object Drawing.Bitmap 328, 628, ([Drawing.Imaging.PixelFormat]::Format24bppRgb)
    $g = [Drawing.Graphics]::FromImage($side)
    $g.InterpolationMode = "HighQualityBicubic"
    $g.Clear([Drawing.Color]::FromArgb(10, 10, 10))
    $g.DrawImage($icon, 64, 214, 200, 200)
    $side.Save((Join-Path (Resolve-Path "target/windows/art") "side.bmp"), [Drawing.Imaging.ImageFormat]::Bmp)
'

root=$(cygpath -w "$PWD/$out")
MSYS2_ARG_CONV_EXCL='*' "$makensis" /V2 /WX \
    "/DVERSION=$version" "/DNUMBERS=${version%%-*}.0" \
    "/DSOURCE=$root\\$name" "/DART=$root\\art" \
    "/DICON=$(cygpath -w "$PWD/host/desktop-app/icon/out/BaudBench.ico")" \
    "/DOUTPUT=$root\\$name-setup.exe" \
    "$(cygpath -w "$PWD/packaging/windows.nsi")"

cd "$out"
# PowerShell's own zip command writes backslashes, which other systems do not understand.
"$(cygpath "$SYSTEMROOT")/System32/tar.exe" -a -cf "$name.zip" "$name"
for f in "$name-setup.exe" "$name.zip"; do
    sha256sum "$f" | sed 's/ \*/  /' | tee "$f.sha256"
done
