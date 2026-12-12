//! UART0 asynchronous 8N1 on crystal XCLK.
use crate::{
    clock,
    gpio::{self, Drive, Pin, Pull},
    mmio::{change, fence, read, read8, write, write8, GLB},
};
use core::fmt;
const UART: u32 = 0x2000_a000;
// E907 SDK uart_reg.h and the Ox64 UART0 signal routing.
const TX_CONFIG: u32 = UART;
const RX_CONFIG: u32 = UART + 4;
const BIT_PERIOD: u32 = UART + 8;
const INTERRUPT_STATUS: u32 = UART + 0x20;
const STATUS: u32 = UART + 0x30;
const FIFO_CONTROL: u32 = UART + 0x80;
const FIFO_COUNTS: u32 = UART + 0x84;
const FIFO_TX_DATA: u32 = UART + 0x88;
const FIFO_RX_DATA: u32 = UART + 0x8c;
const TX_BAUD_SHIFT: u32 = 16;
const ENGINE_ENABLE: u32 = 1;
const TX_FREE_RUN: u32 = 1 << 2;
const DATA_8_BITS: u32 = 7 << 8;
const TX_ONE_STOP_BIT: u32 = 1 << 11;
const TX_FIFO_CLEAR: u32 = 1 << 2;
const RX_FIFO_CLEAR: u32 = 1 << 3;
const TX_BUSY: u32 = 1;
const FIFO_COUNT_MASK: u32 = 63;
const RX_COUNT_SHIFT: u32 = 8;
const FIFO_DEPTH: u32 = 32;
const CONSOLE_MAX_CHECKS: u32 = 200_000;
const MUX_SWAP: u32 = GLB + 0x510;
const MUX_CFG1: u32 = GLB + 0x154;
const MUX_CFG2: u32 = GLB + 0x158;
const GPIO_UART_FUNCTION: u8 = 7;
const UART0_TX_FUNCTION: u32 = 2;
const UART0_RX_FUNCTION: u32 = 3;
const MUX_GROUP_PINS: u8 = 12;
const MUX_GROUP_SHIFT: u8 = 2;
const MUX_CFG1_SIGNALS: u32 = 8;
const MUX_SIGNAL_BITS: u32 = 4;
const MUX_FUNCTION_MASK: u32 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Baud,
    Divider,
    RouteCollision,
    PinMux(gpio::Error),
}

pub const MAX_BAUD: u32 = 460_800;

