//! Four hardware policy entries backed by the DMA arena.
use super::{descriptors::*, key_slot, Engine, Error};
use crate::{
    mmio::write,
    phy::{self, LegacyRate, Phy, PowerIndex},
    security::CcmpKey,
};
use core::{mem::offset_of, ptr::addr_of_mut};

const POLICY_MAC2: u32 = offset_of!(Policy, mac2) as u32;
const POLICY_PEER_INDEX_SHIFT: u32 = 10;
const PAIRWISE_TX_SLOT: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicySlot {
    Slot0,
    Slot1,
    Slot2,
    Slot3,
}
impl PolicySlot {
    pub const COUNT: usize = 4;
    const ALL: [Self; Self::COUNT] = [Self::Slot0, Self::Slot1, Self::Slot2, Self::Slot3];
    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxSecurity {
    Clear,
    /// The calibrated standalone descriptor encoding uses the same slot for
    /// key selection and receiver lookup. Only pairwise slot 8 is supported.
    Ccmp(CcmpKey),
}
#[derive(Clone, Copy, Debug)]
pub struct PolicyConfig {
    pub rate: LegacyRate,
    pub power_backoff_db: u8,
    pub security: TxSecurity,
}

pub(super) struct ConfiguredPolicies {
    pub(super) phy_generation: u32,
    pub(super) security: [TxSecurity; PolicySlot::COUNT],
}

impl<const TX_CAP: usize> Engine<TX_CAP> {
    /// Resolve all slots through the calibrated PHY table under one conducted
    /// power ceiling. The board supplies its current permitted ceiling. A
    /// failed calibration or invalid request revokes the old configuration.
    pub fn configure_policies(
        &mut self,
        phy: &Phy,
        cap_dbm: i8,
        configs: [PolicyConfig; PolicySlot::COUNT],
    ) -> Result<[u8; PolicySlot::COUNT], Error> {
        self.policies = None;
        self.require_tx_idle()?;
        let generation = phy.calibrated_generation().map_err(Error::Power)?;
        if configs
            .iter()
            .any(|c| matches!(c.security, TxSecurity::Ccmp(key) if key.slot() != PAIRWISE_TX_SLOT))
        {
            return Err(Error::SecurityPolicy);
        }

        let mut power: [Option<(PowerIndex, i8)>; PolicySlot::COUNT] = [None; PolicySlot::COUNT];
        let mut indices = [0; PolicySlot::COUNT];
        for (i, c) in configs.iter().enumerate() {
            let previous = configs[..i]
                .iter()
                .position(|p| p.rate == c.rate && p.power_backoff_db == c.power_backoff_db);
            let level = if let Some(previous) = previous {
                power[previous].unwrap()
            } else {
                let base = configs[..i]
                    .iter()
                    .position(|p| p.rate == c.rate && p.power_backoff_db == 0);
                let nominal = if let Some(base) = base {
                    power[base].unwrap()
                } else {
                    phy.calibrated_power(c.rate, cap_dbm)
                        .map_err(Error::Power)?
                };
                if c.power_backoff_db == 0 {
                    nominal
                } else {
                    let cap = i8::try_from(c.power_backoff_db)
                        .ok()
                        .and_then(|db| nominal.1.checked_sub(db))
                        .ok_or(Error::Power(phy::Error::PowerBelowRange))?;
                    phy.calibrated_power(c.rate, cap).map_err(Error::Power)?
                }
            };
            power[i] = Some(level);
            indices[i] = level.0.bits();
        }

        let mut entry = unsafe { addr_of_mut!((*self.arena).policy).read() };
        entry.mac2 = RETRY_WORD_RAW;
        for (i, slot) in PolicySlot::ALL.into_iter().enumerate() {
            let config = configs[i];
            entry.rates[0] = LEGACY_RATE_TEMPLATE | u32::from(config.rate.index());
            entry.powers[0] = u32::from(indices[i]);
            entry.mac1 = match config.security {
                TxSecurity::Clear => 0,
                TxSecurity::Ccmp(key) => {
                    let index = u32::from(key.slot());
                    index << POLICY_PEER_INDEX_SHIFT | index
                }
            };
            unsafe {
                (self.policy_address(slot) as *mut Policy).write(entry);
            }
        }
        self.policies = Some(ConfiguredPolicies {
            phy_generation: generation,
            security: configs.map(|c| c.security),
        });
        Ok(indices)
    }

    /// Programs known CCMP slots, with group slots reserved for receive.
    /// Pairwise TX becomes available only after the hardware acknowledges
    /// installation. A key operation timeout requires a domain reset.
    pub fn key(
        &mut self,
        slot: CcmpKey,
        address: [u8; 6],
        key: Option<&[u8; 16]>,
    ) -> Result<(), Error> {
        self.require_tx_idle()?;
        let pairwise = slot.slot() == PAIRWISE_TX_SLOT;
        if key.is_some()
            && ((pairwise && (address[0] & 1 != 0 || address == [0; 6]))
                || (!pairwise && address != [255; 6]))
        {
            return Err(Error::KeyAddress);
        }
        if pairwise {
            self.pairwise_peer = None;
        }
        if let Err(error) = key_slot(slot, address, key) {
            self.poisoned = true;
            return Err(error);
        }
        if pairwise && key.is_some() {
            self.pairwise_peer = Some(address);
        }
        Ok(())
    }

    /// Override only the observed policy MAC2 word until the next policy configuration.
    ///
    /// # Safety
    /// Qualify the complete word for the active MAC revision and region. Its
    /// individual retry and control fields are incompletely understood. The
    /// supplied word must preserve all non-retry settings, including the
    /// assumptions used to enforce the calibrated transmit policy.
    pub unsafe fn set_retry_word(&mut self, slot: PolicySlot, word: u32) -> Result<(), Error> {
        self.require_tx_idle()?;
        if self.policies.is_none() {
            return Err(Error::PoliciesUninitialized);
        }
        write(self.policy_address(slot) + POLICY_MAC2, word);
        Ok(())
    }

    pub(super) fn policy_address(&self, slot: PolicySlot) -> u32 {
        unsafe {
            match slot {
                PolicySlot::Slot0 => addr_of_mut!((*self.arena).policy) as u32,
                _ => addr_of_mut!((*self.arena).extra_policies[slot.index() - 1]) as u32,
            }
        }
    }
}
