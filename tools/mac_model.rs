// Memory-backed test of the HAL's production descriptor code.
#![allow(dead_code)]
#[path = "../src/dma.rs"]
mod dma_addresses;
mod dma {
    pub use super::dma_addresses::*;
    pub const WRAM_PARTITION: u32 = 0x2000_060c;
    pub const WRAM_PARTITION_MASK: u32 = 0xff;
    pub fn full_wram_selected() -> bool {
        super::mmio::read(WRAM_PARTITION) & WRAM_PARTITION_MASK == 0
    }
}
#[path = "../src/mac/mod.rs"]
mod mac;
#[path = "../src/phy.rs"]
mod phy;
#[path = "../src/security.rs"]
mod security;
#[path = "../src/time.rs"]
mod time;
const AP: [u8; 6] = [2, 3, 4, 5, 6, 7];
mod mmio {
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        sync::atomic::{AtomicU32, Ordering::SeqCst},
    };
    thread_local! {
        static OTHER: RefCell<BTreeMap<u32,u32>> = const { RefCell::new(BTreeMap::new()) };
        pub static KEY_STUCK: Cell<bool> = const { Cell::new(false) };
        static TRACE: Cell<u64> = const { Cell::new(0xcbf29ce484222325) };
    }
    pub fn record(bytes: &[u8]) {
        TRACE.with(|trace| {
            let mut hash = trace.get();
            for &b in bytes {
                hash = (hash ^ u64::from(b)).wrapping_mul(0x100000001b3);
            }
            trace.set(hash);
        });
    }
    pub fn fingerprint() -> u64 {
        TRACE.with(Cell::get)
    }
    pub fn record_arena() {
        record(unsafe { std::slice::from_raw_parts(0x22030000 as *const u8, 0x2640) });
    }
    pub const GLB: u32 = 0x20000000;
    static REGS: [AtomicU32; 0x9000 / 4] = [const { AtomicU32::new(0) }; 0x9000 / 4];
    pub static KEY_WRITES: AtomicU32 = AtomicU32::new(0);
    pub static GLOBAL_WRITES: AtomicU32 = AtomicU32::new(0);
    fn is_mac(a: u32) -> bool {
        (super::mac::C..super::mac::C + 0x9000).contains(&a)
    }
    fn is_arena(a: u32) -> bool {
        (0x22030000..0x22038000).contains(&a)
    }
    pub fn read(a: u32) -> u32 {
        if is_mac(a) {
            REGS[((a - super::mac::C) / 4) as usize].load(SeqCst)
        } else if is_arena(a) {
            unsafe { (a as *const u32).read_volatile() }
        } else {
            OTHER.with(|regs| regs.borrow().get(&a).copied().unwrap_or(0))
        }
    }
    pub fn seed(a: u32, v: u32) {
        if is_mac(a) {
            REGS[((a - super::mac::C) / 4) as usize].store(v, SeqCst);
        } else if is_arena(a) {
            unsafe { (a as *mut u32).write_volatile(v) };
        } else {
            OTHER.with(|regs| regs.borrow_mut().insert(a, v));
        }
    }
    pub fn write(a: u32, v: u32) {
        record(&a.to_le_bytes());
        record(&v.to_le_bytes());
        if is_mac(a) && a < super::mac::P {
            GLOBAL_WRITES.fetch_add(1, SeqCst);
        }
        let value = match a {
            a if a == super::mac::C + 0xc4 => {
                KEY_WRITES.fetch_add(1, SeqCst);
                if KEY_STUCK.with(Cell::get) {
                    v
                } else {
                    v & !(1 << 30)
                }
            }
            a if a == super::mac::C + 0x38 => v | v >> 4,
            a if a == super::mac::P + 0x50 => 0,
            _ => v,
        };
        seed(a, value);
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
#[no_mangle]
extern "C" fn phy_init(_: *const u32) {}
#[no_mangle]
extern "C" fn phy_set_channel(_: u8, _: u8, primary: u16, _: u16, _: u16, _: u8) {
    mmio::seed(0x20001264, primary.into());
}
fn configs() -> [mac::PolicyConfig; 4] {
    use mac::{PolicyConfig, TxSecurity};
    use phy::LegacyRate;
    let basic = PolicyConfig {
        rate: LegacyRate::DSSS_1_MBPS,
        power_backoff_db: 0,
        security: TxSecurity::Clear,
    };
    let link = PolicyConfig {
        rate: LegacyRate::checked(4).unwrap(),
        ..basic
    };
    let ccmp = PolicyConfig {
        security: TxSecurity::Ccmp(security::CcmpKey::checked(8).unwrap()),
        ..link
    };
    let alternate = PolicyConfig {
        power_backoff_db: if cfg!(feature = "power-survey") { 2 } else { 0 },
        ..basic
    };
    [basic, link, ccmp, alternate]
}
fn main() {
    use mac::{Ack, DmaArena, Mac, PolicySlot};
    use mac::{C, P};
    use mmio::{read, seed};
    use phy::Phy;
    use security::CcmpKey;
    use std::mem::MaybeUninit;
    use std::sync::atomic::Ordering::SeqCst;
    unsafe extern "C" {
        fn mmap(a: usize, n: usize, p: i32, f: i32, fd: i32, o: usize) -> usize;
    }
    let mem = unsafe { mmap(0x22030000, 0x8000, 3, 0x100022, -1, 0) };
    assert_eq!(mem, 0x22030000);
    let arena = unsafe { &mut *(mem as *mut MaybeUninit<DmaArena<384>>) };
    seed(C + 0xe4, 40);
    seed(C + 0xd8, 12 << 24);
    seed(0x24c00000, 1 << 4);
    unsafe { mac::reset_domains() };
    let mut mac = unsafe { Mac::claim_after_reset() };
    let mut phy = unsafe { Phy::calibrate(40_000_000) };
    unsafe {
        phy.prepare_mac();
    }
    mac.initialize(|_| {}).unwrap();
    mac.idle().unwrap();
    let mut e = mac.prepare(arena, |_, _, _| {}).unwrap();
    e.identity([2; 6], AP, mac::ReceiveFilter::INFRASTRUCTURE_AND_DIRECT)
        .unwrap();
    e.transition(3).unwrap();
    mmio::record_arena();
    let slot = CcmpKey::checked(8).unwrap();
    unsafe {
        phy.initialize().unwrap();
        phy.tune(1).unwrap();
    }
    assert!(e.configure_policies(&phy, 9, configs()).is_err());
    assert_eq!(
        e.configure_policies(&phy, 18, configs()).unwrap(),
        [
            0x48,
            0x48,
            0x48,
            if cfg!(feature = "power-survey") {
                0x40
            } else {
                0x48
            }
        ]
    );
    e.key(slot, AP, Some(&[0x5a; 16])).unwrap();
    assert_eq!(read(C + 0xc4), 0x80300);
    assert_eq!(read(C + 0xac), 0x5a5a5a5a);
    e.key(CcmpKey::checked(1).unwrap(), [255; 6], Some(&[0xa5; 16]))
        .unwrap();
    mmio::record_arena();
    let init = mmio::GLOBAL_WRITES.load(SeqCst);
    let mut h = read(P + 0x1b8);
    let mut p = read(P + 0x1bc);
    let mut policies = [0; 2];
    for seq in 1..=1024 {
        let ap = seq & 1 == 0;
        let mut f = [0u8; 80];
        f[0] = 8;
        let protected = ap && seq % 8 != 0;
        f[1] = if protected { 0x41 } else { 0 };
        if protected {
            f[24] = seq as u8;
            f[27] = 0x20;
        }
        f[4..10].copy_from_slice(&AP);
        let profile = if protected {
            PolicySlot::Slot2
        } else if ap {
            PolicySlot::Slot1
        } else if cfg!(feature = "power-survey") {
            PolicySlot::Slot3
        } else {
            PolicySlot::Slot0
        };
        e.submit(&phy, seq, &f, profile, Ack::Normal).unwrap();
        assert!(e.completion().unwrap().is_none());
        assert!(e.key(slot, AP, None).is_err());
        let thd = read(P + 0x1a8);
        let policy = read(thd + 36);
        let ptr = &mut policies[protected as usize];
        if *ptr == 0 {
            *ptr = policy
        }
        if !ap || protected {
            assert_eq!(*ptr, policy);
        }
        assert_eq!(read(policy + 12), if protected { 0x2008 } else { 0 });
        assert_eq!(
            read(policy + 36),
            if !ap && cfg!(feature = "power-survey") {
                0x40
            } else {
                0x48
            }
        );
        assert_eq!(read(thd + 24), 80 + 4 + if protected { 8 } else { 0 });
        assert_eq!(read(thd + 20) - read(thd + 16) + 1, 80);
        mmio::record_arena();
        seed(thd + 60, 0x80800000);
        assert!(e.completion().unwrap().unwrap().success());
        seed(P + 0x548, h);
        seed(P + 0x54c, p);
        seed(h + 8, p);
        seed(h + 28, 80);
        seed(h + 48, 0xc1000000);
        seed(h + 64, if ap { 0x0204201c | 0x4000 } else { 0x08006001 });
        seed(p + 16, 1);
        h = read(h + 4);
        p = read(p + 4);
        let mut b = [0; 384];
        let m = e.receive_raw(&mut b).unwrap().unwrap();
        assert_eq!((m.rssi, m.length, m.good), (-63, 80, true));
        assert_eq!(m.ccmp().verified(), ap);
        mmio::record_arena();
    }
    assert_ne!(policies[0], policies[1]);
    e.submit(&phy, 1026, &[8; 256], PolicySlot::Slot0, Ack::None)
        .unwrap();
    let thd = read(P + 0x1a8);
    assert_eq!((read(thd + 52), read(thd + 24)), (0, 260));
    seed(thd + 60, 0x80010700);
    seed(P + 0x188, 1 << 16);
    assert!(e.completion().unwrap().is_none());
    assert_eq!(read(P + 0x180), 0x80000);
    assert!(!e.tx_free());
    assert!(e.transition(0).is_err());
    seed(P + 0x188, 0);
    let outcome = e.completion().unwrap().unwrap();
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
    seed(P + 0x548, h);
    seed(P + 0x54c, next);
    seed(h + 8, p);
    seed(h + 28, 1800);
    seed(h + 64, 0x08006001);
    seed(p + 16, 0);
    seed(next + 16, 1);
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
    // Recorded before changing the HAL, from 0e0f1bb using this same
    // reset/init, 1,024-frame and multi-buffer replay. Trace includes all
    // CPU register writes and full arena snapshots.
    let expected = if cfg!(feature = "power-survey") {
        0x520455ea290d663c
    } else {
        0x02d267e3d87b3ccc
    };
    assert_eq!(
        mmio::fingerprint(),
        expected,
        "Phase 3 register/descriptor replay"
    );
    drop(e);
    negative_paths(arena_address(mem), &mut phy);
    println!("1024 alternating THDs, VO quiesce before failed completion, multi-PBD RX, zero global configuration writes")
}

fn arena_address(mem: usize) -> *mut core::mem::MaybeUninit<mac::DmaArena<384>> {
    mem as *mut _
}

fn negative_paths(address: *mut core::mem::MaybeUninit<mac::DmaArena<384>>, phy: &mut phy::Phy) {
    use mac::{Ack, Engine, Error, Mac, PolicySlot, RxError, TxSecurity, C, P};
    use mmio::{read, seed};
    use security::CcmpKey;
    fn recover(address: *mut core::mem::MaybeUninit<mac::DmaArena<384>>) -> Engine<384> {
        // This fixture simulates a domain reset after the previous owner is gone.
        seed(C + 0x38, 0);
        seed(C + 0xe4, 40);
        seed(C + 0xd8, 12 << 24);
        seed(C + 0xc4, 0);
        seed(P + 0x188, 0);
        seed(time::COUNTER, 0);
        let mut mac = unsafe { Mac::claim_after_reset() };
        mac.initialize(|_| {}).unwrap();
        mac.prepare(unsafe { &mut *address }, |_, _, _| {}).unwrap()
    }
    let slot = CcmpKey::checked(8).unwrap();
    let mut engine = recover(address);
    let mut plain = [0u8; 56];
    plain[0] = 8;
    let mut protected = plain;
    protected[1] = 0x41;
    protected[4..10].copy_from_slice(&AP);
    protected[27] = 0x20;
    let fingerprint = mmio::fingerprint();
    assert_eq!(
        engine.submit(phy, 0, &plain, PolicySlot::Slot0, Ack::Normal),
        Err(Error::PoliciesUninitialized)
    );
    assert_eq!(mmio::fingerprint(), fingerprint);
    engine.configure_policies(phy, 18, configs()).unwrap();
    let mut invalid = configs();
    invalid[2].security = TxSecurity::Ccmp(CcmpKey::checked(1).unwrap());
    let fingerprint = mmio::fingerprint();
    assert_eq!(
        engine.configure_policies(phy, 18, invalid),
        Err(Error::SecurityPolicy)
    );
    assert_eq!(
        engine.submit(phy, 0, &plain, PolicySlot::Slot0, Ack::Normal),
        Err(Error::PoliciesUninitialized)
    );
    assert_eq!(mmio::fingerprint(), fingerprint);
    engine.configure_policies(phy, 18, configs()).unwrap();
    assert!(engine.configure_policies(phy, 9, configs()).is_err());
    assert_eq!(
        engine.submit(phy, 0, &plain, PolicySlot::Slot0, Ack::Normal),
        Err(Error::PoliciesUninitialized)
    );
    engine.configure_policies(phy, 18, configs()).unwrap();
    let fingerprint = mmio::fingerprint();
    assert_eq!(
        engine.key(slot, [255; 6], Some(&[5; 16])),
        Err(Error::KeyAddress)
    );
    assert_eq!(
        engine.submit(phy, 0, &protected, PolicySlot::Slot2, Ack::Normal),
        Err(Error::KeyMissing)
    );
    assert_eq!(
        engine.submit(phy, 0, &protected, PolicySlot::Slot0, Ack::Normal),
        Err(Error::SecurityHeader)
    );
    assert_eq!(
        engine.submit(phy, 0, &plain, PolicySlot::Slot2, Ack::Normal),
        Err(Error::SecurityHeader)
    );
    assert_eq!(mmio::fingerprint(), fingerprint);
    engine.key(slot, AP, Some(&[5; 16])).unwrap();
    protected[27] = 0;
    assert_eq!(
        engine.submit(phy, 0, &protected, PolicySlot::Slot2, Ack::Normal),
        Err(Error::SecurityHeader)
    );
    protected[27] = 0x20;
    protected[4] ^= 2;
    assert_eq!(
        engine.submit(phy, 0, &protected, PolicySlot::Slot2, Ack::Normal),
        Err(Error::KeyMissing)
    );
    protected[4] ^= 2;
    engine.key(slot, [255; 6], None).unwrap();
    assert_eq!(
        engine.submit(phy, 0, &protected, PolicySlot::Slot2, Ack::Normal),
        Err(Error::KeyMissing)
    );
    unsafe {
        phy.tune(6).unwrap();
    }
    assert_eq!(
        engine.submit(phy, 0, &plain, PolicySlot::Slot0, Ack::Normal),
        Err(Error::PoliciesStale)
    );

    engine.configure_policies(phy, 18, configs()).unwrap();
    engine
        .submit(phy, 1, &plain, PolicySlot::Slot0, Ack::Normal)
        .unwrap();
    assert_eq!(
        engine.configure_policies(phy, 9, configs()),
        Err(Error::FifoBusy)
    );
    seed(time::COUNTER, 2_000_000);
    assert!(matches!(engine.completion(), Err(Error::TxDeadline)));
    let fingerprint = mmio::fingerprint();
    assert!(matches!(engine.completion(), Err(Error::Poisoned)));
    assert_eq!(
        engine.submit(phy, 0, &plain, PolicySlot::Slot0, Ack::Normal),
        Err(Error::Poisoned)
    );
    assert_eq!(fingerprint, mmio::fingerprint());
    drop(engine);

    let mut engine = recover(address);
    mmio::KEY_STUCK.with(|v| v.set(true));
    assert_eq!(
        engine.key(slot, AP, Some(&[5; 16])),
        Err(Error::KeyTimeout(time::WaitError::CheckLimit))
    );
    mmio::KEY_STUCK.with(|v| v.set(false));
    assert_eq!(engine.key(slot, AP, None), Err(Error::Poisoned));
    drop(engine);

    for partial in [false, true] {
        let mut engine = recover(address);
        let header = read(P + 0x1b8);
        let payload = read(P + 0x1bc);
        let tail = read(read(read(header + 4) + 4) + 4);
        seed(header + 28, 80);
        seed(header + 64, 0x08006001);
        seed(P + 0x548, header);
        seed(P + 0x54c, payload);
        seed(payload + 16, 1);
        seed(P + 0x180, 0);
        let mut buffer = [0; 80];
        if partial {
            seed(header + 8, payload);
            seed(tail + 4, 1); // RHD tail bad only after the PBD has been returned.
            assert!(matches!(
                engine.receive_raw(&mut buffer),
                Err(Error::Rx(RxError::Tail))
            ));
            assert_eq!(read(P + 0x180), 0x02000000);
        } else {
            seed(header + 8, 0xffff_fffc); // A DMA pointer must not escape the pool.
            assert!(matches!(
                engine.receive_raw(&mut buffer),
                Err(Error::Rx(RxError::PayloadChain))
            ));
            assert_eq!(read(P + 0x180), 0);
        }
        let fingerprint = mmio::fingerprint();
        assert!(matches!(
            engine.receive_raw(&mut buffer),
            Err(Error::Poisoned)
        ));
        assert_eq!(engine.faults(), Err(Error::Poisoned));
        assert_eq!(mmio::fingerprint(), fingerprint);
        assert_eq!(engine.recycled, 0);
    }
    println!("Rejected uncalibrated/stale policies and invalid keys, TX/key deadline faults and malformed/partial RX reclamation");
}
