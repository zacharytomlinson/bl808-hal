//! Native single-owner 802.11 MAC and bounded DMA.
use crate::{
    mmio::{change, fence, read, write},
    phy,
    security::CcmpKey,
    time::{self, PollBudget, WaitError},
};
mod descriptors;
mod engine;
mod policy;
mod regs;
mod rx;
mod tx;
pub use descriptors::DmaArena;
pub use engine::Engine;
pub use policy::{PolicyConfig, PolicySlot, TxSecurity};
use regs as r;
#[cfg(not(target_arch = "riscv32"))]
pub(crate) use regs::{C, P};
pub use rx::{RxError, RxMeta};
pub use tx::{Ack, TxCompletion};

const MAC_WAIT: PollBudget = PollBudget::new(250_000, 8_000_000);
const KEY_WAIT: PollBudget = PollBudget::new(50_000, 1_600_000);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    State,
    StateTimeout(WaitError),
    ResetTimeout(WaitError),
    Timing,
    KeyRamCapacity,
    Chains,
    DmaConfiguration,
    ArenaAddress,
    FifoBusy,
    DmaFault,
    Poisoned,
    Power(phy::Error),
    PoliciesUninitialized,
    PoliciesStale,
    SecurityPolicy,
    KeyAddress,
    KeyBusy,
    KeyMissing,
    KeyTimeout(WaitError),
    FrameLength,
    SecurityHeader,
    Clock(time::Error),
    TxDeadline,
    Rx(RxError),
}

#[derive(Copy, Clone, Debug)]
pub struct ReceiveFilter(u32);
impl ReceiveFilter {
    pub const DIRECT: Self = Self(0x01000080);
    pub const INFRASTRUCTURE_AND_DIRECT: Self = Self(0x05008488);
    /// # Safety
    /// Use only a verified receive-mask encoding for the running MAC version,
    /// compatible with the caller's RX descriptor and security mode.
    pub const unsafe fn from_bits(raw: u32) -> Self {
        Self(raw)
    }
    pub const fn bits(self) -> u32 {
        self.0
    }
}

pub struct Mac {
    chains: u8,
    _exclusive: core::marker::PhantomData<*mut ()>,
}
impl Mac {
    /// Claim an initialized clock domain.
    ///
    /// # Safety
    /// Only one MAC owner may exist. Domain reset must have completed, queues
    /// must be quiescent, and the 1 MHz MTIME and WLAN clocks must remain live.
    /// Serialize with any other core and the PHY owner for the full lifetime.
    pub unsafe fn claim_after_reset() -> Self {
        Self {
            chains: 0,
            _exclusive: core::marker::PhantomData,
        }
    }
    /// Enter idle before supplying the DMA arena. ACTIVE is owned by Engine.
    pub fn idle(&mut self) -> Result<u32, Error> {
        self.change_state(r::STATE_IDLE)
    }

