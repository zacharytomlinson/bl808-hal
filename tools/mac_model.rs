// Memory-backed test of the HAL's production descriptor code.
#![allow(dead_code)]
#[path = "../src/dma.rs"]
mod dma;
#[path = "../src/mac/mod.rs"]
mod mac;
#[path = "../src/phy.rs"]
mod phy;
#[path = "../src/security.rs"]
mod security;
mod time {
    pub fn low() -> u32 {
        0
    }
    pub fn poll(_: u32, mut f: impl FnMut() -> bool) -> bool {
        f()
    }
}
const AP: [u8; 6] = [2, 3, 4, 5, 6, 7];
mod mmio {
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    pub const GLB: u32 = 0x20000000;
    static REGS: [AtomicU32; 0x9000 / 4] = [const { AtomicU32::new(0) }; 0x9000 / 4];
    pub static KEY_WRITES: AtomicU32 = AtomicU32::new(0);
    pub static GLOBAL_WRITES: AtomicU32 = AtomicU32::new(0);
    pub fn read(a: u32) -> u32 {
        if a == GLB + 0x60c {
            return 0;
        }
        if (super::mac::C..super::mac::C + 0x9000).contains(&a) {
            REGS[((a - super::mac::C) / 4) as usize].load(SeqCst)
        } else {
            unsafe { (a as *const u32).read_volatile() }
        }
    }
    pub fn write(a: u32, v: u32) {
        if !((super::mac::C..super::mac::C + 0x9000).contains(&a)
            || (0x22030000..0x22038000).contains(&a))
        {
            return;
        }
        if (super::mac::C..super::mac::C + 0x9000).contains(&a) {
            if a < super::mac::P {
                GLOBAL_WRITES.fetch_add(1, SeqCst);
            }
            let value = if a == super::mac::C + 0xc4 {
                KEY_WRITES.fetch_add(1, SeqCst);
                v & !(1 << 30)
            } else {
                v
            };
            REGS[((a - super::mac::C) / 4) as usize].store(value, SeqCst)
        } else {
            unsafe { (a as *mut u32).write_volatile(v) }
        }
    }
    pub fn change(a: u32, c: u32, s: u32) {
        write(a, (read(a) & !c) | s)
    }
    pub fn fence() {
        std::sync::atomic::fence(SeqCst)
    }
    pub fn ticks() -> u32 {
        0
    }
    pub fn poll(_: u32, mut f: impl FnMut() -> bool) -> bool {
        f()
    }
    pub fn dump_words(_: &str, _: u32, _: usize) {}
}
#[no_mangle]
extern "C" fn trpc_get_default_power_idx(f: u8, _: u8) -> u8 {
    if f == 0 {
        0x50
    } else {
        0x48
    }
}
#[no_mangle]
extern "C" fn trpc_get_power_idx(_: u8, _: u8, p: i8) -> u8 {
    (p * 4) as u8
}
#[no_mangle]
extern "C" fn trpc_get_rf_min_power() -> i8 {
    10
}
#[no_mangle]
extern "C" fn trpc_get_rf_max_power() -> i8 {
    25
}
#[no_mangle]
extern "C" fn rf_pri_get_txgain_min() -> i32 {
    10
}
#[no_mangle]
extern "C" fn rf_pri_get_txgain_max() -> i32 {
    20
}
#[no_mangle]
static trpc_env: [i8; 8] = [25, 10, 30, 0, 0, 0, 0, 0];
#[no_mangle]
extern "C" fn rf_init(_: u32) {}
fn main() {
    use mac::{Ack, DmaArena, Mac, TxProfile};
    use mac::{C, P};
    use mmio::{read, write};
    use phy::{LegacyRate, Phy};
    use security::CcmpKey;
    use std::mem::MaybeUninit;
    use std::sync::atomic::Ordering::SeqCst;
    unsafe extern "C" {
        fn mmap(a: usize, n: usize, p: i32, f: i32, fd: i32, o: usize) -> usize;
    }
    let mem = unsafe { mmap(0x22030000, 0x8000, 3, 0x100022, -1, 0) };
    assert_eq!(mem, 0x22030000);
    let arena = unsafe { &mut *(mem as *mut MaybeUninit<DmaArena<384>>) };
    let mac = unsafe { Mac::claim_after_reset() };
    let phy = unsafe { Phy::calibrate(40_000_000) };
    let mut e = mac.prepare(arena, 1, |_, _, _| {}).unwrap();
    let slot = CcmpKey::checked(8).unwrap();
    let rate = LegacyRate::checked(4).unwrap();
    assert!(e.configure_profiles(&phy, rate, 9, slot, false).is_err());
    assert_eq!(
        e.configure_profiles(&phy, rate, 18, slot, cfg!(feature = "power-survey"))
            .unwrap(),
        (
            0x48,
            0x48,
            if cfg!(feature = "power-survey") {
                0x40
            } else {
                0x48
            }
        )
    );
    e.key(slot, AP, Some(&[0x5a; 16])).unwrap();
    assert_eq!(read(C + 0xc4), 0x80300);
    assert_eq!(read(C + 0xac), 0x5a5a5a5a);
    e.key(CcmpKey::checked(1).unwrap(), [255; 6], Some(&[0xa5; 16]))
        .unwrap();
    let init = mmio::GLOBAL_WRITES.load(SeqCst);
    let mut h = read(P + 0x1b8);
    let mut p = read(P + 0x1bc);
    let mut policies = [0; 2];
    for seq in 1..=1024 {
        let ap = seq & 1 == 0;
        let mut f = [0u8; 80];
        f[0] = 8;
        f[1] = if ap { 0x41 } else { 0 };
        let profile = if ap {
            TxProfile::Ccmp
        } else if cfg!(feature = "power-survey") {
            TxProfile::Alternate
        } else {
            TxProfile::Direct
        };
        e.submit(seq, &f, 0, profile, Ack::Normal).unwrap();
        assert!(e.completion(1).unwrap().is_none());
        assert!(e.key(slot, AP, None).is_err());
        let thd = read(P + 0x1a8);
        let policy = read(thd + 36);
        let ptr = &mut policies[ap as usize];
        if *ptr == 0 {
            *ptr = policy
        }
        assert_eq!(*ptr, policy);
        assert_eq!(read(policy + 12), if ap { 0x2008 } else { 0 });
        assert_eq!(
            read(policy + 36),
            if !ap && cfg!(feature = "power-survey") {
                0x40
            } else {
                0x48
            }
        );
        assert_eq!(read(thd + 24), 80 + 4 + if ap { 8 } else { 0 });
        assert_eq!(read(thd + 20) - read(thd + 16) + 1, 80);
        write(thd + 60, 0x80800000);
        assert!(e.completion(50).unwrap().unwrap().success());
        write(P + 0x548, h);
        write(P + 0x54c, p);
        write(h + 8, p);
        write(h + 28, 80);
        write(h + 48, 0xc1000000);
        write(h + 64, if ap { 0x0204201c | 0x4000 } else { 0x08006001 });
        write(p + 16, 1);
        h = read(h + 4);
        p = read(p + 4);
        let mut b = [0; 384];
        let m = e.receive_raw(&mut b).unwrap().unwrap();
        assert_eq!((m.rssi, m.length, m.good), (-63, 80, true));
        assert_eq!(m.ccmp().verified(), ap);
    }
    assert_ne!(policies[0], policies[1]);
    e.submit(1026, &[8; 256], 100, TxProfile::Direct, Ack::None)
        .unwrap();
    let thd = read(P + 0x1a8);
    assert_eq!((read(thd + 52), read(thd + 24)), (0, 260));
    write(thd + 60, 0x80010700);
    write(P + 0x188, 1 << 16);
    assert!(e.completion(101).unwrap().is_none());
    assert_eq!(read(P + 0x180), 0x80000);
    assert!(!e.tx_free());
    assert!(e.transition(0).is_err());
    write(P + 0x188, 0);
    let outcome = e.completion(101).unwrap().unwrap();
    assert!(outcome.done() && !outcome.success() && outcome.retry_limit());
    assert_eq!(outcome.retries(), 7);
    let pol = read(read(P + 0x1a8) + 36);
    assert_eq!((read(pol + 36), read(pol + 12)), (0x48, 0));
    if cfg!(feature = "power-survey") {
        assert_ne!(pol, policies[0])
    }

    // Cross the first 1,736-byte payload descriptor. The current pointer
    // represents the last descriptor consumed by the hardware.
    let next = read(p + 4);
    write(P + 0x548, h);
    write(P + 0x54c, next);
    write(h + 8, p);
    write(h + 28, 1800);
    write(h + 64, 0x08006001);
    write(p + 16, 0);
    write(next + 16, 1);
    unsafe {
        core::ptr::write_bytes(read(p + 8) as *mut u8, 0x39, 1736);
        core::ptr::write_bytes(read(next + 8) as *mut u8, 0xb6, 64);
    }
    let mut frame = [0u8; 1800];
    let meta = e.receive_raw(&mut frame).unwrap().unwrap();
    assert!(
        meta.good
            && !meta.truncated()
            && frame[..1736] == [0x39; 1736]
            && frame[1736..] == [0xb6; 64]
    );

    assert_eq!(mmio::GLOBAL_WRITES.load(SeqCst), init);
    assert_eq!(mmio::KEY_WRITES.load(SeqCst), 2);
    println!("1024 alternating THDs, VO quiesce before failed completion, multi-PBD RX, zero global configuration writes")
}
