//! SEC_ENG TRNG, from the E907 SDK sec_eng_reg.h and bl808_sec_eng.c.
use crate::{
    clock,
    mmio::{change, fence, read},
    time::{PollBudget, WaitError},
};
use core::marker::PhantomData;

const CTRL: u32 = 0x2000_4200;
const OUTPUT0: u32 = CTRL + 8;
const TEST_CONTROL: u32 = CTRL + 0x28;
const TEST_CONTROL_MASK: u32 = 15;
const BUSY: u32 = 1;
const TRIGGER: u32 = 1 << 1;
const ENABLE: u32 = 1 << 2;
const CLEAR_OUTPUT: u32 = 1 << 3;
const HEALTH_ERROR: u32 = 1 << 4;
const CLEAR_INTERRUPT: u32 = 1 << 9;
const TEST_OR_BYPASS: u32 = 1 << 15;
const TRNG_WAIT: PollBudget = PollBudget::new(100_000, 3_200_000);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntropyError {
    TestMode,
    Timeout(WaitError),
    Health,
    Degenerate,
    Repeated,
    RecoveryRequired,
}

pub struct Entropy {
    previous: Option<[u8; 32]>,
    poisoned: bool,
    _local: PhantomData<*mut ()>,
}

impl Entropy {
    /// Acquire the hardware entropy source.
    ///
    /// # Safety
    /// Own the SEC_ENG TRNG and its clock gate on M0. The 1 MHz MTIME clock
    /// must already be running. No previously poisoned owner may be replaced
    /// until SEC_ENG has been reset. Do not cut its clock during a sample.
    pub unsafe fn claim() -> Self {
        Self {
            previous: None,
            poisoned: false,
            _local: PhantomData,
        }
    }

    pub fn block(&mut self) -> Result<[u8; 32], EntropyError> {
        if self.poisoned {
            return Err(EntropyError::RecoveryRequired);
        }
        clock::enable_trng_gate();
        if read(CTRL) & TEST_OR_BYPASS != 0 || read(TEST_CONTROL) & TEST_CONTROL_MASK != 0 {
            return Err(EntropyError::TestMode);
        }
        let result = sample();
        let result = result.and_then(|bytes| {
            if self.previous == Some(bytes) {
                Err(EntropyError::Repeated)
            } else {
                Ok(bytes)
            }
        });
        match result {
            Ok(bytes) => {
                finish_sample();
                self.previous = Some(bytes);
                Ok(bytes)
            }
            Err(error) => {
                // Deassert the enable and trigger before clearing output and
                // the interrupt latch. This does not reset the shared engine.
                change(CTRL, ENABLE | TRIGGER, 0);
                change(CTRL, 0, CLEAR_OUTPUT | CLEAR_INTERRUPT);
                change(CTRL, CLEAR_OUTPUT | CLEAR_INTERRUPT, 0);
                fence();
                // Only a timeout can retry, and only after hardware confirms
                // idle, disabled and health-clean. Preserve the last accepted
                // block for the next continuous-output check.
                self.poisoned = !matches!(error, EntropyError::Timeout(_))
                    || TRNG_WAIT.wait(|| read(CTRL) & BUSY == 0).is_err()
                    || read(CTRL) & (ENABLE | TRIGGER | HEALTH_ERROR) != 0;
                Err(error)
            }
        }
    }
}

fn sample() -> Result<[u8; 32], EntropyError> {
    change(CTRL, 0, ENABLE);
    change(CTRL, 0, CLEAR_INTERRUPT);
    settle()?;
    change(CTRL, 0, TRIGGER);
    settle()?;
    if read(CTRL) & HEALTH_ERROR != 0 {
        return Err(EntropyError::Health);
    }
    let mut bytes = [0; 32];
    for (i, chunk) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        chunk.copy_from_slice(&read(OUTPUT0 + 4 * i as u32).to_le_bytes());
    }
    if bytes.iter().all(|b| *b == bytes[0]) {
        return Err(EntropyError::Degenerate);
    }
    Ok(bytes)
}
fn settle() -> Result<(), EntropyError> {
    fence();
    // Hardware needs a trigger-to-BUSY settling gap.
    unsafe {
        core::arch::asm!("nop", "nop", "nop", "nop");
    }
    TRNG_WAIT
        .wait(|| read(CTRL) & BUSY == 0)
        .map_err(EntropyError::Timeout)
}
fn finish_sample() {
    change(CTRL, TRIGGER, 0);
    change(CTRL, 0, CLEAR_OUTPUT);
    change(CTRL, CLEAR_OUTPUT, 0);
}
