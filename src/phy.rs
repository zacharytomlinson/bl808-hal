//! The reviewed BL606P PHY/RF archive, with no MAC stack dependency.
use crate::mmio::{change, read, write};

#[path = "phy/archive.rs"]
mod archive;
use archive::*;

const MAC_COEX_CONTROL: u32 = 0x24b0_0400;
const MAC_COEX_PREPARE_BIT: u32 = 1;
const POST_CAL_CONTROL_RAW: u32 = 0x2490_0068;
const POST_CAL_CONTROL_WORD: u32 = 0x8000_000c;
const POST_CAL_ENABLE_RAW: u32 = 0x2490_00e0;
const POST_CAL_ENABLE_BITS: u32 = 0x1_ff00;
const CHANNEL_FREQUENCY: u32 = 0x2000_1264;
const CHANNEL_MHZ_MASK: u32 = 0xfff;
const RF_FSM1_RAW: u32 = 0x2000_1268;
const LO_READY_CANDIDATE: u32 = 1 << 16;
const AGC_CCA_TIMEOUT_RAW: u32 = 0x24c0_b3bc;
const AGC_INTERRUPT_RAW: u32 = 0x24c0_b414;
const TRPC_REGULATORY_MAX_OFFSET: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    UnsupportedChannel,
    ChannelReadback,
    NotInitialized,
    NotTuned,
    ConfigurationEpochExhausted,
    UnknownPowerIndex,
    GainTableRange,
    PowerBelowRange,
}

/// RF owner. The binary can poll internally. The caller supplies a hardware
/// deadline/trap and diagnostic ABI while executing calibration, init or tune.
pub struct Phy {
    generation: u32,
    initialized: bool,
    tuned: bool,
    _local: core::marker::PhantomData<*mut ()>,
}
impl Phy {
    /// Start the qualified boot sequence using the board crystal rate.
    ///
    /// # Safety
    /// Own the entire M0 WLAN/PHY block and the exact archive ABI. Enable its
    /// clock domains after reset. No old Phy, Engine or calibrated policy may
    /// survive this reset. Guard the synchronous vendor call with a timer and
    /// a trap path that will not return on timeout.
    pub unsafe fn calibrate(crystal_hz: u32) -> Self {
        rf_init(crystal_hz);
        Self {
            generation: 0,
            initialized: false,
            tuned: false,
            _local: core::marker::PhantomData,
        }
    }
    /// Apply the observed post-calibration MAC prerequisites.
    ///
    /// # Safety
    /// Use only after calibration and before MAC initialization, with no
    /// active queues or other owner of the WLAN/coexistence registers.
    pub unsafe fn prepare_mac(&mut self) {
        change(MAC_COEX_CONTROL, 0, MAC_COEX_PREPARE_BIT);
        write(POST_CAL_CONTROL_RAW, POST_CAL_CONTROL_WORD);
        change(POST_CAL_ENABLE_RAW, 0, POST_CAL_ENABLE_BITS);
    }
    /// Initialize the PHY after MAC reset/initialization.
    ///
    /// # Safety
    /// Keep the MAC idle and its DMA quiescent, with exclusive PHY access.
    /// Use the same hardware deadline/trap contract as in `calibrate`.
    pub unsafe fn initialize(&mut self) -> Result<(), Error> {
        self.invalidate_channel()?;
        let config = [0u32; 16];
        phy_init(config.as_ptr());
        self.initialized = true;
        Ok(())
    }
    /// Tune to a supported 20 MHz, 2.4 GHz channel.
    ///
    /// # Safety
    /// The MAC must be idle, with no TX in flight, and the board must have
    /// approved the channel. Quiesce other radio/clock users and use the
    /// calibration deadline and trap contract.
    pub unsafe fn tune(&mut self, channel: u8) -> Result<(), Error> {
        if !self.initialized {
            return Err(Error::NotInitialized);
        }
        let mhz = channel_mhz(channel).ok_or(Error::UnsupportedChannel)?;
        self.invalidate_channel()?;
        phy_set_channel(0, 0, mhz, mhz, 0, 0);
        if self.channel_frequency() != mhz {
            return Err(Error::ChannelReadback);
        }
        self.tuned = true;
        Ok(())
    }
    fn invalidate_channel(&mut self) -> Result<(), Error> {
        self.tuned = false;
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(Error::ConfigurationEpochExhausted)?;
        Ok(())
    }
    pub(crate) fn calibrated_generation(&self) -> Result<u32, Error> {
        if self.tuned {
            Ok(self.generation)
        } else {
            Err(Error::NotTuned)
        }
    }
    pub fn channel_frequency(&self) -> u16 {
        (read(CHANNEL_FREQUENCY) & CHANNEL_MHZ_MASK) as u16
    }
    pub fn synth_raw(&self) -> u32 {
        read(RF_FSM1_RAW)
    }
    /// Raw LO-ready candidate. Settling latency is not calibrated.
    pub fn lo_ready_candidate(&self) -> bool {
        read(RF_FSM1_RAW) & LO_READY_CANDIDATE != 0
    }

