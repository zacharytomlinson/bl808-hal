use super::{Mac, ReceiveFilter, P};
use crate::{
    dma::{Address, WRAM},
    mmio::{fence, read, write},
    phy::{LegacyRate, Phy},
    security::{CcmpKey, CcmpRx},
};
use core::{
    mem::MaybeUninit,
    ptr::{addr_of_mut, read_volatile, write_volatile},
};
macro_rules! descriptor {
    ($name:ident,$size:literal; $($field:ident:$ty:ty=$off:literal),+ $(,)?)=>{
        #[repr(C)]
        #[derive(Clone,Copy,Default)]
        struct $name { $($field:$ty),+ }
        const _:()={
            assert!(core::mem::size_of::<$name>()==$size);
            assert!(core::mem::align_of::<$name>()==4);
            $(assert!(core::mem::offset_of!($name,$field)==$off);)+
        };
    }
}
descriptor!(TxHeader,68; magic:u32=0,next_exchange:u32=4,next_mpdu:u32=8,first_pbd:u32=12,
    start:u32=16,end:u32=20,len:u32=24,lifetime:u32=28,phy:u32=32,policy:u32=36,
    optlen:[u32;3]=40,mac1:u32=52,mac2:u32=56,status:u32=60,medium_time:u32=64);
descriptor!(TxPbd,20; magic:u32=0,next:u32=4,start:u32=8,end:u32=12,control:u32=16);
descriptor!(Policy,52; magic:u32=0,phy1:u32=4,phy2:u32=8,mac1:u32=12,mac2:u32=16,
    rates:[u32;4]=20,powers:[u32;4]=36);
descriptor!(RxHeader,68; magic:u32=0,next:u32=4,first_pbd:u32=8,swdesc:u32=12,
    start:u32=16,end:u32=20,control:u32=24,len:u16=28,ampdu:u16=30,tsf:[u32;2]=32,
    rxv1:[u32;4]=40,rxv2:[u32;2]=56,status:u32=64);
descriptor!(RxPbd,20; magic:u32=0,next:u32=4,start:u32=8,end:u32=12,status:u16=16,reserved:u16=18);

