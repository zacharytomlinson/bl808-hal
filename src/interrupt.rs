//! E907 common-entry CLIC and machine interrupt state.
use crate::mmio::{fence, read, read8, write, write8};
use core::arch::asm;

pub const BASE: u32 = 0xe080_0000;
pub const MTIME: u16 = 7;
pub const SOFTWARE: u16 = 3;
pub const GPIO: u16 = 60;
pub const VECTOR_ALIGN: usize = 64;
const MSIP: u32 = 0xe000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    LevelHigh = 0,
    Rising = 2,
    LevelLow = 4,
    Falling = 6,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Source,
    Priority,
    Alignment,
}

pub struct Clic {
    count: u16,
    bits: u8,
}
impl Clic {
    /// Take exclusive CLIC ownership, mask all sources and allocate all
    /// implemented control bits to preemption levels. MIE must already be off.
    pub unsafe fn initialize() -> Result<Self, Error> {
        let info = read(BASE + 4);
        let count = (info & 0x1fff).min(4096) as u16;
        let bits = ((info >> 21) & 15) as u8;
        if count <= MTIME || !(1..=8).contains(&bits) {
            return Err(Error::Unsupported);
        }
        for id in 0..count {
            write8(slot(id) + 1, 0);
        }
        write8(BASE, bits << 1);
        write(BASE + 8, 0);
        fence();
        Ok(Self { count, bits })
    }
    pub const fn sources(&self) -> u16 {
        self.count
    }
    pub const fn level_bits(&self) -> u8 {
        self.bits
    }

    pub fn configure(&mut self, id: u16, trigger: Trigger, level: u8) -> Result<(), Error> {
        self.check(id)?;
        if u16::from(level) >= 1 << self.bits {
            return Err(Error::Priority);
        }
        let a = slot(id);
        write8(a + 1, 0);
        write8(a + 2, trigger as u8); // SHV clear, single common entry
        write8(a + 3, level << (8 - self.bits));
        fence();
        Ok(())
    }
    pub fn enable(&mut self, id: u16, enabled: bool) -> Result<(), Error> {
        self.check(id)?;
        write8(slot(id) + 1, enabled as u8);
        fence();
        Ok(())
    }
    pub fn pending(&self, id: u16) -> Result<bool, Error> {
        self.check(id)?;
        Ok(read8(slot(id)) & 1 != 0)
    }
    /// Software pending latch for sources configured as edge-triggered.
    pub fn set_pending(&mut self, id: u16, pending: bool) -> Result<(), Error> {
        self.check(id)?;
        if read8(slot(id) + 2) & 2 == 0 {
            return Err(Error::Unsupported);
        }
        write8(slot(id), pending as u8);
        fence();
        Ok(())
    }
    pub fn set_threshold(&mut self, threshold: u8) {
        write8(BASE + 8, threshold);
        fence();
    }
    fn check(&self, id: u16) -> Result<(), Error> {
        if id < self.count {
            Ok(())
        } else {
            Err(Error::Source)
        }
    }
}
const fn slot(id: u16) -> u32 {
    BASE + 0x1000 + id as u32 * 4
}

/// M0 machine software interrupt, with IRQ 3 configured level-high. Acknowledge
/// in the handler with false. The architecture owner reserves this source.
pub fn set_software_pending(pending: bool) {
    write8(MSIP, pending as u8);
    fence();
}

/// Install an assembly common entry which preserves context and returns with
/// MRET or stops. Call with MIE masked. The address must remain executable for
/// every exception and enabled interrupt, including when XIP is disabled.
pub unsafe fn install_vector(entry: usize) -> Result<(), Error> {
    if entry == 0 || entry & (VECTOR_ALIGN - 1) != 0 {
        return Err(Error::Alignment);
    }
    asm!("csrw mtvec, {entry}", entry = in(reg) entry | 3, options(nostack));
    Ok(())
}
#[must_use]
pub struct Mask(u32);
#[inline]
pub fn mask() -> Mask {
    let saved: u32;
    unsafe {
        asm!("csrrci {}, mstatus, 8", out(reg) saved, options(nostack));
    }
    Mask(saved & 8)
}
/// Restore a same-hart mask token in reverse nesting order.
#[inline]
pub fn restore(saved: Mask) {
    unsafe {
        asm!("csrci mstatus, 8", "csrs mstatus, {}", in(reg) saved.0, options(nostack));
    }
}
/// Caller has installed a vector and configured all active sources.
pub unsafe fn enable_global() {
    asm!("csrsi mstatus, 8", options(nostack));
}

/// Single-hart critical section. DMA and other cores continue running.
pub fn masked<R>(f: impl FnOnce() -> R) -> R {
    let saved = mask();
    let result = f();
    restore(saved);
    result
}

/// Access to a timer IRQ already configured in level/common-entry mode.
/// Do not call concurrently with the CLIC owner.
pub unsafe fn enable_timer(enabled: bool) {
    write8(slot(MTIME) + 1, enabled as u8);
    fence();
}
pub fn timer_registers() -> (u32, [u8; 4]) {
    let a = slot(MTIME);
    (
        read(BASE + 4),
        [read8(a), read8(a + 1), read8(a + 2), read8(a + 3)],
    )
}

#[derive(Debug, Clone, Copy)]
pub struct Trap {
    pub cause: u32,
    pub pc: u32,
    pub value: u32,
    pub status: u32,
}
impl Trap {
    pub const fn is_interrupt(self) -> bool {
        self.cause >> 31 != 0
    }
    pub const fn code(self) -> u16 {
        (self.cause & 0xfff) as u16
    }
    /// Read immediately from a non-nesting entry before any CSR changes.
    pub fn current() -> Self {
        let (cause, pc, value, status);
        unsafe {
            asm!("csrr {c}, mcause", "csrr {p}, mepc", "csrr {v}, mtval", "csrr {s}, mstatus",
                c = out(reg) cause, p = out(reg) pc, v = out(reg) value, s = out(reg) status,
                options(nostack));
        }
        Self {
            cause,
            pc,
            value,
            status,
        }
    }
}
