//! M0 MTIME and MTIMECMP. One comparator owner and a free-running counter.
use crate::mmio::{change, fence, read, write};
pub const COUNTER: u32 = 0xe000_bff8;
pub const COMPARE: u32 = 0xe000_4000;
const RTC: u32 = 0x2000_9014;

pub struct Monotonic {
    hz: u32,
}
impl Monotonic {
    /// Configure once with MTIME masked and no active clock/deadline users.
    /// Source is the currently selected M0 timer source supplied by the board.
    pub unsafe fn configure(source_hz: u32, hz: u32) -> Result<Self, &'static str> {
        if hz == 0 || source_hz % hz != 0 || !(1..=1024).contains(&(source_hz / hz)) {
            return Err("unrepresentable M0 timer frequency");
        }
        change(RTC, 1 << 31, 0);
        change(RTC, 0x3ff, source_hz / hz - 1);
        change(RTC, 0, 1 << 31);
        let start = low();
        if !(0..500_000).any(|_| low() != start) {
            return Err("MTIME stopped");
        }
        Ok(Self { hz })
    }
    pub const fn frequency(&self) -> u32 {
        self.hz
    }
    pub fn now(&self) -> Result<u64, &'static str> {
        now()
    }
    pub fn milliseconds(&self) -> Result<u64, &'static str> {
        let t = self.now()?;
        let hz = self.hz as u64;
        Ok((t / hz)
            .saturating_mul(1000)
            .saturating_add((t % hz) * 1000 / hz))
    }
    pub fn set_deadline(&mut self, absolute: u64) {
        write_compare(absolute);
    }
    pub fn park(&mut self) {
        self.set_deadline(u64::MAX);
    }
}
#[inline]
pub fn low() -> u32 {
    read(COUNTER)
}

/// After clock configuration, usable by tasks and ISRs without touching MIE.
/// Executing the read while XIP is unavailable requires RAM-resident code.
pub fn now() -> Result<u64, &'static str> {
    for _ in 0..4 {
        let hi = read(COUNTER + 4);
        let lo = low();
        if read(COUNTER + 4) == hi {
            return Ok((u64::from(hi) << 32) | u64::from(lo));
        }
    }
    Err("unstable MTIME")
}
/// Sole MTIMECMP owner only. Configure IRQ 7 separately. This does not touch MIE.
pub unsafe fn set_compare(absolute: u64) {
    write_compare(absolute);
}
pub fn register_words() -> [u32; 5] {
    [
        read(RTC),
        read(COUNTER + 4),
        read(COUNTER),
        read(COMPARE + 4),
        read(COMPARE),
    ]
}
fn write_compare(absolute: u64) {
    write(COMPARE, u32::MAX);
    write(COMPARE + 4, (absolute >> 32) as u32);
    write(COMPARE, absolute as u32);
    fence();
}
pub fn poll(ticks: u32, mut ready: impl FnMut() -> bool) -> bool {
    let started = low();
    for _ in 0..ticks.saturating_mul(32) {
        if ready() {
            return true;
        }
        if low().wrapping_sub(started) >= ticks {
            break;
        }
    }
    false
}