const N: usize = 5;
const LIVE: usize = N - 1;
const BUFFER: usize = 1736;
#[repr(C, align(64))]
pub struct DmaArena<const TX_CAP: usize> {
    tx: TxHeader,
    policy: Policy,
    frame: [u8; TX_CAP],
    rh: [RxHeader; N],
    rp: [RxPbd; N],
    buffers: [[u8; BUFFER]; N],
    ap_policy: [Policy; 3],
}
impl<const TX_CAP: usize> DmaArena<TX_CAP> {
    const LAYOUT: () = {
        assert!(core::mem::offset_of!(Self, tx) == 0);
        assert!(core::mem::offset_of!(Self, policy) == 68);
        assert!(core::mem::offset_of!(Self, frame) == 120);
        assert!(core::mem::offset_of!(Self, rh) == (120 + TX_CAP).next_multiple_of(4));
        assert!(core::mem::offset_of!(Self, rp) == core::mem::offset_of!(Self, rh) + 340);
        assert!(core::mem::offset_of!(Self, buffers) == core::mem::offset_of!(Self, rp) + 100);
        assert!(core::mem::align_of::<Self>() == 64);
    };
    /// Inspect a live persistent arena as volatile diagnostics. Caller must
    /// supply the initialized owner address and keep it allocated and mapped.
    pub unsafe fn diagnostic_words(a: *mut Self, visit: impl FnMut(&str, u32, usize)) {
        dump_descriptors(a, visit);
    }
}
fn publish(head_register: u32, address: u32, command: u32) {
    fence(); // descriptor and frame contents before the device can see the head
    write(head_register, address);
    fence(); // MMIO head assignment before starting the engine
    write(P + 0x180, command);
    fence();
}
impl Mac {
    /// Claim a permanent uncached WRAM arena, once, with MAC idle. The board
    /// reserves the object in its linker script and excludes all cached aliases.
    pub fn prepare<const TX_CAP: usize>(
        self,
        arena: &'static mut MaybeUninit<DmaArena<TX_CAP>>,
        chains: u32,
        mut dump: impl FnMut(&str, u32, usize),
    ) -> Result<Engine<TX_CAP>, &'static str> {
        let () = DmaArena::<TX_CAP>::LAYOUT;
        let a = arena.as_mut_ptr();
        if !(24..=4084).contains(&TX_CAP)
            || !(1..=7).contains(&chains)
            || self.state() & 15 != 0
            || read(crate::mmio::GLB + 0x60c) & 255 != 0
        {
            return Err("invalid MAC DMA configuration");
        }
        Address::checked(
            a as usize,
            core::mem::size_of::<DmaArena<TX_CAP>>(),
            64,
            WRAM,
        )
        .map_err(|_| "MAC arena outside uncached WRAM")?;
        unsafe {
            core::ptr::write_bytes(a, 0, 1); // before publication; .dma is NOLOAD
            let rh = addr_of_mut!((*a).rh).cast::<RxHeader>();
            let rp = addr_of_mut!((*a).rp).cast::<RxPbd>();
            for i in 0..N {
                let buf = addr_of_mut!((*a).buffers[i]) as u32;
                rh.add(i).write(RxHeader {
                    magic: 0xbaadf00d,
                    next: if i + 1 < N { rh.add(i + 1) as u32 } else { 0 },
                    ..Default::default()
                });
                rp.add(i).write(RxPbd {
                    magic: 0xc0dedbad,
                    next: if i + 1 < N { rp.add(i + 1) as u32 } else { 0 },
                    start: buf,
                    end: buf + BUFFER as u32 - 1,
                    ..Default::default()
                });
            }
            let policy = addr_of_mut!((*a).policy);
            policy.write(Policy {
                magic: 0xbadcab1e,
                phy1: (chains - 1) << 14,
                phy2: (1 << chains) - 1,
                mac2: 0xffff0704,
                rates: [0x400, 0, 0, 0],
                powers: [0x50, 0, 0, 0],
                ..Default::default()
            });
            reset_tx_header(a, TX_CAP.min(56), Ack::Normal);
            fence();
            dump("THD", addr_of_mut!((*a).tx) as u32, 17);
            dump("policy", policy as u32, 13);
            dump("RHD head", rh.add(1) as u32, 17);
            dump("PBD head", rp.add(1) as u32, 5);
            publish(P + 0x1b8, rh.add(1) as u32, 0x04000000);
            publish(P + 0x1bc, rp.add(1) as u32, 0x08000000);
        }
        Ok(Engine {
            mac: self,
            arena: a,
            headers: List::new(true),
            payloads: List::new(false),
            flight: None,
            starved: 0,
            recycled: 0,
        })
    }
}
fn dump_descriptors<const TX_CAP: usize>(
    a: *mut DmaArena<TX_CAP>,
    mut dump: impl FnMut(&str, u32, usize),
) {
    unsafe {
        dump("THD", addr_of_mut!((*a).tx) as u32, 17);
        for i in 0..N {
            dump("RHD", addr_of_mut!((*a).rh[i]) as u32, 17);
            dump("PBD", addr_of_mut!((*a).rp[i]) as u32, 5);
        }
    }
}

// Software shadow of a null-terminated hardware list. The spare is detached.
// 'order' includes completed nodes until their payload has been consumed.
struct List {
    header: bool,
    order: [usize; LIVE],
    spare: usize,
}
impl List {
    fn new(header: bool) -> Self {
        Self {
            header,
            order: [1, 2, 3, 4],
            spare: 0,
        }
    }
    fn addr<const TX: usize>(&self, a: *mut DmaArena<TX>, index: usize) -> u32 {
        unsafe {
            if self.header {
                addr_of_mut!((*a).rh[index]) as u32
            } else {
                addr_of_mut!((*a).rp[index]) as u32
            }
        }
    }
    fn node<const TX: usize>(&self, a: *mut DmaArena<TX>, position: usize) -> u32 {
        self.addr(a, self.order[position])
    }

