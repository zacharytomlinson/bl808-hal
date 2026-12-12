//! Timer0 watchdog. WTS retention is the only currently qualified reset cause.
use crate::{
    clock::{self, Peripheral},
    interrupt,
    mmio::{change, fence, read, write},
};
const TIMER: u32 = 0x2000_a500;

pub struct Watchdog {
    match_ticks: u16,
}
#[derive(Clone, Copy, Debug)]
pub enum Source {
    Crystal,
    LowFrequency,
}
impl Watchdog {
    /// Exclusive owner of Timer0 watchdog. Call before any Timer0 gate changes.
    pub unsafe fn claim() -> Self {
        clock::set_gate(Peripheral::Timer0, true);
        Self { match_ticks: 0 }
    }
    pub fn reset_status(&mut self) -> bool {
        interrupt::masked(|| {
            unlock();
            read(TIMER + 0x70) & 1 != 0
        })
    }
    pub fn clear_reset_status(&mut self) {
        interrupt::masked(|| wdt_write(0x70, 0));
    }
    pub fn enabled(&mut self) -> bool {
        interrupt::masked(|| {
            unlock();
            read(TIMER + 0x64) & 1 != 0
        })
    }
    pub fn disable(&mut self) {
        interrupt::masked(|| wdt_write(0x64, 0));
    }

    /// Crystal / 256, with reset output disabled until start.
    pub fn configure_crystal(
        &mut self,
        crystal_hz: u32,
        timeout_ms: u32,
    ) -> Result<(), &'static str> {
        self.configure(Source::Crystal, crystal_hz, timeout_ms)
    }
    /// Source / 256. The board must keep that source enabled and supply its
    /// frequency. LowFrequency is the timer's 32 kHz input for longer periods.
    pub fn configure(
        &mut self,
        source: Source,
        source_hz: u32,
        timeout_ms: u32,
    ) -> Result<(), &'static str> {
        let ticks = (u64::from(source_hz) * u64::from(timeout_ms)).div_ceil(256_000);
        if !(1..=65535).contains(&ticks) {
            return Err("watchdog interval");
        }
        interrupt::masked(|| {
            wdt_write(0x64, 0);
            let code = match source {
                Source::Crystal => 3,
                Source::LowFrequency => 1,
            };
            change(TIMER, 15 << 8, code << 8);
            change(TIMER + 0xbc, 255 << 24, 255 << 24);
            change(TIMER + 0xcc, 0, 1 << 4);
            change(TIMER + 0xcc, 1 << 4, 0);
            wdt_write(0x68, ticks as u32);
            wdt_write(0x98, 1);
        });
        self.match_ticks = ticks as u16;
        Ok(())
    }
    pub const fn configured_count(&self) -> u16 {
        self.match_ticks
    }
    pub fn start(&mut self) {
        if self.match_ticks != 0 {
            interrupt::masked(|| wdt_write(0x64, 3));
        }
    }
    pub fn feed(&mut self) {
        interrupt::masked(|| wdt_write(0x98, 1));
    }
}
fn unlock() {
    write(TIMER + 0x9c, 0xbaba);
    write(TIMER + 0xa0, 0xeb10);
}
fn wdt_write(offset: u32, value: u32) {
    unlock();
    write(TIMER + offset, value);
    fence();
}
