//! One outstanding VO exchange, from submission through hardware quiescence.
use super::{descriptors::*, engine::publish, regs as r, Engine, Error, PolicySlot, TxSecurity};
use crate::{
    mmio::{fence, read, write},
    phy::Phy,
    time,
};
use core::{mem::offset_of, ptr::addr_of_mut};

const THD_POLICY: u32 = offset_of!(TxHeader, policy) as u32;
const THD_LENGTH: u32 = offset_of!(TxHeader, len) as u32;
const THD_STATUS: u32 = offset_of!(TxHeader, status) as u32;
const THD_MEDIUM_TIME: u32 = offset_of!(TxHeader, medium_time) as u32;
const TX_DONE: u32 = 1 << 31;
const TX_SUCCESS: u32 = 1 << 23;
const TX_RETRY_LIMIT: u32 = 1 << 16;
const TX_RETRY_SHIFT: u32 = 8;
const TX_DEADLINE_US: u64 = 2_000_000;
const FC_LEGACY_DATA: u8 = 0x08;
const FC_DS_MASK: u8 = 3;
const CCMP_EXT_IV_PAIRWISE: u8 = 0x20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ack {
    Normal,
    None,
}

#[derive(Clone, Copy, Debug)]
pub struct TxCompletion {
    pub cookie: u32,
    pub raw: u32,
}
impl TxCompletion {
    pub const fn done(self) -> bool {
        self.raw & TX_DONE != 0
    }
    pub const fn success(self) -> bool {
        self.raw & (TX_DONE | TX_SUCCESS | TX_RETRY_LIMIT) == TX_DONE | TX_SUCCESS
    }
    pub const fn retries(self) -> u8 {
        (self.raw >> TX_RETRY_SHIFT) as u8
    }
    pub const fn retry_limit(self) -> bool {
        self.raw & TX_RETRY_LIMIT != 0
    }
}

pub(super) struct Flight {
    cookie: u32,
    started_us: u64,
    halt_requested: bool,
}

// Called before initial publication or after both done and VO idle.
pub(super) fn reset_tx_header<const TX: usize>(a: *mut DmaArena<TX>, len: usize, ack: Ack) {
    unsafe {
        let start = addr_of_mut!((*a).frame) as u32;
        addr_of_mut!((*a).tx).write(TxHeader {
            magic: THD_MAGIC,
            start,
            end: start + len as u32 - 1,
            len: len as u32 + FCS_BYTES,
            policy: addr_of_mut!((*a).policy) as u32,
            mac1: if ack == Ack::Normal {
                THD_ACK_REQUEST
            } else {
                0
            },
            mac2: THD_MAC2_RAW,
            ..Default::default()
        });
    }
}

impl<const TX_CAP: usize> Engine<TX_CAP> {
    pub fn medium_time(&self) -> u32 {
        read(tx_addr(self.arena) + THD_MEDIUM_TIME)
    }

    /// Submit with the current Phy and one of the configured policy slots.
    /// Pairwise CCMP needs a legacy data header, an eight-byte CCMP header
    /// (key ID 0), plaintext, and an installed key for Address 1. The caller
    /// owns the packet-number lifetime. A clear policy requires a clear frame.
    pub fn submit(
        &mut self,
        phy: &Phy,
        cookie: u32,
        frame: &[u8],
        slot: PolicySlot,
        ack: Ack,
    ) -> Result<(), Error> {
        self.require_tx_idle()?;
        let policies = self.policies.as_ref().ok_or(Error::PoliciesUninitialized)?;
        if phy.calibrated_generation() != Ok(policies.phy_generation) {
            return Err(Error::PoliciesStale);
        }
        if !(MPDU_HEADER_BYTES..=TX_CAP).contains(&frame.len()) {
            return Err(Error::FrameLength);
        }
        let protected = frame[1] & FC_PROTECTED != 0;
        let ccmp = match policies.security[slot.index()] {
            TxSecurity::Clear if !protected => false,
            TxSecurity::Clear => return Err(Error::SecurityHeader),
            TxSecurity::Ccmp(_) => {
                if !protected
                    || frame.len() < MPDU_HEADER_BYTES + CCMP_HEADER_BYTES
                    || frame[0] != FC_LEGACY_DATA
                    || frame[1] & FC_DS_MASK == FC_DS_MASK
                    || frame[MPDU_HEADER_BYTES + 2] != 0
                    || frame[MPDU_HEADER_BYTES + 3] != CCMP_EXT_IV_PAIRWISE
                {
                    return Err(Error::SecurityHeader);
                }
                if !self.pairwise_peer.is_some_and(|peer| frame[4..10] == peer) {
                    return Err(Error::KeyMissing);
                }
                true
            }
        };
        let started_us = time::now_us().map_err(Error::Clock)?;
        let a = self.arena;
        let h = tx_addr(a);
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                addr_of_mut!((*a).frame).cast(),
                frame.len(),
            );
        }
        reset_tx_header(a, frame.len(), ack);
        if slot != PolicySlot::Slot0 {
            write(h + THD_POLICY, self.policy_address(slot));
        }
        if ccmp {
            write(
                h + THD_LENGTH,
                frame.len() as u32 + FCS_BYTES + CCMP_MIC_BYTES,
            );
        }
        write(r::TX_RX_ACK, r::TX_VO_INDICATION);
        self.flight = Some(Flight {
            cookie,
            started_us,
            halt_requested: false,
        });
        publish(r::VO_HEAD, h, r::VO_START);
        Ok(())
    }

    /// Poll without blocking. An expired deadline leaves the exchange owned
    /// by hardware and poisons the engine until the domain is reset.
    pub fn completion(&mut self) -> Result<Option<TxCompletion>, Error> {
        self.check_live()?;
        let Some(f) = self.flight.as_mut() else {
            return Ok(None);
        };
        let now_us = match time::now_us() {
            Ok(now_us) => now_us,
            Err(error) => {
                self.poisoned = true;
                return Err(Error::Clock(error));
            }
        };
        if now_us.wrapping_sub(f.started_us) >= TX_DEADLINE_US {
            self.poisoned = true;
            return Err(Error::TxDeadline);
        }
        let status = read(tx_addr(self.arena) + THD_STATUS);
        if status & TX_DONE == 0 {
            return Ok(None);
        }
        fence();
        if read(r::DMA_STATUS) & r::VO_BUS_STATE_MASK != 0 {
            if !f.halt_requested {
                write(r::DMA_DOORBELL, r::VO_HALT); // VO-only, RX keeps running
                fence();
                f.halt_requested = true;
            }
            return Ok(None);
        }
        if f.halt_requested {
            write(r::DMA_HALT_CLEAR, r::VO_HALT);
        }
        write(r::TX_RX_ACK, r::TX_VO_INDICATION);
        fence();
        let cookie = f.cookie;
        self.flight = None;
        Ok(Some(TxCompletion {
            cookie,
            raw: status,
        }))
    }
}
