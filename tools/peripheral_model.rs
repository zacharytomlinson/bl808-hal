// Host model of the real GPIO, MTIME, watchdog and clock routines.
#![allow(dead_code)]
#[path = "../src/clock.rs"]
mod clock;
#[path = "../src/security/entropy.rs"]
mod entropy;
#[path = "../src/gpio.rs"]
mod gpio;
#[path = "../src/time.rs"]
mod time;
#[path = "../src/watchdog.rs"]
mod watchdog;
mod csr {
    use std::cell::Cell;
    thread_local! {
        pub static MIE: Cell<u32> = const { Cell::new(0) };
    }
    pub(crate) fn save_and_clear() -> u32 {
        MIE.with(|state| state.replace(0))
    }
    pub(crate) fn restore_mie(saved: u32) {
        MIE.with(|state| state.set(saved));
    }
}
#[path = "../src/interrupt/mask.rs"]
mod mask;
mod interrupt {
    pub use crate::mask::masked;
}
mod mmio {
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
    };
    pub const GLB: u32 = 0x20000000;
    const TRNG: u32 = 0x20004200;
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Trng {
        Healthy,
        Timeout,
        Stuck,
        Health,
    }

    thread_local! {
        static WORDS: RefCell<BTreeMap<u32,u32>> = const { RefCell::new(BTreeMap::new()) };
        pub static WRITES: RefCell<Vec<(u32,u32)>> = const { RefCell::new(Vec::new()) };
        pub static WRAP: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        pub static STEP_US: Cell<u32> = const { Cell::new(0) };
        pub static TRNG_STATE: Cell<Trng> = const { Cell::new(Trng::Healthy) };
        static TICKS_US: Cell<u32> = const { Cell::new(0) };

    }
    pub fn seed(a: u32, v: u32) {
        WORDS.with(|w| w.borrow_mut().insert(a, v));
    }
    pub fn read(a: u32) -> u32 {
        if a == super::time::COUNTER || a == super::time::COUNTER + 4 {
            if let Some(value) = WRAP.with(|seq| seq.borrow_mut().pop()) {
                return value;
            }
        }
        if a == super::time::COUNTER {
            let step = STEP_US.with(Cell::get);
            return TICKS_US.with(|ticks| ticks.replace(ticks.get().wrapping_add(step)));
        }
        let value = WORDS.with(|w| *w.borrow().get(&a).unwrap_or(&0));
        if a == TRNG {
            let triggered = value & 2 != 0;
            return value
                | match TRNG_STATE.with(Cell::get) {
                    Trng::Timeout if triggered => 1,
                    Trng::Stuck => 1,
                    Trng::Health if triggered => 16,
                    _ => 0,
                };
        }
        value
    }
    pub fn write(a: u32, v: u32) {
        WRITES.with(|w| w.borrow_mut().push((a, v)));
        // BUSY and the health status are read-only.
        seed(a, if a == TRNG { v & !17 } else { v });
    }
    pub fn change(a: u32, clear: u32, set: u32) {
        write(a, read(a) & !clear | set);
    }
    pub fn fence() {}
}
use mmio::{read, WRAP, WRITES};

fn main() {
    WRAP.with(|s| *s.borrow_mut() = [7, 0xffff_ffff, 8, 8, 13, 8].into_iter().rev().collect());
    assert_eq!(time::now_us().unwrap(), 8u64 << 32 | 13);
    unsafe { time::set_compare_us(0x01020304_55667788) };
    WRITES.with(|w| {
        assert_eq!(
            *w.borrow(),
            [
                (time::COMPARE, u32::MAX),
                (time::COMPARE + 4, 0x01020304),
                (time::COMPARE, 0x55667788)
            ]
        )
    });
    let mut gpio = unsafe { gpio::Gpio::claim((1 << 16) | (1 << 17)) };
    let mut a = gpio.take(16).unwrap();
    let mut b = gpio.take(17).unwrap();
    assert!(gpio.take(16).is_none() && gpio.take(15).is_none());
    a.input(gpio::Pull::Down);
    b.input(gpio::Pull::Up);
    a.prepare_edge(gpio::Edge::Rising);
    b.prepare_edge(gpio::Edge::Falling);
    assert!(!a.armed() && !b.armed());
    a.arm();
    assert!(a.armed() && !b.armed());
    b.arm();
    a.disarm();
    assert!(!a.armed() && b.armed());
    assert_eq!((read(0x2000_08c4 + 4 * 16) >> 16) & 15, 1);

    let mut watchdog = unsafe { watchdog::Watchdog::claim() };
    assert!(clock::enabled(clock::Peripheral::Timer0));
    assert!(watchdog.configure_crystal(40_000_000, 30_000).is_err());
    watchdog
        .configure(watchdog::Source::LowFrequency, 32768, 30_000)
        .unwrap();
    assert_eq!(watchdog.configured_count(), 3840);
    watchdog.start().unwrap();
    assert!(watchdog.enabled());
    watchdog.feed();
    WRITES.with(|w| {
        let w = w.borrow();
        assert_eq!(w.last(), Some(&(0x2000a598, 1)));
        for (i, &(a, _)) in w.iter().enumerate() {
            if [0x2000a564, 0x2000a568, 0x2000a598].contains(&a) {
                assert_eq!(w[i - 2..i], [(0x2000a59c, 0xbaba), (0x2000a5a0, 0xeb10)]);
            }
        }
    });
    clocks_and_masks();
    entropy_recovery();
    println!("MTIME wrap and compare ordering, independently armed GPIOs, watchdog unlock and 30 s divisor");
}

