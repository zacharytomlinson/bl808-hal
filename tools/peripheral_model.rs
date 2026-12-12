// Host model of the real GPIO, MTIME, watchdog and clock routines.
#![allow(dead_code)]
#[path = "../src/clock.rs"]
mod clock;
#[path = "../src/gpio.rs"]
mod gpio;
#[path = "../src/time.rs"]
mod time;
#[path = "../src/watchdog.rs"]
mod watchdog;
mod interrupt {
    pub fn masked<R>(f: impl FnOnce() -> R) -> R {
        f()
    }
}
mod mmio {
    use std::{cell::RefCell, collections::BTreeMap};
    pub const GLB: u32 = 0x20000000;
    thread_local! {
        static WORDS: RefCell<BTreeMap<u32,u32>> = const { RefCell::new(BTreeMap::new()) };
        pub static WRITES: RefCell<Vec<(u32,u32)>> = const { RefCell::new(Vec::new()) };
        pub static WRAP: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    }
    pub fn read(a: u32) -> u32 {
        if a == super::time::COUNTER || a == super::time::COUNTER + 4 {
            if let Some(value) = WRAP.with(|seq| seq.borrow_mut().pop()) {
                return value;
            }
        }
        WORDS.with(|w| *w.borrow().get(&a).unwrap_or(&0))
    }
    pub fn write(a: u32, v: u32) {
        WRITES.with(|w| w.borrow_mut().push((a, v)));
        WORDS.with(|w| w.borrow_mut().insert(a, v));
    }
    pub fn change(a: u32, clear: u32, set: u32) {
        write(a, read(a) & !clear | set);
    }
    pub fn fence() {}
}
use mmio::{read, WRAP, WRITES};

fn main() {
    WRAP.with(|s| *s.borrow_mut() = [7, 0xffff_ffff, 8, 8, 13, 8].into_iter().rev().collect());
    assert_eq!(time::now().unwrap(), 8u64 << 32 | 13);
    unsafe { time::set_compare(0x01020304_55667788) };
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
    watchdog.start();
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
    println!("MTIME wrap and compare ordering, independently armed GPIOs, watchdog unlock and 30 s divisor");
}
