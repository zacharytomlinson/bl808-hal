use core::ptr::addr_of_mut;

macro_rules! descriptor {
    ($name:ident,$size:literal; $($field:ident:$ty:ty=$off:literal),+ $(,)?)=>{
        #[repr(C)]
        #[derive(Clone,Copy,Default)]
        pub(super) struct $name { $(pub(super) $field:$ty),+ }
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

pub(super) const N: usize = 5;
pub(super) const LIVE: usize = N - 1;
pub(super) const BUFFER: usize = 1736;
#[repr(C, align(64))]
pub struct DmaArena<const TX_CAP: usize> {
    pub(super) tx: TxHeader,
    pub(super) policy: Policy,
    pub(super) frame: [u8; TX_CAP],
    pub(super) rh: [RxHeader; N],
    pub(super) rp: [RxPbd; N],
    pub(super) buffers: [[u8; BUFFER]; N],
    pub(super) extra_policies: [Policy; 3],
}
impl<const TX_CAP: usize> DmaArena<TX_CAP> {
    pub(super) const LAYOUT: () = {
        assert!(core::mem::offset_of!(Self, tx) == 0);
        assert!(core::mem::offset_of!(Self, policy) == 68);
        assert!(core::mem::offset_of!(Self, frame) == 120);
        assert!(core::mem::offset_of!(Self, rh) == (120 + TX_CAP).next_multiple_of(4));
        assert!(core::mem::offset_of!(Self, rp) == core::mem::offset_of!(Self, rh) + 340);
        assert!(core::mem::offset_of!(Self, buffers) == core::mem::offset_of!(Self, rp) + 100);
        assert!(core::mem::align_of::<Self>() == 64);
    };
    /// Inspect a persistent arena using the supplied volatile reader.
    ///
    /// # Safety
    /// The address must identify a fully initialized and mapped arena for the
    /// entire call. The reader may only perform bounded volatile reads of
    /// those words. Never form references into memory owned by DMA or mutate
    /// the arena from the callback.
    pub unsafe fn diagnostic_words(a: *mut Self, visit: impl FnMut(&str, u32, usize)) {
        dump_descriptors(a, visit);
    }
}
pub(super) fn dump_descriptors<const TX_CAP: usize>(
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

pub(super) const THD_MAGIC: u32 = 0xcafe_babe;
pub(super) const POLICY_MAGIC: u32 = 0xbadc_ab1e;
pub(super) const RHD_MAGIC: u32 = 0xbaad_f00d;
pub(super) const RX_PBD_MAGIC: u32 = 0xc0de_dbad;
pub(super) const MPDU_HEADER_BYTES: usize = 24;
pub(super) const FCS_BYTES: u32 = 4;
pub(super) const CCMP_HEADER_BYTES: usize = 8;
pub(super) const CCMP_MIC_BYTES: u32 = 8;
pub(super) const FC_PROTECTED: u8 = 0x40;
pub(super) const THD_ACK_REQUEST: u32 = 0x200;
// This word is observed in the standalone internal frame template.
pub(super) const THD_MAC2_RAW: u32 = 0x100;
pub(super) const LEGACY_RATE_TEMPLATE: u32 = 0x400;
pub(super) const RETRY_WORD_RAW: u32 = 0xffff_0704;

pub(super) fn buffer<const TX: usize>(a: *mut DmaArena<TX>, index: usize) -> u32 {
    unsafe { addr_of_mut!((*a).buffers[index]) as u32 }
}
pub(super) fn tx_addr<const TX: usize>(a: *mut DmaArena<TX>) -> u32 {
    unsafe { addr_of_mut!((*a).tx) as u32 }
}