pub struct Uart0 {
    actual_baud: u32,
    rx_enabled: bool,
    _local: core::marker::PhantomData<*mut ()>,
}
impl Uart0 {
    /// Configure UART0 and its board-selected pins.
    ///
    /// # Safety
    /// Exclusively own UART0, its clock, mux routes and the affected mux
    /// groups. Pins must be board-approved and unrelated to boot media.
    /// Supply the actual crystal frequency and quiesce UART0 before muxing.
    pub unsafe fn initialize(
        mut tx: Pin,
        mut rx: Option<Pin>,
        crystal_hz: u32,
        baud: u32,
    ) -> Result<Self, Error> {
        if baud == 0 || baud > MAX_BAUD {
            return Err(Error::Baud);
        }
        let divisor = (u64::from(crystal_hz) + u64::from(baud / 2)) / u64::from(baud);
        if !(1..=65536).contains(&divisor) {
            return Err(Error::Divider);
        }
        if rx
            .as_ref()
            .is_some_and(|p| p.number() % MUX_GROUP_PINS == tx.number() % MUX_GROUP_PINS)
        {
            return Err(Error::RouteCollision);
        }
        clock::uart_xtal();
        route(tx.number(), UART0_TX_FUNCTION);
        tx.alternate(GPIO_UART_FUNCTION, Pull::Up, Drive::Level1, false, true)
            .map_err(Error::PinMux)?;
        // The qualified output config includes the Schmitt bit.
        if let Some(pin) = &mut rx {
            route(pin.number(), UART0_RX_FUNCTION);
            pin.alternate(GPIO_UART_FUNCTION, Pull::Up, Drive::Level1, true, false)
                .map_err(Error::PinMux)?;
        }
        let rx_enabled = rx.is_some();
        write(TX_CONFIG, 0);
        if rx_enabled {
            write(RX_CONFIG, 0);
        }
        let period = divisor as u32 - 1;
        write(BIT_PERIOD, period | period << TX_BAUD_SHIFT);
        write(
            FIFO_CONTROL,
            TX_FIFO_CLEAR | if rx_enabled { RX_FIFO_CLEAR } else { 0 },
        );
        write(
            TX_CONFIG,
            ENGINE_ENABLE | TX_FREE_RUN | DATA_8_BITS | TX_ONE_STOP_BIT,
        );
        if rx_enabled {
            write(RX_CONFIG, ENGINE_ENABLE | DATA_8_BITS);
        }
        fence();
        Ok(Self {
            rx_enabled,
            _local: core::marker::PhantomData,
            actual_baud: crystal_hz / divisor as u32,
        })
    }
    pub const fn actual_baud(&self) -> u32 {
        self.actual_baud
    }
    pub fn try_read(&mut self) -> Option<u8> {
        (self.rx_enabled && read(FIFO_COUNTS) >> RX_COUNT_SHIFT & FIFO_COUNT_MASK != 0)
            .then(|| read8(FIFO_RX_DATA))
    }
    pub fn write_available(&mut self, bytes: &[u8]) -> usize {
        unsafe { console_write_available(bytes) }
    }
    pub fn tx_idle(&self) -> bool {
        read(FIFO_COUNTS) & FIFO_COUNT_MASK == FIFO_DEPTH && read(STATUS) & TX_BUSY == 0
    }
    pub fn status(&self) -> Status {
        Status {
            interrupts: read(INTERRUPT_STATUS),
            fifo: read(FIFO_CONTROL),
        }
    }
}
fn route(pin: u8, function: u32) {
    change(MUX_SWAP, 1 << (MUX_GROUP_SHIFT + pin / MUX_GROUP_PINS), 0);
    let signal = u32::from(pin % MUX_GROUP_PINS);
    let addr = if signal < MUX_CFG1_SIGNALS {
        MUX_CFG1
    } else {
        MUX_CFG2
    };
    let shift = (signal % MUX_CFG1_SIGNALS) * MUX_SIGNAL_BITS;
    change(addr, MUX_FUNCTION_MASK << shift, function << shift);
}

#[derive(Debug, Clone, Copy)]
pub struct Status {
    pub interrupts: u32,
    pub fifo: u32,
}

/// Boot/fault console integration.
///
/// # Safety
/// UART0 must be configured. Only the serialized console owner may call
/// this, with no concurrent or preempted UART writer using the FIFO.
#[inline]
pub unsafe fn console_write_available(bytes: &[u8]) -> usize {
    let n = bytes
        .len()
        .min((read(FIFO_COUNTS) & FIFO_COUNT_MASK) as usize);
    for &b in &bytes[..n] {
        write8(FIFO_TX_DATA, b);
    }
    n
}
/// Bounded console writer.
///
/// # Safety
/// UART0 must be configured and reachable. The caller must serialize
/// access with the UART owner, even from a fault path.
pub unsafe fn console_write(args: fmt::Arguments<'_>) -> fmt::Result {
    use fmt::Write;
    struct Console;
    impl Write for Console {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            for b in text.bytes() {
                if !(0..CONSOLE_MAX_CHECKS).any(|_| read(FIFO_COUNTS) & FIFO_COUNT_MASK != 0) {
                    return Err(fmt::Error);
                }
                write8(FIFO_TX_DATA, b);
            }
            Ok(())
        }
    }
    Console.write_fmt(args)
}
