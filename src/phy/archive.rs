//! ABI of the pinned libbl606p_phyrf.a, with the Phase 3 import signatures.
extern "C" {
    pub(super) fn rf_init(xtal_hz: u32);
    pub(super) fn phy_init(config: *const u32);
    pub(super) fn phy_set_channel(
        band: u8,
        width: u8,
        primary: u16,
        center: u16,
        center2: u16,
        index: u8,
    );
    pub(super) fn phy_get_rf_gain_capab(max: *mut i8, min: *mut i8);
    pub(super) fn rf_pri_get_txgain_min() -> i32;
    pub(super) fn rf_pri_get_txgain_max() -> i32;
    pub(super) fn trpc_get_rf_min_power() -> i8;
    pub(super) fn trpc_get_rf_max_power() -> i8;
    pub(super) fn trpc_get_default_power_idx(family: u8, rate: u8) -> u8;
    pub(super) fn trpc_get_power_idx(family: u8, rate: u8, power: i8) -> u8;
    pub(super) static trpc_env: [i8; 8];
}
