//! CCMP RX metadata and SEC_ENG entropy. Frame PN policy belongs to the caller.
// RHD status bits recovered from bl_rx.h and the archive consumers.
const RX_KEY_VALID: u32 = 1 << 25;
const RX_KEY_INDEX_SHIFT: u32 = 15;
const RX_KEY_INDEX_MASK: u32 = 1023;
const RX_DECRYPT_SHIFT: u32 = 2;
const RX_DECRYPT_MASK: u32 = 7;
const RX_CCMP_OK: u8 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CcmpRx {
    pub key_index: Option<u16>,
    pub decrypt_status: u8,
}
impl CcmpRx {
    pub const fn from_status(status: u32) -> Self {
        Self {
            key_index: if status & RX_KEY_VALID != 0 {
                Some(((status >> RX_KEY_INDEX_SHIFT) & RX_KEY_INDEX_MASK) as u16)
            } else {
                None
            },
            decrypt_status: ((status >> RX_DECRYPT_SHIFT) & RX_DECRYPT_MASK) as u8,
        }
    }
    pub const fn verified(self) -> bool {
        self.decrypt_status == RX_CCMP_OK && self.key_index.is_some()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CcmpKey(u8);
impl CcmpKey {
    pub const fn checked(slot: u8) -> Option<Self> {
        if matches!(slot, 1..=3 | 8) {
            Some(Self(slot))
        } else {
            None
        }
    }
    pub const fn slot(self) -> u8 {
        self.0
    }
}

#[cfg(target_arch = "riscv32")]
#[path = "security/entropy.rs"]
mod entropy;
#[cfg(target_arch = "riscv32")]
pub use entropy::{Entropy, EntropyError};
