use super::csr;
use core::marker::PhantomData;

/// An unsplittable saved MIE state, tied to its acquisition hart.
#[must_use]
pub struct SavedMask {
    status: u32,
    _local: PhantomData<*mut ()>,
}

/// Save and clear MIE for an architecture entry.
///
/// # Safety
/// The caller owns MIE on the current hart, keeps this token on that hart,
/// and restores tokens once in reverse acquisition order. Do not interleave
/// manual MIE changes with live scoped guards.
#[inline]
pub unsafe fn mask() -> SavedMask {
    SavedMask {
        status: csr::save_and_clear(),
        _local: PhantomData,
    }
}

/// Restore the MIE bit saved at architecture entry.
///
/// # Safety
/// This must consume the most recently acquired live token on the same hart.
/// Any interrupt handler needed after restoring MIE must already be installed.
#[inline]
pub unsafe fn restore(saved: SavedMask) {
    csr::restore_mie(saved.status);
}

struct Guard(SavedMask);
impl Drop for Guard {
    fn drop(&mut self) {
        // Scoped guards cannot escape and unwind in acquisition-reverse order.
        csr::restore_mie(self.0.status);
    }
}

/// Scoped same-hart critical section. Nested calls preserve the outer mask.
/// DMA, NMI and other harts can continue to run.
#[inline]
pub fn masked<R>(f: impl FnOnce() -> R) -> R {
    let _guard = Guard(unsafe { mask() });
    f()
}
