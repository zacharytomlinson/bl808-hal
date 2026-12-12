//! M0 MTIME and MTIMECMP. One comparator owner and a free-running counter.
use crate::mmio::{change, fence, read, write};
pub(crate) const COUNTER: u32 = 0xe000_bff8;
pub(crate) const COMPARE: u32 = 0xe000_4000;
const COUNTER_HIGH: u32 = COUNTER + 4;
const COMPARE_HIGH: u32 = COMPARE + 4;
// BL808 MCU misc CPU RTC register and divider, confirmed on the Ox64 boot profile.
pub(crate) const RTC: u32 = 0x2000_9014;
pub(crate) const RTC_ENABLE: u32 = 1 << 31;
pub(crate) const RTC_DIVIDER: u32 = 0x3ff;
const START_CHECKS: u32 = 500_000;
const COUNTER_READ_ATTEMPTS: u32 = 4;
pub const FREQUENCY_HZ: u32 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidSourceFrequency,
    CounterStopped,
    UnstableCounter,
}

pub struct Monotonic {
    _local: core::marker::PhantomData<*mut ()>,
}

impl Monotonic {
    /// Configure the HAL's microsecond timebase.
    ///
    /// # Safety
    /// Call once on M0 with MTIME delivery masked and no other counter or
    /// compare owner, including any architecture-port handler. The board must
    /// supply the actual selected timer source and keep it running at that
    /// frequency for the lifetime of the HAL, including during XIP stalls.
    pub unsafe fn configure(source_hz: u32) -> Result<Self, Error> {
        let divisor = source_hz / FREQUENCY_HZ;
        if !source_hz.is_multiple_of(FREQUENCY_HZ) || !(1..=RTC_DIVIDER + 1).contains(&divisor) {
            return Err(Error::InvalidSourceFrequency);
        }
        change(RTC, RTC_ENABLE, 0);
        change(RTC, RTC_DIVIDER, divisor - 1);
        change(RTC, 0, RTC_ENABLE);
        let start = now_us_low();
        if !(0..START_CHECKS).any(|_| now_us_low() != start) {
            return Err(Error::CounterStopped);
        }
        Ok(Self {
            _local: core::marker::PhantomData,
        })
    }
    pub const fn frequency(&self) -> u32 {
        FREQUENCY_HZ
    }
    pub fn now_us(&self) -> Result<u64, Error> {
        now_us()
    }
    pub fn milliseconds(&self) -> Result<u64, Error> {
        Ok(self.now_us()? / 1000)
    }
    pub fn set_deadline_us(&mut self, absolute_us: u64) {
        write_compare(absolute_us);
    }
    pub fn park(&mut self) {
        self.set_deadline_us(u64::MAX);
    }
}

/// Low 32 bits of MTIME in microseconds after configuration. A wrapping
/// difference is valid when fewer than 2^32 microseconds have elapsed.
#[inline(always)]
pub fn now_us_low() -> u32 {
    read(COUNTER)
}

/// Usable by tasks and permitted ISRs after configuration. Executing the
/// full read while XIP is unavailable requires RAM-resident code.
pub fn now_us() -> Result<u64, Error> {
    for _ in 0..COUNTER_READ_ATTEMPTS {
        let hi = read(COUNTER_HIGH);
        let lo = now_us_low();
        if read(COUNTER_HIGH) == hi {
            return Ok((u64::from(hi) << 32) | u64::from(lo));
        }
    }
    Err(Error::UnstableCounter)
}

/// Program the compare from an architecture entry without a Rust owner token.
///
/// # Safety
/// Run on M0 with exclusive MTIMECMP authority. The live comparator owner
/// must have delegated this write, and no access may interleave the three
/// writes. Install/configure the IRQ handler separately.
pub unsafe fn set_compare_us(absolute_us: u64) {
    write_compare(absolute_us);
}
pub fn register_words() -> [u32; 5] {
    [
        read(RTC),
        read(COUNTER_HIGH),
        read(COUNTER),
        read(COMPARE_HIGH),
        read(COMPARE),
    ]
}
fn write_compare(absolute_us: u64) {
    write(COMPARE, u32::MAX);
    write(COMPARE_HIGH, (absolute_us >> 32) as u32);
    write(COMPARE, absolute_us as u32);
    fence();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitError {
    Deadline,
    CheckLimit,
}

#[derive(Clone, Copy)]
pub struct PollBudget {
    timeout_us: u32,
    max_checks: u32,
}
impl PollBudget {
    pub const fn new(timeout_us: u32, max_checks: u32) -> Self {
        Self {
            timeout_us,
            max_checks,
        }
    }
    /// Probe immediately. A failed probe checks elapsed wall time via MTIME.
    /// The independent check limit terminates even if MTIME is stopped.
    pub fn wait(self, mut ready: impl FnMut() -> bool) -> Result<(), WaitError> {
        let started_us = now_us_low();
        for _ in 0..self.max_checks {
            if ready() {
                return Ok(());
            }
            if now_us_low().wrapping_sub(started_us) >= self.timeout_us {
                return Err(WaitError::Deadline);
            }
        }
        Err(WaitError::CheckLimit)
    }
}