    fn change_state(&mut self, request: u32) -> Result<u32, Error> {
        if !matches!(request, r::STATE_IDLE | r::STATE_ACTIVE) {
            return Err(Error::State);
        }
        let before = time::now_us_low();
        write(r::STATE, request << r::MAC_REQUEST_SHIFT);
        fence();
        MAC_WAIT
            .wait(|| read(r::STATE) & r::MAC_STATE_MASK == request)
            .map_err(Error::StateTimeout)?;
        Ok(time::now_us_low().wrapping_sub(before))
    }
    // hal_machw_init in archive instruction order. Preserve reset-derived delays.
    pub fn initialize(&mut self, timing_readback: impl FnOnce(u32)) -> Result<u32, Error> {
        self.chains = 0;
        write(r::SOFT_RESET, r::SOFT_RESET_REQUEST);
        MAC_WAIT
            .wait(|| read(r::SOFT_RESET) == 0)
            .map_err(Error::ResetTimeout)?;
        write(r::COEX_TIMING_RAW, r::COEX_TIMING_INIT_RAW);
        change(r::COEX_CONTROL_RAW, 0, r::COEX_ENABLE_BIT);
        change(r::COEX_CONTROL_RAW, r::COEX_ENABLE_BIT, 0);
        write(r::COEX_CONTROL_RAW, r::COEX_CONTROL_INIT_RAW);
        change(r::COEX_CONTROL_RAW, 0, r::COEX_ENABLE_BIT);
        change(r::COEX_CONTROL_RAW, r::COEX_CLEAR_RAW, 0);
        write(r::EXTERNAL_COEX_CONTROL_RAW, r::EXTERNAL_COEX_INIT_RAW);
        write(r::COEX_MODE_RAW, 1);
        write(r::EXTERNAL_COEX_DELAY_RAW, r::EXTERNAL_COEX_DELAY_INIT_RAW);
        let old_clock = read(r::TIMING_CLOCK) & r::MAC_CLOCK_MHZ_MASK;
        timing_readback(old_clock);
        if old_clock == 0 {
            return Err(Error::Timing);
        }
        change(r::TIMING_CLOCK, r::MAC_CLOCK_MHZ_MASK, r::MAC_CLOCK_MHZ);
        scale(r::TIMING_CLOCK, 8, 10, old_clock)?;
        change(
            r::TIMING_CLOCK,
            r::TIMING_CLOCK_WINDOW_MASK_RAW,
            r::TIMING_CLOCK_WINDOW_INIT_RAW,
        );
        scale(r::TIMING_SLOT, 8, 16, old_clock)?;
        change(
            r::TIMING_RX_RAW,
            r::TIMING_RX_WINDOW_MASK_RAW,
            r::TIMING_RX_WINDOW_INIT_RAW,
        );
        scale(r::TIMING_RX_RAW, 10, 10, old_clock)?;
        change(
            r::TIMING_RX_RAW,
            r::TIMING_RX_LOW_MASK_RAW,
            r::TIMING_RX_LOW_INIT_RAW,
        );
        change(
            r::TIMING_MODE_RAW,
            r::TIMING_MODE_MASK_RAW,
            r::TIMING_MODE_INIT_RAW,
        );
        for offset in [r::SIFS_B, r::SIFS_A] {
            scale(offset, 8, 16, old_clock)?
        }
        for shift in [20, 10, 0] {
            scale(r::RX_TIMINGS_RAW, shift, 10, old_clock)?
        }
        write(r::GENERAL_MASK, r::GENERAL_INIT_MASK);
        change(r::CONTROL, r::CTRL_CLEAR_AT_INIT_RAW, 0);
        if read(r::KEY_RAM_CONFIG) >> r::KEY_RAM_CAPACITY_SHIFT < r::REQUIRED_KEY_RAM_CAPACITY {
            return Err(Error::KeyRamCapacity);
        }
        write(r::KEY_RAM_CONFIG, r::KEY_RAM_INIT_RAW);
        write(r::TX_RX_MASK, r::TX_RX_INIT_MASK);
        change(r::CONTROL, 0, r::MAC_INIT_MODE_BITS_RAW);
        change(r::TX_CONTROL_RAW, 0, r::TX_INIT_ENABLE_RAW);
        write(r::RX_FILTER, r::RX_FILTER_INIT_RAW);
        write(r::HT_CONTROL_RAW, r::HT_CONTROL_INIT_RAW);
        write(r::RX_CONTROL_RAW, r::RX_CONTROL_INIT_RAW);
        write(r::FRAME_LIMIT_RAW, r::RX_FRAME_LIMIT);
        write(r::EDCA_CONTROL, 0);
        write(r::TX_POWER_LIMIT_RAW, r::POWER_LIMIT_INIT_RAW);
        change(r::CONTROL, 0, r::CTRL_INIT_BIT12_RAW);
        change(r::CONTROL, 0, r::CTRL_INIT_BIT13_RAW);
        write(r::DEBUG_SELECT_RAW, r::DEBUG_SELECT_INIT_RAW);
        change(r::TIME_CONTROL_RAW, 0, r::TIME_CONTROL_INIT_RAW);
        let chains = (read(r::MODEM_VERSION) >> r::MODEM_CHAIN_SHIFT) & r::MODEM_CHAIN_MASK;
        if !(1..=7).contains(&chains) {
            return Err(Error::Chains);
        }
        change(
            r::PHY_CONTROL,
            r::PHY_CHAIN_MASK,
            chains << r::PHY_CHAIN_SHIFT,
        );
        change(r::CONTROL, 0, r::CTRL_INIT_BIT25_RAW);
        self.chains = chains as u8;
        Ok(chains)
    }
    pub fn identity(
        &mut self,
        local: [u8; 6],
        bssid: [u8; 6],
        filter: ReceiveFilter,
    ) -> Result<(), Error> {
        if self.state() & r::MAC_STATE_MASK != 0 {
            return Err(Error::State);
        }
        // Match the mm_hw_info_set mode transition, then select just data to our RA.
        change(r::CONTROL, r::CTRL_IDENTITY_CLEAR, r::CTRL_IDENTITY_SET);
        write(r::TSF_CONTROL, r::TSF_CONTROL_INIT_RAW);
        write(r::TSF_LOW, 0);
        write(r::TSF_HIGH, 0);
        address(r::LOCAL_ADDR, local);
        address(r::BSSID, bssid);
        change(r::CONTROL, r::CTRL_IDENTITY_FLAGS_RAW, 0);
        write(r::RX_FILTER, filter.bits());
        fence();
        Ok(())
    }

    pub fn state(&self) -> u32 {
        read(r::STATE)
    }
    pub fn versions(&self) -> [u32; 3] {
        [read(r::VERSION1), read(r::VERSION2), read(r::MODEM_VERSION)]
    }
}

