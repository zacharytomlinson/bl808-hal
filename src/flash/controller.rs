//! Command-mode SF controller and the RAM-only XIP handoff.
use super::Error;
use crate::{
    dma::Address,
    mmio::{fence, read, read8, write, write8},
    time,
};
use core::{
    arch::{asm, global_asm},
    ops::Range,
};

// E907 SDK sf_ctrl_reg.h and SF_Ctrl_SendCmd, bank 0 SAHB command path.
const SF: u32 = 0x2000_b000;
const BUF: u32 = 0x2000_b600;
const INTERFACE_CONTROL: u32 = SF + 4;
const SAHB_CONTROL: u32 = SF + 8;
const SAHB_CMD0: u32 = SF + 0xc;
const SAHB_CMD1: u32 = SF + 0x10;
const XIP_COMMAND: u32 = SF + 0x14;
const AES_CONTROL: u32 = SF + 0x28;
const PAD_AND_BANK_CONTROL: u32 = SF + 0x70;
const IF2_CONTROL: u32 = SF + 0xc4;
const OWNER: u32 = (1 << 28) | (1 << 30);
const QPI_MODE: u32 = 1 << 31;
const AES_ENABLE: u32 = 1;
const INCOMPATIBLE_PAD_BANK_MASK: u32 = 0xf000_0030;
const IF2_SAHB_OWNER_AND_ENABLE: u32 = 0x3000_0000;
const CMD_ENABLE: u32 = 1 << 27;
const ADR_ENABLE: u32 = 1 << 26;
const THREE_ADDRESS_BYTES: u32 = 2 << 17;
const DATA_ENABLE: u32 = 1 << 24;
const DATA_COUNT_SHIFT: u32 = 2;
const DATA_WRITE_SHIFT: u32 = 23;
const OPCODE_SHIFT: u32 = 24;
const TRIGGER: u32 = 2;
const CONTROLLER_BUSY: u32 = 1;
const TVEC_CLIC_MODE: u32 = 3;
const VECTOR_ALIGN: usize = 64;

// JEDEC opcodes and status bits for the qualified board profile.
const WRITE_ENABLE_WORD: u32 = 0x06 << OPCODE_SHIFT;
const READ_STATUS_WORD: u32 = 0x05 << OPCODE_SHIFT;
const STATUS_BUSY: u8 = 1;
const STATUS_WEL: u8 = 2;
const CONTROLLER_MAX_CHECKS: u32 = 500_000;
const WIP_MAX_CHECKS: u32 = 2_000_000;
const PROGRAM_TIMEOUT_US: u32 = 50_000;
const ERASE_TIMEOUT_US: u32 = 2_000_000;

#[derive(Clone, Copy, Eq, PartialEq)]
#[repr(u8)]
pub(super) enum Command {
    Read = 0x03,
    Program = 0x02,
    Erase = 0x20,
    ReadId = 0x9f,
}

pub(super) fn check_ram(ram: Range<usize>) -> Result<(), Error> {
    if Address::checked(transaction as *const () as usize, 2, 2, ram.clone()).is_err()
        || Address::checked(bl808_flash_trap as *const () as usize, 4, VECTOR_ALIGN, ram).is_err()
    {
        return Err(Error::RamCode);
    }
    Ok(())
}

pub(super) fn check_profile() -> Result<(), Error> {
    let xip = read(XIP_COMMAND);
    if read(INTERFACE_CONTROL) & OWNER != OWNER
        || xip & (QPI_MODE | CMD_ENABLE | ADR_ENABLE) != CMD_ENABLE | ADR_ENABLE
        || read(AES_CONTROL) & AES_ENABLE != 0
        || read(PAD_AND_BANK_CONTROL) & INCOMPATIBLE_PAD_BANK_MASK != 0
        || read(IF2_CONTROL) & IF2_SAHB_OWNER_AND_ENABLE == IF2_SAHB_OWNER_AND_ENABLE
    {
        return Err(Error::Profile);
    }
    Ok(())
}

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

#[inline(always)]
fn command(word: u32, address: bool, transmit: bool, len: usize) {
    // SF_Ctrl_SendCmd, IF1 single-lane. The opcode is in bits 31:24.
    wait_controller();
    let control = CMD_ENABLE
        | if address {
            ADR_ENABLE | THREE_ADDRESS_BYTES
        } else {
            0
        }
        | if len != 0 {
            DATA_ENABLE | ((len as u32 - 1) << DATA_COUNT_SHIFT)
        } else {
            0
        }
        | (u32::from(transmit) << DATA_WRITE_SHIFT);
    write(SAHB_CONTROL, control);
    write(SAHB_CMD0, word);
    write(SAHB_CMD1, 0);
    fence();
    write(SAHB_CONTROL, control | TRIGGER);
    fence();
    wait_controller();
}
#[inline(always)]
fn wait_controller() {
    for _ in 0..CONTROLLER_MAX_CHECKS {
        if read(SAHB_CONTROL) & CONTROLLER_BUSY == 0 {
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
pub(super) unsafe fn transaction(cmd: Command, addr: u32, data: *mut u8, len: usize) -> bool {
    // All code on the detached path, including the exception vector and
    // failure loop, is executable SRAM. No implicit flash data or messages.
    let old_vec: u32;
    asm!("csrrw {old}, mtvec, {new}", old=out(reg) old_vec,
         new=in(reg) bl808_flash_trap as *const () as u32 | TVEC_CLIC_MODE, options(nostack));
    let saved = read(INTERFACE_CONTROL);
    wait_controller();
    write(INTERFACE_CONTROL, saved & !OWNER);
    fence();
    let writing = cmd == Command::Program || cmd == Command::Erase;
    let mut accepted = true;
    if writing {
        command(WRITE_ENABLE_WORD, false, false, 0);
        command(READ_STATUS_WORD, false, false, 1);
        accepted = read8(BUF) & (STATUS_BUSY | STATUS_WEL) == STATUS_WEL;
    }
    if accepted {
        if cmd == Command::Program {
            for i in 0..len {
                write8(BUF + i as u32, core::ptr::read_volatile(data.add(i)));
            }
        }
        command(
            ((cmd as u32) << OPCODE_SHIFT) | addr,
            cmd != Command::ReadId,
            cmd == Command::Program,
            len,
        );
        if writing {
            let begin = read(time::COUNTER);
            let limit = if cmd == Command::Erase {
                ERASE_TIMEOUT_US
            } else {
                PROGRAM_TIMEOUT_US
            };
            let mut finished = false;
            for _ in 0..WIP_MAX_CHECKS {
                command(READ_STATUS_WORD, false, false, 1);
                if read8(BUF) & STATUS_BUSY == 0 {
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
    write(INTERFACE_CONTROL, saved);
    fence();
    asm!("fence.i", "csrw mtvec, {saved}", saved=in(reg) old_vec, options(nostack));
    accepted
}
