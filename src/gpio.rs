//! BL808 GLB pin configuration and a shared interrupt with per-pin latches.
use crate::{
    interrupt,
    mmio::{change, fence, read, write, GLB},
};
const CFG: u32 = GLB + 0x8c4;
const MASK: u32 = 1 << 22;
const CLEAR: u32 = 1 << 20;

#[repr(u32)]
#[derive(Clone, Copy, Debug)]
pub enum Pull {
    None = 0,
    Up = 1 << 4,
    Down = 1 << 5,
}
#[repr(u32)]
#[derive(Clone, Copy, Debug)]
pub enum Drive {
    Level0,
    Level1,
    Level2,
    Level3,
}
#[repr(u32)]
#[derive(Clone, Copy, Debug)]
pub enum Edge {
    Falling = 0,
    Rising = 1,
    Both = 4,
}

pub struct Gpio {
    available: u64,
}
pub struct Pin {
    number: u8,
}
impl Gpio {
    /// The board determines which pins are routed and free to use. Exclude
    /// boot flash, debug and any pins already owned by another core/device.
    pub unsafe fn claim(board_mask: u64) -> Self {
        Self {
            available: board_mask & ((1u64 << 46) - 1),
        }
    }
    pub fn take(&mut self, number: u8) -> Option<Pin> {
        let bit = 1u64.checked_shl(number.into())?;
        if self.available & bit == 0 {
            return None;
        }
        self.available &= !bit;
        Some(Pin { number })
    }
}
impl Pin {
    fn addr(&self) -> u32 {
        CFG + 4 * u32::from(self.number)
    }
    pub const fn number(&self) -> u8 {
        self.number
    }
    pub fn input(&mut self, pull: Pull) {
        write(self.addr(), MASK | (11 << 8) | pull as u32 | 3);
    }
    pub fn output(&mut self, drive: Drive, high: bool) {
        write(
            self.addr(),
            MASK | (11 << 8) | ((drive as u32) << 2) | (1 << 6) | ((high as u32) << 24),
        );
    }
    /// The pad owner must verify the function and its electrical suitability.
    pub unsafe fn alternate(
        &mut self,
        index: u8,
        pull: Pull,
        drive: Drive,
        input: bool,
        output: bool,
    ) -> Result<(), &'static str> {
        if index > 31 {
            return Err("GPIO function");
        }
        write(
            self.addr(),
            MASK | ((index as u32) << 8)
                | pull as u32
                | ((drive as u32) << 2)
                | if input { 3 } else { 2 }
                | ((output as u32) << 6),
        );
        Ok(())
    }
    pub fn read(&self) -> bool {
        read(self.addr()) & (1 << 28) != 0
    }
    pub fn write(&mut self, high: bool) {
        interrupt::masked(|| change(self.addr(), 1 << 24, (high as u32) << 24));
    }
    /// Set edge type and clear a stale latch while masked. Arm separately.
    pub fn prepare_edge(&mut self, edge: Edge) {
        interrupt::masked(|| {
            change(self.addr(), 15 << 16, MASK | ((edge as u32) << 16));
            self.acknowledge();
        });
    }
    /// Drop events that accumulated before this activation.
    pub fn arm(&mut self) {
        interrupt::masked(|| {
            self.acknowledge();
            change(self.addr(), MASK, 0);
            fence();
        });
    }
    pub fn disarm(&mut self) {
        interrupt::masked(|| change(self.addr(), 0, MASK));
    }
    pub fn pending(&self) -> bool {
        read(self.addr()) & (1 << 21) != 0
    }
    pub fn armed(&self) -> bool {
        read(self.addr()) & MASK == 0
    }
    pub fn acknowledge(&mut self) {
        interrupt::masked(|| {
            change(self.addr(), 0, CLEAR);
            change(self.addr(), CLEAR, 0);
            fence();
        });
    }
}
