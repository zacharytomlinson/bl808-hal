#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
host="$(rustc -vV | awk '/^host:/ {print $2}')"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cargo test --offline --locked --target "$host"
cargo check --offline --locked --target riscv32imafc-unknown-none-elf --features wlan
rustc --edition=2021 tools/peripheral_model.rs -o "$work/peripherals"
"$work/peripherals"
rustc --edition=2021 -Aunused_imports tools/mac_model.rs -o "$work/mac"
"$work/mac"
rustc --edition=2021 -Aunused_imports --cfg 'feature="power-survey"' tools/mac_model.rs -o "$work/mac-power"
"$work/mac-power"
qualification/build.sh