    // Return an entire consumed prefix in one append. Matches rxl_hd_append
    // and rxl_pd_append, including the multi-PBD spare/penultimate case.
    fn recycle<const TX: usize>(
        &mut self,
        a: *mut DmaArena<TX>,
        count: usize,
    ) -> Result<(), &'static str> {
        if count == 0 || count >= LIVE {
            return Err("RX list exhausted");
        }
        let current = read(P + if self.header { 0x548 } else { 0x54c });
        let tail = self.node(a, LIVE - 1);
        if read(tail + 4) != 0 {
            return Err("RX tail not terminated");
        }
        let mut returned = self.order;
        let mut next_spare = self.spare;
        if self.addr(a, self.spare) != current {
            next_spare = core::mem::replace(&mut returned[count - 1], self.spare);
            returned[..count].rotate_right(1);
        }
        for &index in &returned[..count] {
            if self.addr(a, index) == current {
                return Err("RX current node in returned prefix");
            }
        }
        for (pos, &index) in returned[..count].iter().enumerate() {
            let d = self.addr(a, index);
            let next = if pos + 1 < count {
                self.addr(a, returned[pos + 1])
            } else {
                0
            };
            write(d + 4, next);
            if self.header {
                write(d + 8, 0);
                unsafe { write_volatile((d + 28) as *mut u16, 0) };
                write(d + 64, 0);
            } else {
                let buf = buffer(a, index);
                write(d + 8, buf);
                write(d + 12, buf + BUFFER as u32 - 1);
                unsafe { write_volatile((d + 16) as *mut u16, 0) };
            }
        }
        fence();
        write(tail + 4, self.addr(a, returned[0]));
        fence();
        write(P + 0x180, if self.header { 0x01000000 } else { 0x02000000 });
        fence();
        self.spare = next_spare;
        self.order.rotate_left(count);
        self.order[LIVE - count..].copy_from_slice(&returned[..count]);
        Ok(())
    }
}
fn buffer<const TX: usize>(a: *mut DmaArena<TX>, index: usize) -> u32 {
    unsafe { addr_of_mut!((*a).buffers[index]) as u32 }
}
fn tx_addr<const TX: usize>(a: *mut DmaArena<TX>) -> u32 {
    unsafe { addr_of_mut!((*a).tx) as u32 }
}

// Called before initial publication or after both done and VO-idle. Start
// each exchange from the validated standalone THD, including all writebacks.
fn reset_tx_header<const TX: usize>(a: *mut DmaArena<TX>, len: usize, ack: Ack) {
    unsafe {
        let start = addr_of_mut!((*a).frame) as u32;
        addr_of_mut!((*a).tx).write(TxHeader {
            magic: 0xcafebabe,
            start,
            end: start + len as u32 - 1,
            len: len as u32 + 4,
            policy: addr_of_mut!((*a).policy) as u32,
            mac1: if ack == Ack::Normal { 0x200 } else { 0 },
            mac2: 0x100,
            ..Default::default()
        });
    }
}