fn clocks_and_masks() {
    use time::{PollBudget, WaitError};
    assert_eq!(
        PollBudget::new(5, 3).wait(|| false),
        Err(WaitError::CheckLimit)
    );
    mmio::STEP_US.with(|v| v.set(3));
    assert_eq!(
        PollBudget::new(5, 3).wait(|| false),
        Err(WaitError::Deadline)
    );
    assert_eq!(
        PollBudget::new(5, 0).wait(|| true),
        Err(WaitError::CheckLimit)
    );
    assert_eq!(PollBudget::new(5, 1).wait(|| true), Ok(()));
    assert!(matches!(
        unsafe { time::Monotonic::configure(319_999_999) },
        Err(time::Error::InvalidSourceFrequency)
    ));
    let timer = unsafe { time::Monotonic::configure(320_000_000) }.unwrap();
    assert_eq!(timer.frequency(), 1_000_000);
    assert_eq!(read(time::RTC), time::RTC_ENABLE | 319);
    WRAP.with(|s| {
        *s.borrow_mut() = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]
            .into_iter()
            .rev()
            .collect()
    });
    assert_eq!(time::now_us(), Err(time::Error::UnstableCounter));

    for initial in [0, 8] {
        csr::MIE.with(|s| s.set(initial));
        mask::masked(|| {
            csr::MIE.with(|s| assert_eq!(s.get(), 0));
            mask::masked(|| csr::MIE.with(|s| assert_eq!(s.get(), 0)));
            csr::MIE.with(|s| assert_eq!(s.get(), 0));
        });
        csr::MIE.with(|s| assert_eq!(s.get(), initial));
    }
}

fn entropy_recovery() {
    use entropy::{Entropy, EntropyError};
    use mmio::{seed, Trng, STEP_US, TRNG_STATE};
    const CTRL: u32 = 0x2000_4200;
    fn output(word: u32) {
        for i in 0..8 {
            mmio::seed(CTRL + 8 + i * 4, word + i);
        }
    }
    STEP_US.with(|v| v.set(50_000));
    let mut entropy = unsafe { Entropy::claim() };
    TRNG_STATE.with(|v| v.set(Trng::Timeout));
    assert_eq!(
        entropy.block(),
        Err(EntropyError::Timeout(time::WaitError::Deadline))
    );
    assert_eq!(read(CTRL) & 15, 0);
    TRNG_STATE.with(|v| v.set(Trng::Healthy));
    output(0x0504_0302);
    WRITES.with(|v| v.borrow_mut().clear());
    let first = entropy.block().unwrap();
    WRITES.with(|v| {
        assert_eq!(
            v.borrow()
                .iter()
                .filter_map(|&(a, b)| (a == CTRL).then_some(b))
                .collect::<Vec<_>>(),
            [4, 0x204, 0x206, 0x204, 0x20c, 0x204]
        )
    });
    assert_eq!(first[..4], [2, 3, 4, 5]);
    assert_eq!(entropy.block(), Err(EntropyError::Repeated));
    assert_eq!(read(CTRL) & 15, 0);
    WRITES.with(|w| w.borrow_mut().clear());
    assert_eq!(entropy.block(), Err(EntropyError::RecoveryRequired));
    WRITES.with(|w| assert!(w.borrow().is_empty()));
    drop(entropy);

    for (state, expected) in [
        (
            Trng::Stuck,
            EntropyError::Timeout(time::WaitError::Deadline),
        ),
        (Trng::Health, EntropyError::Health),
    ] {
        // Simulated SEC_ENG reset before reacquisition.
        seed(CTRL, 0);
        TRNG_STATE.with(|v| v.set(state));
        let mut entropy = unsafe { Entropy::claim() };
        assert_eq!(entropy.block(), Err(expected));
        assert_eq!(read(CTRL) & 14, 0);
        assert_eq!(entropy.block(), Err(EntropyError::RecoveryRequired));
    }
    println!("Scoped MIE nesting, MTIME deadline vs check limit, TRNG timeout and sticky health retirement");
}
