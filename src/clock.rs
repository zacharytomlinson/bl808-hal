//! Dividers and gates used by the M0 HAL. The boot image owns root/PLL setup.
use crate::mmio::{change, fence, read, GLB};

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
    read(GLB + 0x580) & primary == primary && read(GLB + 0x584) & peripheral == peripheral
}
/// No dependant owner may be using a gate being disabled. Caller serializes RMW.
pub unsafe fn set_gate(peripheral: Peripheral, enabled: bool) {
    let (primary, peripheral) = masks(peripheral);
    if enabled && primary != 0 {
        change(GLB + 0x580, 0, primary);
    }
    // Master gates can be shared with other peripherals.
    change(
        GLB + 0x584,
        peripheral,
        if enabled { peripheral } else { 0 },
    );
    fence();
}
fn masks(peripheral: Peripheral) -> (u32, u32) {
    match peripheral {
        Peripheral::Uart0 => (0, 1 << 16),
        Peripheral::Timer0 => (0, 1 << 21),
        Peripheral::Dma0 => (1 << 3, 1 << 12),
        Peripheral::Security => (1 << 2, (1 << 3) | (1 << 4)),
    }
}
/// Select crystal XCLK and UART clock divider while UART0 is quiescent.
/// Register programming follows the Ox64 qualified UART oscillator path.
pub(crate) fn uart_xtal() {
    // Same register sequence as the Phase 3 baseline.
    change(GLB + 0x584, 0, 1 << 16);
    change(GLB + 0x150, 0x17, 0);
    change(0x2000_f030, 1 << 2, (1 << 15) | 1);
    change(GLB + 0x150, 0, 1 << 4);
}
pub fn uart_clock_hz(clocks: BootClocks) -> Option<u32> {
    let uart = read(GLB + 0x150);
    let hbn = read(0x2000_f030);
    if uart & 0x10 == 0 || hbn & ((1 << 15) | 5) != ((1 << 15) | 1) {
        return None;
    }
    Some(clocks.crystal_hz / ((uart & 7) + 1))
}
pub fn monotonic_hz(clocks: BootClocks) -> Option<u32> {
    let rtc = read(0x2000_9014);
    (rtc >> 31 != 0).then(|| clocks.m0_timer_source_hz / ((rtc & 1023) + 1))
}
