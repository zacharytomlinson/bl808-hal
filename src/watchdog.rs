//! Timer0 watchdog. WTS retention is the only currently qualified reset cause.
use crate::{
    clock::{self, Peripheral},
    interrupt,
    mmio::{change, fence, read, write},
};
// Timer0 watchdog fields from timer_reg.h and WDT_ENABLE_ACCESS.
const TIMER: u32 = 0x2000_a500;
const CLOCK_CONTROL: u32 = TIMER;
const MODE: u32 = TIMER + 0x64;
const MATCH: u32 = TIMER + 0x68;
const RESET_STATUS: u32 = TIMER + 0x70;
const COUNTER_CLEAR: u32 = TIMER + 0x98;
const ACCESS_KEY1: u32 = TIMER + 0x9c;
const ACCESS_KEY2: u32 = TIMER + 0xa0;
const CLOCK_DIVIDER: u32 = TIMER + 0xbc;
const FORCE_CLOCK_DIVIDER: u32 = TIMER + 0xcc;
const RESET_LATCH: u32 = 1;
const ENABLE: u32 = 1;
const RESET_OUTPUT: u32 = 1 << 1;
const SOURCE_SHIFT: u32 = 8;
const SOURCE_MASK: u32 = 15 << SOURCE_SHIFT;
const CRYSTAL_SOURCE: u32 = 3;
const LOW_FREQUENCY_SOURCE: u32 = 1;
const DIV256: u32 = 255 << 24;
const DIVIDER_LATCH: u32 = 1 << 4;
const CLEAR: u32 = 1;
const MATCH_MAX: u64 = u16::MAX as u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Interval,
    NotConfigured,
}

pub struct Watchdog {
    match_ticks: u16,
    _local: core::marker::PhantomData<*mut ()>,
}
#[derive(Clone, Copy, Debug)]
pub enum Source {
    Crystal,
    LowFrequency,
}
impl Watchdog {
    /// # Safety
    /// The caller must exclusively own the Timer0 watchdog and serialize
    /// Timer0 gate and divider writes with other Timer0 users. Its selected
    /// clock source and gate must stay live while reset output is enabled.
    pub unsafe fn claim() -> Self {
        clock::set_gate(Peripheral::Timer0, true);
        Self {
            match_ticks: 0,
            _local: core::marker::PhantomData,
        }
    }
    pub fn reset_status(&mut self) -> bool {
        interrupt::masked(|| {
            unlock();
            read(RESET_STATUS) & RESET_LATCH != 0
        })
    }
    pub fn clear_reset_status(&mut self) {
        interrupt::masked(|| wdt_write(RESET_STATUS, 0));
    }
    pub fn enabled(&mut self) -> bool {
        interrupt::masked(|| {
            unlock();
            read(MODE) & ENABLE != 0
        })
    }
    pub fn disable(&mut self) {
        interrupt::masked(|| wdt_write(MODE, 0));
    }

    /// Crystal / 256, with reset output disabled until start.
    pub fn configure_crystal(&mut self, crystal_hz: u32, timeout_ms: u32) -> Result<(), Error> {
        self.configure(Source::Crystal, crystal_hz, timeout_ms)
    }
    /// Source / 256. The board must keep that source enabled and supply its
    /// frequency. LowFrequency is the timer's 32 kHz input for longer periods.
    pub fn configure(
        &mut self,
        source: Source,
        source_hz: u32,
        timeout_ms: u32,
    ) -> Result<(), Error> {
        let ticks = (u64::from(source_hz) * u64::from(timeout_ms)).div_ceil(256_000);
        if !(1..=MATCH_MAX).contains(&ticks) {
            return Err(Error::Interval);
        }
        interrupt::masked(|| {
            wdt_write(MODE, 0);
            let code = match source {
                Source::Crystal => CRYSTAL_SOURCE,
                Source::LowFrequency => LOW_FREQUENCY_SOURCE,
            };
            change(CLOCK_CONTROL, SOURCE_MASK, code << SOURCE_SHIFT);
            change(CLOCK_DIVIDER, DIV256, DIV256);
            change(FORCE_CLOCK_DIVIDER, 0, DIVIDER_LATCH);
            change(FORCE_CLOCK_DIVIDER, DIVIDER_LATCH, 0);
            wdt_write(MATCH, ticks as u32);
            wdt_write(COUNTER_CLEAR, CLEAR);
        });
        self.match_ticks = ticks as u16;
        Ok(())
    }
    pub const fn configured_count(&self) -> u16 {
        self.match_ticks
    }
    pub fn start(&mut self) -> Result<(), Error> {
        if self.match_ticks == 0 {
            return Err(Error::NotConfigured);
        }
        interrupt::masked(|| wdt_write(MODE, ENABLE | RESET_OUTPUT));
        Ok(())
    }
    pub fn feed(&mut self) {
        interrupt::masked(|| wdt_write(COUNTER_CLEAR, CLEAR));
    }
}
fn unlock() {
    write(ACCESS_KEY1, 0xbaba);
    write(ACCESS_KEY2, 0xeb10);
}
fn wdt_write(register: u32, value: u32) {
    unlock();
    write(register, value);
    fence();
}
