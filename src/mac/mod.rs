//! Native single-owner 802.11 MAC and bounded DMA.
use crate::{
    mmio::{change, fence, read, write, GLB},
    security::CcmpKey,
    time::poll,
};
pub(crate) const C: u32 = 0x24b0_0000;
pub(crate) const P: u32 = 0x24b0_8000;
mod engine;
pub use engine::{Ack, DmaArena, Engine, RxMeta, TxCompletion, TxProfile};

#[derive(Copy, Clone, Debug)]
pub struct ReceiveFilter(u32);
impl ReceiveFilter {
    pub const DIRECT: Self = Self(0x01000080);
    pub const INFRASTRUCTURE_AND_DIRECT: Self = Self(0x05008488);
    /// Only use a verified receive-mask encoding for the running MAC version.
    pub const unsafe fn from_bits(raw: u32) -> Self {
        Self(raw)
    }
    pub const fn bits(self) -> u32 {
        self.0
    }
}

pub struct Mac {
    _exclusive: core::marker::PhantomData<*mut ()>,
}
impl Mac {
    /// Sole MAC owner, with the WLAN domain reset complete, clocks on and no
    /// DMA active. Caller owns timer, trap and any other core sharing WLAN.
    pub unsafe fn claim_after_reset() -> Self {
        Self {
            _exclusive: core::marker::PhantomData,
        }
    }
    pub fn transition(&mut self, request: u32) -> Result<u32, &'static str> {
        if !matches!(request, 0 | 3) {
            return Err("unsupported MAC state");
        }
        let before = crate::time::low();
        write(C + 0x38, request << 4);
        fence();
        if !poll(250_000, || read(C + 0x38) & 15 == request) {
            return Err("MAC state timeout");
        }
        Ok(crate::time::low().wrapping_sub(before))
    }
    // hal_machw_init in archive instruction order. Preserve reset-derived delays.
    pub fn initialize(&mut self, timing_readback: impl FnOnce(u32)) -> Result<u32, &'static str> {
        write(P + 0x50, 1);
        if !poll(250_000, || read(P + 0x50) == 0) {
            return Err("soft reset timeout");
        }
        write(C + 0x404, 0x24f637);
        change(C + 0x400, 0, 1);
        change(C + 0x400, 1, 0);
        write(C + 0x400, 0x68);
        change(C + 0x400, 0, 1);
        change(C + 0x400, 0x20, 0);
        write(0x24920004, 0x5010001f);
        write(C + 0x410, 1);
        write(0x24920028, 10);
        let old_clock = read(C + 0xe4) & 255;
        timing_readback(old_clock);
        if old_clock == 0 {
            return Err("reset timing clock zero");
        }
        change(C + 0xe4, 255, 40);
        scale(0xe4, 8, 10, old_clock)?;
        change(C + 0xe4, 0x0ffc0000, 0x02200000);
        scale(0xe8, 8, 16, old_clock)?;
        change(C + 0xec, 0x3ff00000, 0x02700000);
        scale(0xec, 10, 10, old_clock)?;
        change(C + 0xec, 0x3ff, 0xb4);
        change(C + 0xf0, 3, 2);
        for offset in [0xf4, 0xf8] {
            scale(offset, 8, 16, old_clock)?
        }
        for shift in [20, 10, 0] {
            scale(0x104, shift, 10, old_clock)?
        }
        write(P + 0x74, 0x8373f14c);
        change(C + 0x4c, 0x800, 0);
        if read(C + 0xd8) >> 24 < 12 {
            return Err("incompatible key RAM capacity");
        }
        write(C + 0xd8, 0x20c08);
        write(P + 0x80, 0x800a07c0);
        change(C + 0x4c, 0, 0x040007c0);
        change(C + 0x54, 0, 0x10000);
        write(C + 0x60, 0x7fffffde);
        write(C + 0x114, 0x5010a);
        write(C + 0x64, 0xff900064);
        write(C + 0x150, 4096);
        write(C + 0x224, 0);
        write(C + 0xa0, 0x2020);
        change(C + 0x4c, 0, 1 << 12);
        change(C + 0x4c, 0, 1 << 13);
        write(C + 0x510, 0x1c25);
        change(C + 0x310, 0, 0x80);
        let chains = (read(0x24c00000) >> 4) & 15;
        if !(1..=7).contains(&chains) {
            return Err("invalid modem TX chain count");
        }
        change(C + 0x9c, 7 << 26, chains << 26);
        change(C + 0x4c, 0, 1 << 25);
        Ok(chains)
    }
    pub fn identity(
        &mut self,
        local: [u8; 6],
        bssid: [u8; 6],
        filter: ReceiveFilter,
    ) -> Result<(), &'static str> {
        if self.state() & 15 != 0 {
            return Err("identity requires idle MAC");
        }
        // Match the mm_hw_info_set mode transition, then select just data to our RA.
        change(C + 0x4c, 2, 1);
        write(C + 0x1c, 0x100);
        write(P + 0xa4, 0);
        write(P + 0xa8, 0);
        address(0x10, local);
        address(0x20, bssid);
        change(C + 0x4c, 0x700, 0);
        write(C + 0x60, filter.bits());
        fence();
        Ok(())
    }

    pub fn state(&self) -> u32 {
        read(C + 0x38)
    }
    pub fn versions(&self) -> [u32; 3] {
        [read(C + 4), read(C + 8), read(0x24c00000)]
    }
}

