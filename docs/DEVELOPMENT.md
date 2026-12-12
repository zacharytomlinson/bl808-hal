# Reproducible builds and licensing

The verified toolchain is `nightly-2026-06-30`, Rust `096694416a41840709140eb0fd0ca193d1a3e6ba`, with LLVM 22.1.8, on Linux x86-64. Use GNU binutils for `nm` and `readelf`, Python 3 and zlib for packaging, and `qemu-riscv32-static` for the separate Phase 3 loader and startup fixtures. The verified packer used zlib 1.3 and the fixtures ran on QEMU 8.2.2. Keep the checked-in lockfiles and the pinned Ox64 boot header. ELF debug metadata can include the checkout path.

For the checkout at `$HOME/PersonalCode/bl808-hal`, these commands work from any directory:

```sh
rustup toolchain install nightly-2026-06-30 --profile minimal \
    -c rust-src -c llvm-tools-preview -t riscv32imafc-unknown-none-elf
cargo +nightly-2026-06-30 fetch --locked \
    --manifest-path "$HOME/PersonalCode/bl808-hal/qualification/Cargo.toml"
RUSTUP_TOOLCHAIN=nightly-2026-06-30 "$HOME/PersonalCode/bl808-hal/check.sh"
```

The generated qualification image is `$HOME/PersonalCode/bl808-hal/qualification/images/peripherals.bin`. Scratch erase/program checks require the explicit board setting in the bench procedure. [Physical procedure](BENCH.md)

For a local lab checkout at `$HOME/inc/bl808-phase3-hal`, keep the SDK archive at the adjacent path under `$HOME/inc/M1s_BL808_SDK`. Prime the locked application dependency cache and run both variants:

```sh
cargo +nightly-2026-06-30 fetch --locked \
    --manifest-path "$HOME/inc/bl808-phase3-hal/Cargo.toml"
RUSTUP_TOOLCHAIN=nightly-2026-06-30 "$HOME/inc/bl808-phase3-hal/check.sh"
```

The HAL source in this repository has no project-wide license notice at this revision. The Ox64 boot profile carries its own bundled MIT notice and original-source attribution. The locked `embedded-storage` dependency declares MIT or Apache-2.0. The optional WLAN build links an externally supplied Bouffalo PHY/RF archive. It remains under the applicable SDK/archive terms and is absent from the HAL repository. [Boot profile and bundled notice](../qualification/boot/README.md) · [embedded-storage 0.3.1 metadata](https://crates.io/crates/embedded-storage/0.3.1)