struct Flight {
    seq: u32,
    start: u32,
    halt_requested: bool,
}
pub struct Engine<const TX_CAP: usize> {
    mac: Mac,
    arena: *mut DmaArena<TX_CAP>,
    headers: List,
    payloads: List,
    flight: Option<Flight>,
    pub starved: u32,
    pub recycled: u32,
}
impl<const TX_CAP: usize> Engine<TX_CAP> {
    pub fn faults(&mut self) -> Result<(), &'static str> {
        let general = read(P + 0x6c);
        const FATAL: u32 = (1 << 8) | (0x3f << 12) | (7 << 20) | (3 << 24);
        if general & FATAL != 0 {
            return Err("general MAC/DMA fault");
        }
        if general & (1 << 7) != 0 {
            self.starved += 1;
            write(P + 0x70, 1 << 7)
        }
        Ok(())
    }
    pub fn medium_time(&self) -> u32 {
        read(tx_addr(self.arena) + 64)
    }
    pub fn transition(&mut self, request: u32) -> Result<u32, &'static str> {
        if !self.tx_free() {
            return Err("MAC transition during TX");
        }
        self.mac.transition(request)
    }
    pub fn state(&self) -> u32 {
        self.mac.state()
    }
    pub fn identity(
        &mut self,
        local: [u8; 6],
        bssid: [u8; 6],
        filter: ReceiveFilter,
    ) -> Result<(), &'static str> {
        if !self.tx_free() {
            return Err("identity during TX");
        }
        self.mac.identity(local, bssid, filter)
    }
    pub fn diagnostics(&self, visit: impl FnMut(&str, u32, usize)) {
        dump_descriptors(self.arena, visit);
    }

    /// Program the existing calibrated legacy policies when TX is CPU-owned.
    /// A separate protected policy selects both address lookup and key slot.
    pub fn configure_profiles(
        &mut self,
        phy: &Phy,
        link_rate: LegacyRate,
        cap: i8,
        ccmp_key: CcmpKey,
        lower_power: bool,
    ) -> Result<(u8, u8, u8), &'static str> {
        if !self.tx_free() {
            return Err("active TX policy");
        }
        let direct_rate = LegacyRate::DSSS_1_MBPS;
        let (direct, nominal) = phy.calibrated_power(direct_rate, cap)?;
        let (link, _) = phy.calibrated_power(link_rate, cap)?;
        let lower = if lower_power {
            phy.calibrated_power(direct_rate, nominal - 2)?.0
        } else {
            direct
        };
        let a = self.arena;
        unsafe {
            let mut base = addr_of_mut!((*a).policy).read();
            base.powers[0] = u32::from(direct.0);
            addr_of_mut!((*a).policy).write(base);
            for i in 0..3 {
                let mut p = base;
                if i == 2 {
                    p.powers[0] = u32::from(lower.0);
                } else {
                    p.rates[0] = 0x400 | u32::from(link_rate.index());
                    p.powers[0] = u32::from(link.0);
                    let key = u32::from(ccmp_key.slot());
                    p.mac1 = if i == 1 { (key << 10) | key } else { 0 };
                }
                addr_of_mut!((*a).ap_policy[i]).write(p);
            }
        }
        Ok((direct.0, link.0, lower.0))
    }

    pub fn key(
        &mut self,
        slot: CcmpKey,
        address: [u8; 6],
        key: Option<&[u8; 16]>,
    ) -> Result<(), &'static str> {
        if !self.tx_free() {
            return Err("key install during TX");
        }
        super::key_slot(slot, address, key)
    }

    /// Override the observed 0xffff0704 policy word. Caller must establish
    /// undocumented retry encodings on the actual MAC before using them.
    pub unsafe fn set_retry_word(
        &mut self,
        profile: TxProfile,
        word: u32,
    ) -> Result<(), &'static str> {
        if !self.tx_free() {
            return Err("active TX policy");
        }
        let target = self.policy(profile);
        write(target + 16, word);
        Ok(())
    }
    fn policy(&self, profile: TxProfile) -> u32 {
        let a = self.arena;
        unsafe {
            match profile {
                TxProfile::Direct => addr_of_mut!((*a).policy) as u32,
                TxProfile::LegacyLink => addr_of_mut!((*a).ap_policy[0]) as u32,
                TxProfile::Ccmp => addr_of_mut!((*a).ap_policy[1]) as u32,
                TxProfile::Alternate => addr_of_mut!((*a).ap_policy[2]) as u32,
            }
        }
    }
    pub fn tx_free(&self) -> bool {
        self.flight.is_none()
    }
    pub fn submit(
        &mut self,
        seq: u32,
        frame: &[u8],
        now: u32,
        profile: TxProfile,
        ack: Ack,
    ) -> Result<(), &'static str> {
        if !self.tx_free() || read(P + 0x188) >> 16 & 3 != 0 {
            return Err("VO slot not CPU-owned");
        }
        let a = self.arena;
        let h = tx_addr(a);
        if !(24..=TX_CAP).contains(&frame.len()) {
            return Err("invalid TX extent");
        }
        if profile == TxProfile::Ccmp && (frame.len() < 32 || frame[1] & 0x40 == 0) {
            return Err("CCMP TX needs Protected and an eight-byte security header");
        }
        let policy = self.policy(profile);
        if read(policy) != 0xbadcab1e {
            return Err("unconfigured TX policy");
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                addr_of_mut!((*a).frame).cast(),
                frame.len(),
            );
        }
        reset_tx_header(a, frame.len(), ack);
        if profile != TxProfile::Direct {
            write(h + 36, policy);
        }
        if profile == TxProfile::Ccmp {
            write(h + 24, frame.len() as u32 + 12);
        }
        write(P + 0x7c, 1 << 9);
        self.flight = Some(Flight {
            seq,
            start: now,
            halt_requested: false,
        });
        publish(P + 0x1a8, h, 0x1000);
        Ok(())
    }
    pub fn completion(&mut self, now: u32) -> Result<Option<TxCompletion>, &'static str> {
        let Some(f) = self.flight.as_mut() else {
            return Ok(None);
        };
        if now.wrapping_sub(f.start) >= 2_000_000 {
            return Err("TX done/quiesce timeout");
        }
        let status = read(tx_addr(self.arena) + 60);
        if status >> 31 == 0 {
            return Ok(None);
        }
        fence();
        if read(P + 0x188) >> 16 & 3 != 0 {
            if !f.halt_requested {
                write(P + 0x180, 0x80000); // vendor VO-only halt; RX keeps running
                fence();
                f.halt_requested = true;
            }
            return Ok(None);
        }
        if f.halt_requested {
            write(P + 0x184, 0x80000)
        }
        write(P + 0x7c, 1 << 9);
        fence();
        let seq = f.seq;
        self.flight = None;
        Ok(Some(TxCompletion {
            cookie: seq,
            raw: status,
        }))
    }
    pub fn receive_raw(&mut self, bytes: &mut [u8]) -> Result<Option<RxMeta>, &'static str> {
        let a = self.arena;
        let h = self.headers.node(a, 0);
        let status = read(h + 64);
        if status & 0x4000 == 0 {
            return Ok(None);
        }
        fence();
        if read(h + 4) != self.headers.node(a, 1) {
            return Err("RX header chain mismatch");
        }
        let length = read(h + 28) & 0xffff;
        let mut p = read(h + 8);
        let mut count = 0;
        let mut copied = 0;
        let rssi = (read(h + 48) >> 24) as i8;
        let tsf = read(h + 32);
        // Only follow links belonging to the consumed prefix of OUR list.
        while p != 0 {
            if count >= LIVE || p != self.payloads.node(a, count) {
                return Err("RX payload chain mismatch");
            }
            let base = buffer(a, self.payloads.order[count]);
            let end = read(p + 12);
            if read(p + 8) != base || !(base..base + BUFFER as u32).contains(&end) {
                return Err("RX payload extent");
            }
            let take = (bytes.len().min(length as usize) - copied).min((end - base + 1) as usize);
            for (i, b) in bytes[copied..copied + take].iter_mut().enumerate() {
                *b = unsafe { read_volatile((base as *const u8).add(i)) };
            }
            copied += take;
            count += 1;
            if read(p + 16) & 1 != 0 {
                break;
            }
            p = read(p + 4);
            if p == 0 {
                return Err("unterminated RX packet");
            }
        }
        if length != 0 && count == 0 {
            return Err("RX length without payload");
        }
        write(P + 0x7c, read(P + 0x78) & 0xa0000);
        if count > 0 {
            self.payloads.recycle(a, count)?
        }
        self.headers.recycle(a, 1)?;
        self.recycled += 1;
        Ok(Some(RxMeta {
            length: length as usize,
            copied,
            status,
            tsf,
            rssi,
            good: length != 0 && status & 0x2000 != 0 && status & 0x1e0 == 0,
        }))
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ack {
    Normal,
    None,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TxProfile {
    Direct,
    LegacyLink,
    Ccmp,
    Alternate,
}
#[derive(Clone, Copy, Debug)]
pub struct TxCompletion {
    pub cookie: u32,
    pub raw: u32,
}
impl TxCompletion {
    pub const fn done(self) -> bool {
        self.raw >> 31 != 0
    }
    pub const fn success(self) -> bool {
        self.raw & 0x8081_0000 == 0x8080_0000
    }
    pub const fn retries(self) -> u8 {
        (self.raw >> 8) as u8
    }
    pub const fn retry_limit(self) -> bool {
        self.raw & (1 << 16) != 0
    }
}
#[derive(Clone, Copy, Debug)]
pub struct RxMeta {
    pub status: u32,
    pub tsf: u32,
    pub length: usize,
    pub copied: usize,
    pub rssi: i8,
    pub good: bool,
}
impl RxMeta {
    pub const fn ccmp(self) -> CcmpRx {
        CcmpRx::from_status(self.status)
    }
    pub const fn truncated(self) -> bool {
        self.copied < self.length
    }
}
