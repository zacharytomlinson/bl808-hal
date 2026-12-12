# Native BL808 M0 HAL

A `no_std` HAL for the BL808 M0/E907 in machine mode. It uses static storage and bounded stack workspaces. The optional `wlan` feature uses native MAC and DMA code and expects the Bouffalo BL606P PHY/RF archive plus the board application's diagnostic and delay ABI. The board application owns clocks, pins, boot layout, provisioning and association.

- [Public API, memory map and execution contracts](docs/CONTRACTS.md)
- [Ox64 peripheral qualification](docs/BENCH.md)
- [Pinned build and licensing information](docs/DEVELOPMENT.md)
- [Register provenance](docs/REGISTER-PROVENANCE.md)
- [API migration from the initial release](docs/API-CHANGES.md)

For a checkout at `$HOME/PersonalCode/bl808-hal`, build the peripheral qualification image and run the offline checks from any directory:

```sh
"$HOME/PersonalCode/bl808-hal/check.sh"
```

The checks use Rust with the `riscv32imafc-unknown-none-elf` target, LLVM tools, GNU binutils and Python 3. They use Cargo's local cache for the locked `embedded-storage` dependency. Prime it on a fresh machine with `cargo fetch --locked --manifest-path "$HOME/PersonalCode/bl808-hal/qualification/Cargo.toml"`.

The peripheral build includes the pinned Ox64 BootROM configuration and writes generated images under `qualification/images/`. The memory models and link audit check register sequencing, startup and ownership. The HAL-backed WLAN regression and the peripheral diagnostic await physical bench testing.
