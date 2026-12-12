//! The reviewed BL606P PHY/RF archive, with no MAC stack dependency.
use crate::mmio::{change, read, write};

extern "C" {
    fn rf_init(xtal_hz: u32);
    fn phy_init(config: *const u32);
    fn phy_set_channel(band: u8, width: u8, primary: u16, center: u16, center2: u16, index: u8);
    fn phy_get_rf_gain_capab(max: *mut i8, min: *mut i8);
    fn rf_pri_get_txgain_min() -> i32;
    fn rf_pri_get_txgain_max() -> i32;
    fn trpc_get_rf_min_power() -> i8;
    fn trpc_get_rf_max_power() -> i8;
    fn trpc_get_default_power_idx(family: u8, rate: u8) -> u8;
    fn trpc_get_power_idx(family: u8, rate: u8, power: i8) -> u8;
    static trpc_env: [i8; 8];
}

/// RF owner. The binary can poll internally. The caller supplies a hardware
/// deadline/trap and diagnostic ABI while executing calibration, init or tune.
pub struct Phy {
    _owned: (),
}
impl Phy {
    /// Exclusive radio, matching archive, supported board crystal, and
    /// enabled WLAN domains required. Execute before the MAC soft reset.
    pub unsafe fn calibrate(crystal_hz: u32) -> Self {
        rf_init(crystal_hz);
        Self { _owned: () }
    }
    /// Apply the post-calibration reset controls before MAC initialization.
    pub fn prepare_mac(&mut self) {
        change(0x24b0_0400, 0, 1);
        write(0x24900068, 0x8000000c);
        change(0x249000e0, 0, 0x1ff00);
    }
    /// Run after MAC reset/initialization. See calibration deadline contract.
    pub unsafe fn initialize(&mut self) {
        let config = [0u32; 16];
        phy_init(config.as_ptr());
    }
    /// Tune on an idle MAC with no in-flight frame. Board policy must restrict
    /// channels to those permitted at its location. 20 MHz, 2.4 GHz channels 1–13.
    pub unsafe fn tune(&mut self, channel: u8) -> Result<(), &'static str> {
        let mhz = channel_mhz(channel).ok_or("unsupported WLAN channel")?;
        phy_set_channel(0, 0, mhz, mhz, 0, 0);
        Ok(())
    }
    pub fn channel_frequency(&self) -> u16 {
        (read(0x20001264) & 0xfff) as u16
    }
    pub fn synth_raw(&self) -> u32 {
        read(0x20001268)
    }
    /// Raw LO-ready candidate. Settling latency is not calibrated.
    pub fn lo_ready_candidate(&self) -> bool {
        read(0x20001268) & (1 << 16) != 0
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
    pub fn calibrated_power(
        &self,
        rate: LegacyRate,
        cap: i8,
    ) -> Result<(PowerIndex, i8), &'static str> {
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
                _ => return Err("unknown calibrated power index"),
            };
            let allowed = dbm
                .min(cap)
                .min(trpc_get_rf_max_power())
                .min(core::ptr::read_volatile(
                    core::ptr::addr_of!(trpc_env).cast::<i8>().add(2),
                ))
                .min(i8::try_from(rf_pri_get_txgain_max()).map_err(|_| "RF maximum")?);
            if allowed < trpc_get_rf_min_power() || i32::from(allowed) < rf_pri_get_txgain_min() {
                return Err("power below RF range");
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
            busy_raw: read(0x24b00220),
            agc_timeout_raw: read(0x24c0b3bc),
            agc_interrupt_raw: read(0x24c0b414),
            cca_delay_raw: read(0x24b000fc),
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
#[derive(Clone, Copy, Debug)]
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
#[derive(Clone, Copy, Debug)]
pub struct PowerIndex(pub(crate) u8);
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
