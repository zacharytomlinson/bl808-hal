//! DMA-visible RAM addresses. Keep the cached alias unmapped to Rust owners.
use core::ops::Range;

pub const WRAM: Range<usize> = 0x2203_0000..0x2205_8000;
pub const OCRAM: Range<usize> = 0x2202_0000..0x2203_0000;
#[cfg(target_arch = "riscv32")]
pub(crate) const WRAM_PARTITION: u32 = crate::mmio::GLB + 0x60c;
#[cfg(target_arch = "riscv32")]
pub(crate) const WRAM_PARTITION_MASK: u32 = 0xff;
pub const CACHE_ALIAS_DELTA: usize = 0x4000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressError {
    Alignment,
    Range,
}

/// Region occupied by one DMA object. Does not imply hardware ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address(u32);
impl Address {
    /// Validates an uncached object within an explicitly reserved memory interval.
    pub fn checked(
        start: usize,
        len: usize,
        align: usize,
        reserved: Range<usize>,
    ) -> Result<Self, AddressError> {
        if !align.is_power_of_two() || start & (align - 1) != 0 {
            return Err(AddressError::Alignment);
        }
        let end = start.checked_add(len).ok_or(AddressError::Range)?;
        if len == 0
            || start < reserved.start
            || end > reserved.end
            || !(start >= OCRAM.start && end <= OCRAM.end || start >= WRAM.start && end <= WRAM.end)
        {
            return Err(AddressError::Range);
        }
        Ok(Self(start as u32))
    }

    /// Converts a known cached SRAM alias to its physical/bus address.
    /// The owner must write back/invalidate dirty aliases before DMA use.
    pub fn from_cached(
        start: usize,
        len: usize,
        align: usize,
        reserved: Range<usize>,
    ) -> Result<Self, AddressError> {
        let uncached = start
            .checked_sub(CACHE_ALIAS_DELTA)
            .ok_or(AddressError::Range)?;
        Self::checked(uncached, len, align, reserved)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }
}

#[cfg(target_arch = "riscv32")]
pub fn barrier() {
    crate::mmio::fence();
}

/// Select the full 160 KiB WRAM window.
///
/// # Safety
/// Execute outside WRAM with disjoint SRAM reservations and no clients in
/// that partition, including executing code, stacks, other cores or DMA.
/// Serialize this change with WLAN resets and clock configuration.
#[cfg(target_arch = "riscv32")]
pub unsafe fn select_full_wram() -> Result<(), AddressError> {
    use crate::mmio::{change, fence};
    change(WRAM_PARTITION, WRAM_PARTITION_MASK, 0);
    fence();
    if full_wram_selected() {
        Ok(())
    } else {
        Err(AddressError::Range)
    }
}

#[cfg(target_arch = "riscv32")]
pub(crate) fn full_wram_selected() -> bool {
    crate::mmio::read(WRAM_PARTITION) & WRAM_PARTITION_MASK == 0
}
