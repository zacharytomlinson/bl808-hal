//! CCMP RX metadata and SEC_ENG entropy. Frame PN policy belongs to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CcmpRx {
    pub key_index: Option<u16>,
    pub decrypt_status: u8,
}
impl CcmpRx {
    pub const fn from_status(status: u32) -> Self {
        Self {
            key_index: if status & (1 << 25) != 0 {
                Some(((status >> 15) & 1023) as u16)
            } else {
                None
            },
            decrypt_status: ((status >> 2) & 7) as u8,
        }
    }
    pub const fn verified(self) -> bool {
        self.decrypt_status == 7 && self.key_index.is_some()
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
pub struct Entropy {
    previous: Option<[u8; 32]>,
}
#[cfg(target_arch = "riscv32")]
impl Entropy {
    /// Sole SEC_ENG TRNG owner. MTIME must already be running.
    pub unsafe fn claim() -> Self {
        Self { previous: None }
    }
    pub fn block(&mut self) -> Result<[u8; 32], &'static str> {
        let bytes = unsafe { entropy_block()? };
        if self.previous == Some(bytes) {
            return Err("TRNG repeated block");
        }
        self.previous = Some(bytes);
        Ok(bytes)
    }
}

/// Low-level block API for a caller implementing its own continuous-output
/// check. SEC_ENG TRNG and its gate must be exclusively owned by this caller.
#[cfg(target_arch = "riscv32")]
pub unsafe fn entropy_block() -> Result<[u8; 32], &'static str> {
    use crate::{
        mmio::{change, fence, read, GLB},
        time::poll,
    };
    const CTRL: u32 = 0x20004200;
    change(GLB + 0x584, 0, 1 << 4);
    if read(CTRL) & (1 << 15) != 0 || read(CTRL + 0x28) & 15 != 0 {
        return Err("TRNG test/bypass mode");
    }
    change(CTRL, 0, 4);
    change(CTRL, 0, 1 << 9);
    for trig in [false, true] {
        if trig {
            change(CTRL, 0, 2);
        }
        fence();
        core::arch::asm!("nop", "nop", "nop", "nop");
        if !poll(100_000, || read(CTRL) & 1 == 0) {
            return Err("TRNG timeout");
        }
    }
    if read(CTRL) & 16 != 0 {
        return Err("TRNG health failure");
    }
    let mut bytes = [0; 32];
    for (i, c) in bytes.chunks_exact_mut(4).enumerate() {
        c.copy_from_slice(&read(CTRL + 8 + 4 * i as u32).to_le_bytes());
    }
    change(CTRL, 2, 0);
    change(CTRL, 0, 8);
    change(CTRL, 8, 0);
    if bytes.iter().all(|b| *b == bytes[0]) {
        return Err("invalid TRNG output");
    }
    Ok(bytes)
}
