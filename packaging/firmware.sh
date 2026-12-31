#!/bin/bash
# Build the probe firmware that the app puts on boards, into target/firmware:
#   rustup target add thumbv6m-none-eabi thumbv8m.main-none-eabihf
#   cargo install espup espflash --locked && espup install --targets esp32s3
#   packaging/firmware.sh
set -euo pipefail
cd "$(dirname "$0")/.."

out=$PWD/target/firmware
rm -rf "$out"
mkdir -p "$out"
# Panic messages would otherwise name the folders of whoever built this.
remap="--remap-path-prefix=$PWD=baudbench --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$HOME=home"

(
    cd fw/targets/rp2040
    export RUSTFLAGS="$remap"
    cargo rp2040 --locked
    cargo rp2350 --locked
)
for pair in rp2040:thumbv6m-none-eabi rp2350:thumbv8m.main-none-eabihf; do
    chip=${pair%%:*}
    cargo run -q --locked -p bbench-flash --example uf2 -- "$chip" \
        "fw/targets/rp2040/target/${pair#*:}/release/bbench-fw-rp2040" "$out/bbench-$chip.uf2"
done

(
    # shellcheck source=/dev/null
    . "${ESP_ENV:-$HOME/export-esp.sh}"
    cd fw/targets/esp32s3
    # This replaces the flags in .cargo/config.toml, so repeat them.
    export RUSTFLAGS="-C link-arg=-nostartfiles $remap"
    image() {
        espflash save-image --chip esp32s3 --flash-size 4mb --merge --skip-padding \
            target/xtensa-esp32s3-none-elf/release/bbench-fw-esp32s3 "$out/$1"
    }
    cargo build --release --locked
    image bbench-esp32s3.bin
    cargo build --release --locked --features uart-link
    image bbench-esp32s3-uart.bin
)
ls -l "$out"
