//! BL808 GLB pin configuration and a shared interrupt with per-pin latches.
use crate::{
    interrupt,
    mmio::{change, fence, read, write, GLB},
};
// GLB_GPIO_CFG0 through CFG45 in glb_reg.h.
const CFG: u32 = GLB + 0x8c4;
const PIN_COUNT: u32 = 46;
const PIN_STRIDE: u32 = 4;
const INPUT_ENABLE: u32 = 1;
const SCHMITT: u32 = 1 << 1;
const DRIVE_SHIFT: u32 = 2;
const OUTPUT_ENABLE: u32 = 1 << 6;
const FUNCTION_SHIFT: u32 = 8;
const FUNCTION_MAX: u8 = 31;
const SOFTWARE_GPIO: u32 = 11 << FUNCTION_SHIFT;
const EDGE_SHIFT: u32 = 16;
const EDGE_MASK: u32 = 15 << EDGE_SHIFT;
const CLEAR: u32 = 1 << 20;
const PENDING: u32 = 1 << 21;
const MASK: u32 = 1 << 22;
const OUTPUT_SHIFT: u32 = 24;
const OUTPUT_VALUE: u32 = 1 << OUTPUT_SHIFT;
const INPUT_VALUE: u32 = 1 << 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Function,
}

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
    _local: core::marker::PhantomData<*mut ()>,
}
pub struct Pin {
    number: u8,
    _local: core::marker::PhantomData<*mut ()>,
}
impl Gpio {
    /// Take a board-selected set of pins.
    ///
    /// # Safety
    /// Claim only exclusively owned pins. Exclude boot flash and pins shared
    /// with debug, UART routing, other cores or other pin owners. The board
    /// controls electrical limits and the shared bank interrupt.
    pub unsafe fn claim(board_mask: u64) -> Self {
        Self {
            available: board_mask & ((1u64 << PIN_COUNT) - 1),
            _local: core::marker::PhantomData,
        }
    }
    pub fn take(&mut self, number: u8) -> Option<Pin> {
        let bit = 1u64.checked_shl(number.into())?;
        if self.available & bit == 0 {
            return None;
        }
        self.available &= !bit;
        Some(Pin {
            number,
            _local: core::marker::PhantomData,
        })
    }
}
impl Pin {
    fn addr(&self) -> u32 {
        CFG + PIN_STRIDE * u32::from(self.number)
    }
    pub const fn number(&self) -> u8 {
        self.number
    }
    pub fn input(&mut self, pull: Pull) {
        write(
            self.addr(),
            MASK | SOFTWARE_GPIO | pull as u32 | INPUT_ENABLE | SCHMITT,
        );
    }
    pub fn output(&mut self, drive: Drive, high: bool) {
        write(
            self.addr(),
            MASK | SOFTWARE_GPIO
                | ((drive as u32) << DRIVE_SHIFT)
                | OUTPUT_ENABLE
                | ((high as u32) << OUTPUT_SHIFT),
        );
    }
    /// Configure the alternate function and directions.
    ///
    /// # Safety
    /// Verify the mux choice and electrical wiring for the board. Quiesce
    /// the previous function and serialize with the new peripheral owner and
    /// any interrupt handler accessing the pad.
    pub unsafe fn alternate(
        &mut self,
        index: u8,
        pull: Pull,
        drive: Drive,
        input: bool,
        output: bool,
    ) -> Result<(), Error> {
        if index > FUNCTION_MAX {
            return Err(Error::Function);
        }
        write(
            self.addr(),
            MASK | ((index as u32) << FUNCTION_SHIFT)
                | pull as u32
                | ((drive as u32) << DRIVE_SHIFT)
                | if input {
                    INPUT_ENABLE | SCHMITT
                } else {
                    SCHMITT
                }
                | if output { OUTPUT_ENABLE } else { 0 },
        );
        Ok(())
    }
    pub fn read(&self) -> bool {
        read(self.addr()) & INPUT_VALUE != 0
    }
    pub fn write(&mut self, high: bool) {
        interrupt::masked(|| change(self.addr(), OUTPUT_VALUE, (high as u32) << OUTPUT_SHIFT));
    }
    /// Set edge type and clear a stale latch while masked. Arm separately.
    pub fn prepare_edge(&mut self, edge: Edge) {
        interrupt::masked(|| {
            change(self.addr(), EDGE_MASK, MASK | ((edge as u32) << EDGE_SHIFT));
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
        read(self.addr()) & PENDING != 0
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