/// Reset the WLAN power/clock domains.
///
/// # Safety
/// Execute with no MAC/DMA or PHY owner, from XIP or OCRAM with a usable stack and
/// trap path. The reset can invalidate executable WRAM. The Phase 3 board's
/// XIP restore corridor is specific to its compressed image.
pub unsafe fn reset_domains() {
    change(r::WLAN_CLOCK_GATE, 0, r::WLAN_CLOCK_ENABLE);
    change(r::WLAN_MASTER_GATE, 0, r::WLAN_MASTER_ENABLE_RAW);
    change(
        r::WLAN_CLOCK_CONFIG,
        r::WLAN_CLOCK_SELECT_MASK,
        r::WLAN_CLOCK_SELECT_INIT,
    );
    for level in [0, r::WLAN_RESET_BIT, 0] {
        change(r::WLAN_RESET, r::WLAN_RESET_BIT, level);
        fence();
        let _ = read(r::WLAN_RESET);
        core::arch::asm!("nop", "nop", "nop", "nop");
    }
    change(
        crate::dma::WRAM_PARTITION,
        crate::dma::WRAM_PARTITION_MASK,
        0,
    );
    fence();
}

/// Read-only diagnostic getters, after WLAN clock setup. No key RAM exposed.
pub mod observe {
    use super::{r, read};
    pub fn configuration() -> [u32; 6] {
        [
            read(r::LOCAL_ADDR),
            read(r::LOCAL_ADDR_HIGH),
            read(r::BSSID),
            read(r::BSSID_HIGH),
            read(r::RX_FILTER),
            read(r::CONTROL) & r::CTRL_IDENTITY_READ_MASK,
        ]
    }
    pub fn cca_busy_raw() -> u32 {
        read(r::CCA_BUSY_RAW)
    }
    pub(crate) fn cca_delay_raw() -> u32 {
        read(r::CCA_DELAY_RAW)
    }
    pub fn nav_candidate() -> u32 {
        read(r::NAV_CANDIDATE) & r::NAV_CANDIDATE_MASK
    }
    pub fn cw_candidate() -> u32 {
        (read(r::CW_CANDIDATE) >> r::CW_CANDIDATE_SHIFT) & r::CW_CANDIDATE_MASK
    }
    pub fn tsf_low() -> u32 {
        read(r::TSF_LOW)
    }
    pub fn sifs() -> [u32; 2] {
        [read(r::SIFS_B), read(r::SIFS_A)]
    }
    pub fn contention() -> [u32; 4] {
        [
            read(r::EDCA_VO),
            read(r::EDCA_CONTROL),
            read(r::CCA_DELAY_RAW),
            read(r::TIMING_SLOT),
        ]
    }
}
fn scale(offset: u32, shift: u32, width: u32, old_clock: u32) -> Result<(), Error> {
    let field = (1 << width) - 1;
    let value = ((read(offset) >> shift) & field) * r::MAC_CLOCK_MHZ / old_clock;
    if value > field {
        return Err(Error::Timing);
    }
    change(offset, field << shift, value << shift);
    Ok(())
}
fn address(offset: u32, bytes: [u8; 6]) {
    write(offset, u32::from_le_bytes(bytes[..4].try_into().unwrap()));
    write(offset + 4, u16::from_le_bytes([bytes[4], bytes[5]]) as u32);
}
pub fn diagnostics(visit: impl FnMut(&str, u32)) {
    let mut visit = visit;
    for (name, a) in [
        ("version1", r::VERSION1),
        ("version2", r::VERSION2),
        ("state", r::STATE),
        ("macctl", r::CONTROL),
        ("reset", r::SOFT_RESET),
        ("rxmask", r::RX_FILTER),
        ("timing1", r::TIMING_CLOCK),
        ("general", r::GENERAL_STATUS),
        ("txrx", r::TX_RX_STATUS),
        ("dma1", r::DMA_STATUS),
        ("dma2", r::DMA_STATUS2),
        ("VOhead", r::VO_HEAD),
        ("RHDcurrent", r::RX_HEADER_CURRENT),
        ("PBDcurrent", r::RX_PAYLOAD_CURRENT),
        ("RF_fsm1", r::RF_FSM1_RAW),
    ] {
        visit(name, read(a));
    }
}

// mm_sec_machwkey_wr, ordinary CCMP suite 2: CSWTCH.112[2]=0,
// CSWTCH.113[2]=3. The key windows are shared by AP and group installs.
// The caller serializes this operation with TX DMA; never log key words.
pub(crate) fn key_slot(slot: CcmpKey, addr: [u8; 6], tk: Option<&[u8; 16]>) -> Result<(), Error> {
    if read(r::KEY_CONTROL) & r::KEY_WRITE != 0 {
        return Err(Error::KeyBusy);
    }
    address(r::KEY_ADDR, addr);
    if addr == [255; 6] {
        write(r::KEY_ADDR_HIGH, u32::MAX)
    }
    let zero = [0; 16];
    for (i, w) in tk.unwrap_or(&zero).as_chunks::<4>().0.iter().enumerate() {
        write(r::KEY_WORD0 + i as u32 * 4, u32::from_le_bytes(*w));
    }
    fence();
    write(
        r::KEY_CONTROL,
        r::KEY_WRITE
            | ((slot.slot() as u32) << r::KEY_INDEX_SHIFT)
            | if tk.is_some() { r::KEY_CCMP } else { 0 },
    );
    KEY_WAIT
        .wait(|| read(r::KEY_CONTROL) & r::KEY_WRITE == 0)
        .map_err(Error::KeyTimeout)
}
