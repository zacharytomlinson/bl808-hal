#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
cargo rustc --release --offline --locked -- -C "link-arg=-T$PWD/memory.x"
artifact=peripherals
if [[ -n ${BL808_FLASH_SCRATCH:-} ]]; then
    artifact=peripherals-scratch
fi
mkdir -p images
cp "${CARGO_TARGET_DIR:-target}/riscv32imafc-unknown-none-elf/release/bl808-hal-qualification" "images/$artifact.elf"
python3 image.py pack "images/$artifact.elf" "images/$artifact.bin"
bin="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | awk '/^host:/ {print $2}')/bin"
python3 audit.py "images/$artifact.elf" "images/$artifact.bin" "$bin/llvm-objdump"
