//! Bank-0 JEDEC NOR command path. The current XIP command must send a command
//! on every access. The program/erase partition must not contain live XIP code.
use crate::{
    dma::{Address, OCRAM, WRAM},
    interrupt,
};
use core::ops::Range;
use embedded_storage::nor_flash::{
    ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

mod controller;
use controller::Command;

const PAGE: usize = 256;
const SECTOR: u32 = 4096;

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
    _local: core::marker::PhantomData<*mut ()>,
}

impl Flash {
    /// Claim a partition using the known ROM XIP profile.
    ///
    /// # Safety
    /// The board owns the device, SF controller, cache visibility and all
    /// bus masters. Supply a non-executing partition, bank 0, SPI (no QPI),
    /// 3-byte address mode, no continuous read, and an active 1 MHz MTIME.
    /// The standard SPI commands must be unaffected by any configured XIP
    /// burst wrap. Quiesce all other XIP users, including D0, during operations.
    /// The boot code must have relocated the .bl808.flash.ram code and vector
    /// into the reserved SRAM range and synchronized instruction fetch.
    pub unsafe fn claim(
        geometry: Geometry,
        partition: Range<u32>,
        ram: Range<usize>,
    ) -> Result<Self, Error> {
        if partition.start >= partition.end
            || partition.end > geometry.capacity
            || geometry.capacity > (1 << 24)
        {
            return Err(Error::OutOfBounds);
        }
        if !partition.start.is_multiple_of(SECTOR) || !partition.end.is_multiple_of(SECTOR) {
            return Err(Error::Alignment);
        }
        controller::check_ram(ram)?;
        controller::check_profile()?;
        let this = Self {
            base: partition.start,
            capacity: partition.end - partition.start,
            _local: core::marker::PhantomData,
        };
        let mut id = [0; 3];
        this.stage(Command::ReadId, 0, &mut id)?;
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

    fn stage(&self, cmd: Command, addr: u32, buffer: &mut [u8]) -> Result<(), Error> {
        // Only CPU SRAM, no XIP or PSRAM buffers while detached.
        if !buffer.is_empty()
            && Address::checked(buffer.as_ptr() as usize, buffer.len(), 1, OCRAM).is_err()
            && Address::checked(buffer.as_ptr() as usize, buffer.len(), 1, WRAM).is_err()
        {
            return Err(Error::RamCode);
        }
        let accepted = interrupt::masked(|| unsafe {
            controller::transaction(cmd, addr, buffer.as_mut_ptr(), buffer.len())
        });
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
            self.stage(Command::Read, addr, data)?;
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
            self.stage(Command::Program, addr, work)?;
            self.stage(Command::Read, addr, work)?;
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
        if !from.is_multiple_of(SECTOR) || !to.is_multiple_of(SECTOR) {
            return Err(Error::Alignment);
        }
        let end = addr + len;
        let mut data = [0; PAGE];
        while addr < end {
            self.stage(Command::Erase, addr, &mut [])?;
            for offset in (0..SECTOR).step_by(PAGE) {
                self.stage(Command::Read, addr + offset, &mut data)?;
                if data.iter().any(|&byte| byte != 0xff) {
                    return Err(Error::Verify);
                }
            }
            addr += SECTOR;
        }
        Ok(())
    }
}