    pub fn power_limits(&self) -> PowerLimits {
        let (mut high, mut low) = (0, 0);
        unsafe {
            phy_get_rf_gain_capab(&mut high, &mut low);
            PowerLimits {
                phy: (low, high),
                trpc: (trpc_get_rf_min_power(), trpc_get_rf_max_power()),
                gain_table: (rf_pri_get_txgain_min(), rf_pri_get_txgain_max()),
            }
        }
    }

    /// Select the existing calibrated index, under the supplied conducted cap.
    pub fn calibrated_power(&self, rate: LegacyRate, cap: i8) -> Result<(PowerIndex, i8), Error> {
        self.calibrated_generation()?;
        let index = rate.index();
        let (family, rate) = if index < 4 {
            (0, index)
        } else {
            (1, index - 4)
        };
        unsafe {
            let original = trpc_get_default_power_idx(family, rate);
            let dbm = match original {
                0xe8 => 10,
                0xec => 11,
                0xf0 => 12,
                0xf4 => 13,
                x if (56..=100).contains(&x) && x % 4 == 0 => (x / 4) as i8,
                _ => return Err(Error::UnknownPowerIndex),
            };
            let allowed = dbm
                .min(cap)
                .min(trpc_get_rf_max_power())
                .min(core::ptr::read_volatile(
                    core::ptr::addr_of!(trpc_env)
                        .cast::<i8>()
                        .add(TRPC_REGULATORY_MAX_OFFSET),
                ))
                .min(i8::try_from(rf_pri_get_txgain_max()).map_err(|_| Error::GainTableRange)?);
            if allowed < trpc_get_rf_min_power() || i32::from(allowed) < rf_pri_get_txgain_min() {
                return Err(Error::PowerBelowRange);
            }
            Ok((
                PowerIndex(trpc_get_power_idx(family, rate, allowed)),
                allowed,
            ))
        }
    }
    /// Raw observations from the existing active receiver. CCA register
    /// interpretation and units require capture correlation. This sampling
    /// does not start an RF scan or change the current MAC state.
    pub fn carrier_sense(&self) -> CarrierSense {
        CarrierSense {
            busy_raw: crate::mac::observe::cca_busy_raw(),
            agc_timeout_raw: read(AGC_CCA_TIMEOUT_RAW),
            agc_interrupt_raw: read(AGC_INTERRUPT_RAW),
            cca_delay_raw: crate::mac::observe::cca_delay_raw(),
        }
    }
}
pub const fn channel_mhz(channel: u8) -> Option<u16> {
    if channel >= 1 && channel <= 13 {
        Some(2407 + 5 * channel as u16)
    } else {
        None
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyRate(u8);
impl LegacyRate {
    pub const DSSS_1_MBPS: Self = Self(0);
    pub const fn checked(index: u8) -> Option<Self> {
        if index <= 11 {
            Some(Self(index))
        } else {
            None
        }
    }
    pub const fn index(self) -> u8 {
        self.0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerIndex(u8);
impl PowerIndex {
    pub const fn bits(self) -> u8 {
        self.0
    }
}
#[derive(Clone, Copy, Debug)]
pub struct PowerLimits {
    pub phy: (i8, i8),
    pub trpc: (i8, i8),
    pub gain_table: (i32, i32),
}
#[derive(Clone, Copy, Debug)]
pub struct CarrierSense {
    pub busy_raw: u32,
    pub agc_timeout_raw: u32,
    pub agc_interrupt_raw: u32,
    pub cca_delay_raw: u32,
}
