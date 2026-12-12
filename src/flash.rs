//! Bank-0 JEDEC NOR command path. The current XIP command must send a command
//! on every access. The program/erase partition must not contain live XIP code.
use crate::{
    dma::{Address, OCRAM, WRAM},
    mmio::{fence, read, read8, write, write8},
    time,
};
use core::{
    arch::{asm, global_asm},
    ops::Range,
};
use embedded_storage::nor_flash::{
    ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

const SF: u32 = 0x2000_b000;
const BUF: u32 = 0x2000_b600;
const OWNER: u32 = (1 << 28) | (1 << 30);
const PAGE: usize = 256;
const SECTOR: u32 = 4096;

global_asm!(
    ".pushsection .bl808.flash.ram.vector, \"ax\", @progbits",
    ".balign 64",
    ".global bl808_flash_trap",
    "bl808_flash_trap:",
    "csrci mstatus, 8",
    "1: wfi",
    "j 1b",
    ".popsection",
);
extern "C" {
    fn bl808_flash_trap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    OutOfBounds,
    Alignment,
    Profile,
    WrongJedec,
    WriteEnable,
    Verify,
    RamCode,
}
impl NorFlashError for Error {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            Self::OutOfBounds => NorFlashErrorKind::OutOfBounds,
            Self::Alignment => NorFlashErrorKind::NotAligned,
            _ => NorFlashErrorKind::Other,
        }
    }
}

/// Board-provided profile for a 3-byte-address, 4 KiB-sector, 256-byte-page
/// SPI NOR accepting JEDEC 03/05/06/02/20/9F. Independent of the board layout.
#[derive(Clone, Copy)]
pub struct Geometry {
    pub jedec: [u8; 3],
    pub capacity: u32,
}

/// One writable partition. Offsets from the trait caller are partition-relative.
pub struct Flash {
    base: u32,
    capacity: u32,
    hz: u32,
}

impl Flash {
    /// The board owns the device, SF controller, cache visibility and all
    /// bus masters. Supply a non-executing partition, bank 0, SPI (no QPI),
    /// 3-byte address mode, no continuous read, and the live MTIME frequency.
    /// The standard SPI commands must be unaffected by any configured XIP
    /// burst wrap. Quiesce all other XIP users, including D0, during operations.
    /// The boot code must have relocated the .bl808.flash.ram code and vector
    /// into the reserved SRAM range and synchronized instruction fetch.
    pub unsafe fn claim(
        geometry: Geometry,
        partition: Range<u32>,
        ram: Range<usize>,
        mtime_hz: u32,
    ) -> Result<Self, Error> {
        if partition.start >= partition.end
            || partition.end > geometry.capacity
            || geometry.capacity > (1 << 24)
            || mtime_hz == 0
            || mtime_hz > 100_000_000
        {
            return Err(Error::OutOfBounds);
        }
        if partition.start % SECTOR != 0 || partition.end % SECTOR != 0 {
            return Err(Error::Alignment);
        }
        if Address::checked(transaction as *const () as usize, 2, 2, ram.clone()).is_err()
            || Address::checked(bl808_flash_trap as *const () as usize, 4, 64, ram).is_err()
        {
            return Err(Error::RamCode);
        }
        // AHB-read enabled and owning bank 0. Check that the XIP descriptor
        // sends command and address and is not in QPI or encrypted mode.
        let xip = read(SF + 0x14);
        if read(SF + 4) & OWNER != OWNER
            || xip & 0x8c00_0000 != 0x0c00_0000
            || read(SF + 0x28) & 1 != 0
            || read(SF + 0x70) & 0xf000_0030 != 0
            || read(SF + 0xc4) & 0x3000_0000 == 0x3000_0000
        {
            return Err(Error::Profile);
        }
        let this = Self {
            base: partition.start,
            capacity: partition.end - partition.start,
            hz: mtime_hz,
        };
        let mut id = [0; 3];
        this.stage(0x9f, 0, &mut id)?;
        if id != geometry.jedec {
            return Err(Error::WrongJedec);
        }
        Ok(this)
    }

    fn range(&self, at: u32, len: usize) -> Result<u32, Error> {
        let len = u32::try_from(len).map_err(|_| Error::OutOfBounds)?;
        if at > self.capacity || len > self.capacity - at {
            return Err(Error::OutOfBounds);
        }
        Ok(self.base + at)
    }

