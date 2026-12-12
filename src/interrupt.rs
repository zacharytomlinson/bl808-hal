//! E907 common-entry CLIC and machine interrupt state.
use crate::mmio::{fence, read, read8, write, write8};
use core::arch::asm;

pub const BASE: u32 = 0xe080_0000;
pub const MTIME: u16 = 7;
pub const SOFTWARE: u16 = 3;
pub const GPIO: u16 = 60;
pub const VECTOR_ALIGN: usize = 64;
const MSIP: u32 = 0xe000_0000;
// T-Head CSI core_rv32.h: E907 CLIC and common-entry mode.
const CONFIG: u32 = BASE;
const INFO: u32 = BASE + 4;
const THRESHOLD: u32 = BASE + 8;
const NUM_INTERRUPTS_MASK: u32 = 0x1fff;
const MAX_INTERRUPTS: u32 = 4096;
const CTL_BITS_SHIFT: u32 = 21;
const CTL_BITS_MASK: u32 = 15;
const NLBITS_SHIFT: u32 = 1;
const SOURCE_TABLE: u32 = BASE + 0x1000;
const SOURCE_STRIDE: u32 = 4;
const IP: u32 = 0;
const IE: u32 = 1;
const ATTR: u32 = 2;
const CTL: u32 = 3;
const TRIG_SHIFT: u8 = 1;
const EDGE_TRIGGER_BIT: u8 = 1 << TRIG_SHIFT;
const PENDING_BIT: u8 = 1;
const TVEC_CLIC_MODE: usize = 3;
const MCAUSE_INTERRUPT: u32 = 1 << 31;
const MCAUSE_CODE_MASK: u32 = 0xfff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    LevelHigh = 0,
    Rising = 1 << TRIG_SHIFT,
    LevelLow = 2 << TRIG_SHIFT,
    Falling = 3 << TRIG_SHIFT,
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
    _local: core::marker::PhantomData<*mut ()>,
}
impl Clic {
    /// Start with all sources masked and all implemented control bits
    /// allocated to preemption levels.
    ///
    /// # Safety
    /// MIE must be off. Caller exclusively owns the M0 CLIC, including any
    /// sources directly configured by assembly or the architecture port.
    pub unsafe fn initialize() -> Result<Self, Error> {
        let info = read(INFO);
        let count = (info & NUM_INTERRUPTS_MASK).min(MAX_INTERRUPTS) as u16;
        let bits = ((info >> CTL_BITS_SHIFT) & CTL_BITS_MASK) as u8;
        if count <= MTIME || !(1..=8).contains(&bits) {
            return Err(Error::Unsupported);
        }
        for id in 0..count {
            write8(slot(id) + IE, 0);
        }
        write8(CONFIG, bits << NLBITS_SHIFT);
        write(THRESHOLD, 0);
        fence();
        Ok(Self {
            count,
            bits,
            _local: core::marker::PhantomData,
        })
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
        write8(a + IE, 0);
        write8(a + ATTR, trigger as u8); // SHV clear, single common entry
        write8(a + CTL, level << (8 - self.bits));
        fence();
        Ok(())
    }
    pub fn enable(&mut self, id: u16, enabled: bool) -> Result<(), Error> {
        self.check(id)?;
        write8(slot(id) + IE, enabled as u8);
        fence();
        Ok(())
    }
    pub fn pending(&self, id: u16) -> Result<bool, Error> {
        self.check(id)?;
        Ok(read8(slot(id) + IP) & PENDING_BIT != 0)
    }
    /// Software pending latch for sources configured as edge-triggered.
    pub fn set_pending(&mut self, id: u16, pending: bool) -> Result<(), Error> {
        self.check(id)?;
        if read8(slot(id) + ATTR) & EDGE_TRIGGER_BIT == 0 {
            return Err(Error::Unsupported);
        }
        write8(slot(id) + IP, pending as u8);
        fence();
        Ok(())
    }
    pub fn set_threshold(&mut self, threshold: u8) {
        write8(THRESHOLD, threshold);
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
    SOURCE_TABLE + id as u32 * SOURCE_STRIDE
}

/// M0 machine software interrupt, with IRQ 3 configured level-high. Acknowledge
/// in the handler with false. The architecture owner reserves this source.
pub fn set_software_pending(pending: bool) {
    write8(MSIP, pending as u8);
    fence();
}

/// Install a common assembly entry.
///
/// # Safety
/// MIE must be masked. The entry must preserve the context and MRET or stop,
/// and remain executable for every exception and enabled interrupt, including
/// when XIP is disabled.
pub unsafe fn install_vector(entry: usize) -> Result<(), Error> {
    if entry == 0 || entry & (VECTOR_ALIGN - 1) != 0 {
        return Err(Error::Alignment);
    }
    asm!("csrw mtvec, {entry}", entry = in(reg) entry | TVEC_CLIC_MODE, options(nostack));
    Ok(())
}
mod mask;
pub use mask::masked;

mod csr {
    use core::arch::asm;
    const MSTATUS_MIE: u32 = 1 << 3;

    #[inline]
    pub(super) fn save_and_clear() -> u32 {
        let previous: u32;
        unsafe {
            asm!("csrrci {}, mstatus, 8", out(reg) previous, options(nostack));
        }
        previous & MSTATUS_MIE
    }
    #[inline]
    pub(super) fn restore_mie(saved: u32) {
        unsafe {
            asm!("csrci mstatus, 8", "csrs mstatus, {}", in(reg) saved, options(nostack));
        }
    }
}

/// Machine-mode primitives for an architecture port. Ordinary callers use
/// `masked` and keep their IRQ ownership scoped.
pub mod raw {
    pub use super::mask::{mask, restore, SavedMask};
    use super::{fence, slot, write8, IE, MTIME};
    use core::arch::asm;

    /// # Safety
    /// Caller owns machine interrupt state and has installed a vector and
    /// configured each enabled source. No scoped guard may be live.
    pub unsafe fn enable_global() {
        asm!("csrsi mstatus, 8", options(nostack));
    }

    /// # Safety
    /// Caller owns machine interrupt state and is responsible for re-enabling
    /// it. No scoped guard or unmatched saved mask may be live.
    pub unsafe fn disable_global() {
        asm!("csrci mstatus, 8", options(nostack));
    }

    /// # Safety
    /// The architecture port exclusively owns IRQ 7, already configured in
    /// level/common-entry mode. Do not interleave this with a CLIC owner.
    pub unsafe fn enable_timer(enabled: bool) {
        write8(slot(MTIME) + IE, enabled as u8);
        fence();
    }
}

pub fn timer_registers() -> (u32, [u8; 4]) {
    let a = slot(MTIME);
    (
        read(INFO),
        [
            read8(a + IP),
            read8(a + IE),
            read8(a + ATTR),
            read8(a + CTL),
        ],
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
        self.cause & MCAUSE_INTERRUPT != 0
    }
    pub const fn code(self) -> u16 {
        (self.cause & MCAUSE_CODE_MASK) as u16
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
