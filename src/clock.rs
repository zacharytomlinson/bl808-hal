//! Dividers and gates used by the M0 HAL. The boot image owns root/PLL setup.
use crate::{
    mmio::{change, fence, read, GLB},
    time,
};

// GLB CGEN_CFG0/CGEN_CFG1, GLB_UART_CFG0 and HBN_GLB in the E907 SDK.
const MASTER_GATE: u32 = GLB + 0x580;
const LEAF_GATE: u32 = GLB + 0x584;
const UART_CLOCK_CONFIG: u32 = GLB + 0x150;
const HBN_CLOCK_CONFIG: u32 = 0x2000_f030;
const UART_CLOCK_ENABLE: u32 = 1 << 4;
const UART_DIVIDER_MASK: u32 = 7;
const HBN_UART_XCLK: u32 = 1 << 15;
const HBN_CRYSTAL_XCLK: u32 = 1;
const HBN_UART_ALT_SOURCE: u32 = 1 << 2;
const UART0_GATE: u32 = 1 << 16;
const TIMER0_GATE: u32 = 1 << 21;
const DMA_MASTER_GATE: u32 = 1 << 3;
const DMA0_GATE: u32 = 1 << 12;
const SECURITY_MASTER_GATE: u32 = 1 << 2;
const SEC_DBG_GATE: u32 = 1 << 3;
const SEC_ENG_GATE: u32 = 1 << 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Peripheral {
    Uart0,
    Timer0,
    Dma0,
    Security,
}

/// Board-supplied frequencies of the already running M0 boot profile.
#[derive(Clone, Copy, Debug)]
pub struct BootClocks {
    pub crystal_hz: u32,
    pub m0_timer_source_hz: u32,
}

pub fn enabled(peripheral: Peripheral) -> bool {
    let (primary, peripheral) = masks(peripheral);
    read(MASTER_GATE) & primary == primary && read(LEAF_GATE) & peripheral == peripheral
}
/// # Safety
/// Serialize GLB access across cores and owning drivers. Disable a leaf only
/// after the peripheral and every user of that gate are quiescent, including
/// DMA, ISRs, watchdog policy and SEC_ENG. Leave required master clocks on.
pub unsafe fn set_gate(peripheral: Peripheral, enabled: bool) {
    let (primary, peripheral) = masks(peripheral);
    if enabled && primary != 0 {
        change(MASTER_GATE, 0, primary);
    }
    // Master gates can be shared with other peripherals.
    change(LEAF_GATE, peripheral, if enabled { peripheral } else { 0 });
    fence();
}
fn masks(peripheral: Peripheral) -> (u32, u32) {
    match peripheral {
        Peripheral::Uart0 => (0, UART0_GATE),
        Peripheral::Timer0 => (0, TIMER0_GATE),
        Peripheral::Dma0 => (DMA_MASTER_GATE, DMA0_GATE),
        Peripheral::Security => (SECURITY_MASTER_GATE, SEC_DBG_GATE | SEC_ENG_GATE),
    }
}
/// Select crystal XCLK and UART clock divider while UART0 is quiescent.
/// Register programming follows the Ox64 qualified UART oscillator path.
pub(crate) fn uart_xtal() {
    // Same register sequence as the Phase 3 baseline.
    change(LEAF_GATE, 0, UART0_GATE);
    change(UART_CLOCK_CONFIG, UART_CLOCK_ENABLE | UART_DIVIDER_MASK, 0);
    change(
        HBN_CLOCK_CONFIG,
        HBN_UART_ALT_SOURCE,
        HBN_UART_XCLK | HBN_CRYSTAL_XCLK,
    );
    change(UART_CLOCK_CONFIG, 0, UART_CLOCK_ENABLE);
}
pub fn uart_clock_hz(clocks: BootClocks) -> Option<u32> {
    let uart = read(UART_CLOCK_CONFIG);
    let hbn = read(HBN_CLOCK_CONFIG);
    if uart & UART_CLOCK_ENABLE == 0
        || hbn & (HBN_UART_XCLK | HBN_UART_ALT_SOURCE | HBN_CRYSTAL_XCLK)
            != (HBN_UART_XCLK | HBN_CRYSTAL_XCLK)
    {
        return None;
    }
    Some(clocks.crystal_hz / ((uart & UART_DIVIDER_MASK) + 1))
}
pub fn monotonic_hz(clocks: BootClocks) -> Option<u32> {
    let rtc = read(time::RTC);
    (rtc & time::RTC_ENABLE != 0)
        .then(|| clocks.m0_timer_source_hz / ((rtc & time::RTC_DIVIDER) + 1))
}

/// Preserve the qualified TRNG startup write. The entropy owner holds the
/// shared SEC gate for the duration of the access.
pub(crate) fn enable_trng_gate() {
    change(LEAF_GATE, 0, SEC_ENG_GATE);
}