/// Run only with no MAC/DMA owner, from XIP or OCRAM with a usable stack and
/// trap path. The reset can invalidate executable WRAM. The Phase 3 board's
/// XIP restore corridor is specific to its compressed image.
pub unsafe fn reset_domains() {
    change(GLB + 0x588, 0, 1 << 4);
    change(GLB + 0x580, 0, 0xe0);
    change(GLB + 0x3b0, 15, 1);
    for level in [0, 16, 0] {
        change(GLB + 0x540, 16, level);
        fence();
        let _ = read(GLB + 0x540);
        core::arch::asm!("nop", "nop", "nop", "nop");
    }
    change(GLB + 0x60c, 255, 0);
    fence();
}

/// Read-only diagnostic getters, after WLAN clock setup. No key RAM exposed.
pub mod observe {
    use super::{read, C, P};
    pub fn configuration() -> [u32; 6] {
        [
            read(C + 0x10),
            read(C + 0x14),
            read(C + 0x20),
            read(C + 0x24),
            read(C + 0x60),
            read(C + 0x4c) & 0x703,
        ]
    }
    pub fn cca_busy_raw() -> u32 {
        read(C + 0x220)
    }
    pub fn nav_candidate() -> u32 {
        read(C + 0x514) & 0x03ff_ffff
    }
    pub fn cw_candidate() -> u32 {
        (read(C + 0x518) >> 12) & 15
    }
    pub fn tsf_low() -> u32 {
        read(P + 0xa4)
    }
    pub fn sifs() -> [u32; 2] {
        [read(C + 0xf4), read(C + 0xf8)]
    }
    pub fn contention() -> [u32; 4] {
        [
            read(C + 0x20c),
            read(C + 0x224),
            read(C + 0xfc),
            read(C + 0xe8),
        ]
    }
}
fn scale(offset: u32, shift: u32, width: u32, old_clock: u32) -> Result<(), &'static str> {
    let field = (1 << width) - 1;
    let value = ((read(C + offset) >> shift) & field) * 40 / old_clock;
    if value > field {
        return Err("scaled timing overflows field");
    }
    change(C + offset, field << shift, value << shift);
    Ok(())
}
fn address(offset: u32, bytes: [u8; 6]) {
    write(
        C + offset,
        u32::from_le_bytes(bytes[..4].try_into().unwrap()),
    );
    write(
        C + offset + 4,
        u16::from_le_bytes([bytes[4], bytes[5]]) as u32,
    );
}
pub fn diagnostics(visit: impl FnMut(&str, u32)) {
    let mut visit = visit;
    for (name, a) in [
        ("version1", C + 4),
        ("version2", C + 8),
        ("state", C + 0x38),
        ("macctl", C + 0x4c),
        ("reset", P + 0x50),
        ("rxmask", C + 0x60),
        ("timing1", C + 0xe4),
        ("general", P + 0x6c),
        ("txrx", P + 0x78),
        ("dma1", P + 0x188),
        ("dma2", P + 0x18c),
        ("VOhead", P + 0x1a8),
        ("RHDcurrent", P + 0x548),
        ("PBDcurrent", P + 0x54c),
        ("RF_fsm1", 0x20001268),
    ] {
        visit(name, read(a));
    }
}

// mm_sec_machwkey_wr, ordinary CCMP suite 2: CSWTCH.112[2]=0,
// CSWTCH.113[2]=3. The key windows are shared by AP and group installs.
// The caller serializes this operation with TX DMA; never log key words.
pub(crate) fn key_slot(
    slot: CcmpKey,
    addr: [u8; 6],
    tk: Option<&[u8; 16]>,
) -> Result<(), &'static str> {
    address(0xbc, addr);
    if addr == [255; 6] {
        write(C + 0xc0, u32::MAX)
    }
    let zero = [0; 16];
    for (i, w) in tk.unwrap_or(&zero).chunks_exact(4).enumerate() {
        write(
            C + 0xac + i as u32 * 4,
            u32::from_le_bytes(w.try_into().unwrap()),
        );
    }
    fence();
    write(
        C + 0xc4,
        0x4000_0000 | ((slot.slot() as u32) << 16) | if tk.is_some() { 3 << 8 } else { 0 },
    );
    if !poll(50_000, || read(C + 0xc4) & (1 << 30) == 0) {
        return Err("key RAM write timeout");
    }
    Ok(())
}
