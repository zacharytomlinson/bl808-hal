#![no_std]
//! BL808 M0 machine-mode peripherals. See the API and ownership inventory.

#[cfg(target_arch = "riscv32")]
pub mod clock;
pub mod dma;
#[cfg(target_arch = "riscv32")]
pub mod flash;
#[cfg(target_arch = "riscv32")]
pub mod gpio;
#[cfg(target_arch = "riscv32")]
pub mod interrupt;
#[cfg(all(target_arch = "riscv32", feature = "wlan"))]
pub mod mac;
#[cfg(all(target_arch = "riscv32", feature = "wlan"))]
pub mod phy;
pub mod security;
#[cfg(target_arch = "riscv32")]
pub mod system;
#[cfg(target_arch = "riscv32")]
pub mod time;
#[cfg(target_arch = "riscv32")]
pub mod uart;
#[cfg(target_arch = "riscv32")]
pub mod watchdog;

#[cfg(target_arch = "riscv32")]
mod mmio;