    fn stage(&self, cmd: u8, addr: u32, buffer: &mut [u8]) -> Result<(), Error> {
        // Only CPU SRAM, no XIP or PSRAM buffers while detached.
        if !buffer.is_empty()
            && Address::checked(buffer.as_ptr() as usize, buffer.len(), 1, OCRAM).is_err()
            && Address::checked(buffer.as_ptr() as usize, buffer.len(), 1, WRAM).is_err()
        {
            return Err(Error::RamCode);
        }
        let masked = crate::interrupt::mask();
        let accepted =
            unsafe { transaction(cmd, addr, buffer.as_mut_ptr(), buffer.len(), self.hz) };
        crate::interrupt::restore(masked);
        if accepted {
            Ok(())
        } else {
            Err(Error::WriteEnable)
        }
    }
}
impl ErrorType for Flash {
    type Error = Error;
}
impl ReadNorFlash for Flash {
    const READ_SIZE: usize = 1;
    fn capacity(&self) -> usize {
        self.capacity as usize
    }
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Error> {
        let mut addr = self.range(offset, bytes.len())?;
        let mut storage = [0; PAGE];
        for chunk in bytes.chunks_mut(PAGE) {
            let data = &mut storage[..chunk.len()];
            self.stage(0x03, addr, data)?;
            chunk.copy_from_slice(data);
            addr += chunk.len() as u32;
        }
        Ok(())
    }
}
impl NorFlash for Flash {
    const WRITE_SIZE: usize = 1;
    const ERASE_SIZE: usize = SECTOR as usize;
    fn write(&mut self, offset: u32, mut bytes: &[u8]) -> Result<(), Error> {
        let mut addr = self.range(offset, bytes.len())?;
        let mut storage = [0; PAGE];
        while !bytes.is_empty() {
            let len = (PAGE - addr as usize % PAGE).min(bytes.len());
            let work = &mut storage[..len];
            let (page, rest) = bytes.split_at(len);
            work.copy_from_slice(page);
            self.stage(0x02, addr, work)?;
            self.stage(0x03, addr, work)?;
            if work != page {
                return Err(Error::Verify);
            }
            bytes = rest;
            addr += len as u32;
        }
        Ok(())
    }
    fn erase(&mut self, from: u32, to: u32) -> Result<(), Error> {
        let len = to.checked_sub(from).ok_or(Error::OutOfBounds)?;
        let mut addr = self.range(from, len as usize)?;
        if from % SECTOR != 0 || to % SECTOR != 0 {
            return Err(Error::Alignment);
        }
        let end = addr + len;
        let mut data = [0; PAGE];
        while addr < end {
            self.stage(0x20, addr, &mut [])?;
            for offset in (0..SECTOR).step_by(PAGE) {
                self.stage(0x03, addr + offset, &mut data)?;
                if data.iter().any(|&byte| byte != 0xff) {
                    return Err(Error::Verify);
                }
            }
            addr += SECTOR;
        }
        Ok(())
    }
}

#[inline(always)]
fn command(word: u32, address: bool, transmit: bool, len: usize) {
    // SF_Ctrl_SendCmd, IF1 single-lane. The opcode is in bits 31:24.
    wait_controller();
    let control = (1 << 27)
        | if address { (1 << 26) | (2 << 17) } else { 0 }
        | if len != 0 {
            (1 << 24) | ((len as u32 - 1) << 2)
        } else {
            0
        }
        | (u32::from(transmit) << 23);
    write(SF + 8, control);
    write(SF + 0xc, word);
    write(SF + 0x10, 0);
    fence();
    write(SF + 8, control | 2);
    fence();
    wait_controller();
}
#[inline(always)]
fn wait_controller() {
    for _ in 0..500_000 {
        if read(SF + 8) & 1 == 0 {
            return;
        }
    }
    park_in_ram();
}
#[inline(always)]
fn park_in_ram() -> ! {
    // A stuck controller or flash still busy can never return to XIP code.
    // A board may arrange independent watchdog recovery before the call.
    loop {
        unsafe {
            asm!("wfi", options(nostack));
        }
    }
}
#[inline(never)]
#[link_section = ".bl808.flash.ram"]
unsafe fn transaction(cmd: u8, addr: u32, data: *mut u8, len: usize, hz: u32) -> bool {
    // All code on the detached path, including the exception vector and
    // failure loop, is executable SRAM. No implicit flash data or messages.
    let old_vec: u32;
    asm!("csrrw {old}, mtvec, {new}", old=out(reg) old_vec,
         new=in(reg) bl808_flash_trap as *const () as u32 | 3, options(nostack));
    let saved = read(SF + 4);
    wait_controller();
    write(SF + 4, saved & !OWNER);
    fence();
    let writing = cmd == 0x02 || cmd == 0x20;
    let mut accepted = true;
    if writing {
        command(0x0600_0000, false, false, 0);
        command(0x0500_0000, false, false, 1);
        accepted = read8(BUF) & 3 == 2;
    }
    if accepted {
        if cmd == 0x02 {
            for i in 0..len {
                write8(BUF + i as u32, core::ptr::read_volatile(data.add(i)));
            }
        }
        command((u32::from(cmd) << 24) | addr, cmd != 0x9f, cmd == 0x02, len);
        if writing {
            let begin = read(time::COUNTER);
            let limit = if cmd == 0x20 { hz * 2 } else { hz / 20 };
            let mut finished = false;
            for _ in 0..2_000_000 {
                command(0x0500_0000, false, false, 1);
                if read8(BUF) & 1 == 0 {
                    finished = true;
                    break;
                }
                if read(time::COUNTER).wrapping_sub(begin) >= limit {
                    break;
                }
            }
            if !finished {
                park_in_ram();
            }
        } else {
            for i in 0..len {
                core::ptr::write_volatile(data.add(i), read8(BUF + i as u32));
            }
        }
    }
    write(SF + 4, saved);
    fence();
    asm!("fence.i", "csrw mtvec, {saved}", saved=in(reg) old_vec, options(nostack));
    accepted
}
