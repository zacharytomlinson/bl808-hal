use crate::mmio::{fence, read};
use core::arch::{asm, global_asm};

#[derive(Clone, Copy, Debug)]
pub struct Identification {
    pub vendor: u32,
    pub architecture: u32,
    pub implementation: u32,
    pub hart: u32,
    pub isa: u32,
    pub chip_id: u64,
}
pub fn identify() -> Identification {
    let (vendor, architecture, implementation, hart, isa);
    unsafe {
        asm!("csrr {v}, mvendorid", "csrr {a}, marchid", "csrr {i}, mimpid",
             "csrr {h}, mhartid", "csrr {s}, misa", v = out(reg) vendor,
             a = out(reg) architecture, i = out(reg) implementation, h = out(reg) hart,
             s = out(reg) isa, options(nostack));
    }
    Identification {
        vendor,
        architecture,
        implementation,
        hart,
        isa,
        chip_id: (u64::from(read(0x2000_3004)) << 32) | u64::from(read(0x2000_3000)),
    }
}

/// Early M0 startup, with MIE off and no live floating-point task context.
pub unsafe fn initialize_core() {
    asm!("csrs 0x7c0, {mx}", "csrs mstatus, {fs}", "csrw fcsr, zero",
        mx = in(reg) 0x408000u32, fs = in(reg) 0x2000u32, options(nostack));
}

pub fn wait_for_interrupt() {
    unsafe { asm!("wfi", options(nostack)) };
}
pub fn barrier() {
    fence();
}
/// Copy an executable linker section before publishing it as a handler or
/// switching away from XIP. The board proves ownership, non-overlap, mapping
/// and stable physical addresses for both complete ranges.
pub unsafe fn relocate_code(source: *const u8, destination: *mut u8, len: usize) {
    core::ptr::copy_nonoverlapping(source, destination, len);
    asm!("fence rw,rw", "fence.i", options(nostack));
}
pub fn halt() -> ! {
    unsafe {
        asm!("csrci mstatus, 8", options(nostack));
    }
    loop {
        wait_for_interrupt();
    }
}

/// ABI for the E907 F-extension state. The architecture entry also preserves
/// the interrupted integer frame and the original mstatus.FS.
#[repr(C, align(16))]
pub struct FpContext {
    pub registers: [u32; 32],
    pub fcsr: u32,
    reserved: [u32; 3],
}
impl FpContext {
    pub const fn zeroed() -> Self {
        Self {
            registers: [0; 32],
            fcsr: 0,
            reserved: [0; 3],
        }
    }
}
const _: () = assert!(
    core::mem::offset_of!(FpContext, fcsr) == 128 && core::mem::size_of::<FpContext>() == 144
);
// bl808_fp_save and bl808_fp_restore are assembly entry points. They take
// a 16-byte-aligned FpContext in a0 with FS enabled. Restore intentionally
// overwrites all F registers. The entry code restores FS afterwards.
global_asm!(include_str!("fp.S"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetCause {
    Watchdog,
    OtherOrCleared,
}
pub fn reset_cause(wdt: &mut crate::watchdog::Watchdog) -> ResetCause {
    if wdt.reset_status() {
        ResetCause::Watchdog
    } else {
        ResetCause::OtherOrCleared
    }
}
/// Configure and trigger a watchdog system reset without writing flash.
/// Timer0 ownership, live crystal and no active flash command are required.
pub fn reset(
    mut wdt: crate::watchdog::Watchdog,
    crystal_hz: u32,
) -> Result<core::convert::Infallible, &'static str> {
    wdt.configure_crystal(crystal_hz, 100)?;
    wdt.start();
    halt()
}
