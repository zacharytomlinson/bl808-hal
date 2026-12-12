//! UART0 asynchronous 8N1 on crystal XCLK.
use crate::{
    clock,
    gpio::{Drive, Pin, Pull},
    mmio::{change, fence, read, read8, write, write8, GLB},
};
use core::fmt;
const UART: u32 = 0x2000_a000;
pub const MAX_BAUD: u32 = 460_800;

pub struct Uart0 {
    actual_baud: u32,
}
impl Uart0 {
    /// Sole UART0 owner. Pins must be board-selected for UART and uninvolved
    /// in boot media. Routing uses the unswapped 12-signal pin groups.
    pub unsafe fn initialize(
        mut tx: Pin,
        mut rx: Option<Pin>,
        crystal_hz: u32,
        baud: u32,
    ) -> Result<Self, &'static str> {
        if baud == 0 || baud > MAX_BAUD {
            return Err("unsupported UART baud");
        }
        let divisor = (u64::from(crystal_hz) + u64::from(baud / 2)) / u64::from(baud);
        if !(1..=65536).contains(&divisor) {
            return Err("UART bit period");
        }
        if rx
            .as_ref()
            .is_some_and(|p| p.number() % 12 == tx.number() % 12)
        {
            return Err("UART mux signals collide");
        }
        clock::uart_xtal();
        route(tx.number(), 2);
        tx.alternate(7, Pull::Up, Drive::Level1, false, true)?;
        // The qualified output config includes the Schmitt bit.
        if let Some(pin) = &mut rx {
            route(pin.number(), 3);
            pin.alternate(7, Pull::Up, Drive::Level1, true, false)?;
        }
        let rx_enabled = rx.is_some();
        write(UART, 0);
        if rx_enabled {
            write(UART + 4, 0);
        }
        let period = divisor as u32 - 1;
        write(UART + 8, period | period << 16);
        write(UART + 0x80, if rx_enabled { 12 } else { 4 });
        write(UART, 1 | 4 | (7 << 8) | (1 << 11));
        if rx_enabled {
            write(UART + 4, 1 | 7 << 8);
        }
        fence();
        Ok(Self {
            actual_baud: crystal_hz / divisor as u32,
        })
    }
    pub const fn actual_baud(&self) -> u32 {
        self.actual_baud
    }
    pub fn try_read(&mut self) -> Option<u8> {
        (read(UART + 0x84) >> 8 & 63 != 0).then(|| read8(UART + 0x8c))
    }
    pub fn write_available(&mut self, bytes: &[u8]) -> usize {
        unsafe { console_write_available(bytes) }
    }
    pub fn tx_idle(&self) -> bool {
        read(UART + 0x84) & 63 == 32 && read(UART + 0x30) & 1 == 0
    }
    pub fn status(&self) -> Status {
        Status {
            interrupts: read(UART + 0x20),
            fifo: read(UART + 0x80),
        }
    }
}
fn route(pin: u8, function: u32) {
    change(GLB + 0x510, 1 << (2 + pin / 12), 0);
    let signal = u32::from(pin % 12);
    let addr = GLB + if signal < 8 { 0x154 } else { 0x158 };
    let shift = (signal & 7) * 4;
    change(addr, 15 << shift, function << shift);
}

#[derive(Debug, Clone, Copy)]
pub struct Status {
    pub interrupts: u32,
    pub fifo: u32,
}

/// Boot/fault console integration. The caller must be the sole UART0 writer.
#[inline]
pub unsafe fn console_write_available(bytes: &[u8]) -> usize {
    let n = bytes.len().min((read(UART + 0x84) & 63) as usize);
    for &b in &bytes[..n] {
        write8(UART + 0x88, b);
    }
    n
}
/// Bounded console writer. Do not call concurrently with the UART owner.
pub unsafe fn console_write(args: fmt::Arguments<'_>) -> fmt::Result {
    use fmt::Write;
    struct Console;
    impl Write for Console {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            for b in text.bytes() {
                if !(0..200_000).any(|_| read(UART + 0x84) & 63 != 0) {
                    return Err(fmt::Error);
                }
                write8(UART + 0x88, b);
            }
            Ok(())
        }
    }
    Console.write_fmt(args)
}
