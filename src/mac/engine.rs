use super::{
    descriptors::*, policy::ConfiguredPolicies, regs as r, rx::List, tx::reset_tx_header, Ack,
    Error, Mac, ReceiveFilter,
};
use crate::{
    dma::{Address, WRAM},
    mmio::{fence, read, write},
};
use core::{mem::MaybeUninit, ptr::addr_of_mut};

const MAX_TX_PAYLOAD_BYTES: usize = 4084;
// These values preserve the prepublication diagnostic image. They cannot
// be used for transmission before configure_policies has succeeded.
const INITIAL_DUMP_FRAME_BYTES: usize = 56;
const INITIAL_DUMP_POWER_RAW: u32 = 0x50;
const POLICY_CHAIN_SHIFT: u32 = 14;

pub(super) fn publish(head_register: u32, address: u32, command: u32) {
    fence(); // descriptor and frame contents before the device can see the head
    write(head_register, address);
    fence(); // MMIO head assignment before starting the engine
    write(r::DMA_DOORBELL, command);
    fence();
}
impl Mac {
    /// Claim a permanent uncached WRAM arena, once, with MAC idle. The board
    /// reserves the object in its linker script and excludes all cached aliases.
    pub fn prepare<const TX_CAP: usize>(
        self,
        arena: &'static mut MaybeUninit<DmaArena<TX_CAP>>,
        mut dump: impl FnMut(&str, u32, usize),
    ) -> Result<Engine<TX_CAP>, Error> {
        let () = DmaArena::<TX_CAP>::LAYOUT;
        let a = arena.as_mut_ptr();
        let chains = u32::from(self.chains);
        if !(MPDU_HEADER_BYTES..=MAX_TX_PAYLOAD_BYTES).contains(&TX_CAP)
            || !(1..=7).contains(&chains)
            || self.state() & r::MAC_STATE_MASK != 0
            || !crate::dma::full_wram_selected()
        {
            return Err(Error::DmaConfiguration);
        }
        Address::checked(
            a as usize,
            core::mem::size_of::<DmaArena<TX_CAP>>(),
            64,
            WRAM,
        )
        .map_err(|_| Error::ArenaAddress)?;
        unsafe {
            core::ptr::write_bytes(a, 0, 1); // before publication; .dma is NOLOAD
            let rh = addr_of_mut!((*a).rh).cast::<RxHeader>();
            let rp = addr_of_mut!((*a).rp).cast::<RxPbd>();
            for i in 0..N {
                let buf = addr_of_mut!((*a).buffers[i]) as u32;
                rh.add(i).write(RxHeader {
                    magic: RHD_MAGIC,
                    next: if i + 1 < N { rh.add(i + 1) as u32 } else { 0 },
                    ..Default::default()
                });
                rp.add(i).write(RxPbd {
                    magic: RX_PBD_MAGIC,
                    next: if i + 1 < N { rp.add(i + 1) as u32 } else { 0 },
                    start: buf,
                    end: buf + BUFFER as u32 - 1,
                    ..Default::default()
                });
            }
            let policy = addr_of_mut!((*a).policy);
            policy.write(Policy {
                magic: POLICY_MAGIC,
                phy1: (chains - 1) << POLICY_CHAIN_SHIFT,
                phy2: (1 << chains) - 1,
                mac2: RETRY_WORD_RAW,
                rates: [LEGACY_RATE_TEMPLATE, 0, 0, 0],
                powers: [INITIAL_DUMP_POWER_RAW, 0, 0, 0],
                ..Default::default()
            });
            reset_tx_header(a, TX_CAP.min(INITIAL_DUMP_FRAME_BYTES), Ack::Normal);
            fence();
            dump("THD", addr_of_mut!((*a).tx) as u32, 17);
            dump("policy", policy as u32, 13);
            dump("RHD head", rh.add(1) as u32, 17);
            dump("PBD head", rp.add(1) as u32, 5);
            publish(r::RX_HEADER_HEAD, rh.add(1) as u32, r::RX_HEADER_START);
            publish(r::RX_PAYLOAD_HEAD, rp.add(1) as u32, r::RX_PAYLOAD_START);
        }
        Ok(Engine {
            mac: self,
            arena: a,
            headers: List::new(true),
            payloads: List::new(false),
            flight: None,
            policies: None,
            pairwise_peer: None,
            poisoned: false,
            starved: 0,
            recycled: 0,
        })
    }
}

pub struct Engine<const TX_CAP: usize> {
    mac: Mac,
    pub(super) arena: *mut DmaArena<TX_CAP>,
    pub(super) headers: List,
    pub(super) payloads: List,
    pub(super) flight: Option<super::tx::Flight>,
    pub(super) policies: Option<ConfiguredPolicies>,
    pub(super) pairwise_peer: Option<[u8; 6]>,
    pub(super) poisoned: bool,
    pub starved: u32,
    pub recycled: u32,
}

impl<const TX_CAP: usize> Engine<TX_CAP> {
    pub(super) fn check_live(&self) -> Result<(), Error> {
        if self.poisoned {
            Err(Error::Poisoned)
        } else {
            Ok(())
        }
    }
    pub(super) fn require_tx_idle(&self) -> Result<(), Error> {
        self.check_live()?;
        if self.flight.is_some() || read(r::DMA_STATUS) & r::VO_BUS_STATE_MASK != 0 {
            return Err(Error::FifoBusy);
        }
        Ok(())
    }
    pub fn faults(&mut self) -> Result<(), Error> {
        self.check_live()?;
        let general = read(r::GENERAL_STATUS);
        if general & r::GENERAL_FATAL != 0 {
            self.poisoned = true;
            return Err(Error::DmaFault);
        }
        if general & r::RX_EMPTY != 0 {
            self.starved = self.starved.wrapping_add(1);
            write(r::GENERAL_ACK, r::RX_EMPTY);
        }
        Ok(())
    }
    pub fn transition(&mut self, request: u32) -> Result<u32, Error> {
        self.require_tx_idle()?;
        let result = self.mac.change_state(request);
        if matches!(result, Err(Error::StateTimeout(_))) {
            self.poisoned = true;
        }
        result
    }
    pub fn state(&self) -> u32 {
        self.mac.state()
    }
    pub fn identity(
        &mut self,
        local: [u8; 6],
        bssid: [u8; 6],
        filter: ReceiveFilter,
    ) -> Result<(), Error> {
        self.require_tx_idle()?;
        self.mac.identity(local, bssid, filter)?;
        self.pairwise_peer = None;
        Ok(())
    }
    pub fn diagnostics(&self, visit: impl FnMut(&str, u32, usize)) {
        dump_descriptors(self.arena, visit);
    }
    pub fn tx_free(&self) -> bool {
        !self.poisoned && self.flight.is_none()
    }
}
