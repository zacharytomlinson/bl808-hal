//! Ordered RX reclamation from the vendor RHD/PBD spare lists.
use super::{
    descriptors::{buffer, DmaArena, RxHeader, RxPbd, BUFFER, LIVE},
    regs as r, Engine, Error,
};
use crate::{
    mmio::{fence, read, write},
    security::CcmpRx,
};
use core::{
    mem::offset_of,
    ptr::{addr_of_mut, read_volatile, write_volatile},
};

const RHD_NEXT: u32 = offset_of!(RxHeader, next) as u32;
const RHD_FIRST_PBD: u32 = offset_of!(RxHeader, first_pbd) as u32;
const RHD_LENGTH: u32 = offset_of!(RxHeader, len) as u32;
const RHD_TSF_LOW: u32 = offset_of!(RxHeader, tsf) as u32;
const RHD_RSSI_WORD: u32 = offset_of!(RxHeader, rxv1) as u32 + 8;
const RHD_STATUS: u32 = offset_of!(RxHeader, status) as u32;
const PBD_NEXT: u32 = offset_of!(RxPbd, next) as u32;
const PBD_START: u32 = offset_of!(RxPbd, start) as u32;
const PBD_END: u32 = offset_of!(RxPbd, end) as u32;
const PBD_STATUS: u32 = offset_of!(RxPbd, status) as u32;
const _: () = assert!(RHD_NEXT == PBD_NEXT);
const RX_DONE: u32 = 1 << 14;
const RX_SUCCESS: u32 = 1 << 13;
const RX_ERROR_MASK: u32 = 0x1e0;
const PBD_LAST: u32 = 1;
const RHD_LENGTH_MASK: u32 = u16::MAX as u32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RxError {
    Exhausted,
    Tail,
    CurrentNode,
    HeaderChain,
    PayloadChain,
    BufferExtent,
    Unterminated,
    MissingPayload,
}
// Software shadow of a null-terminated hardware list. The spare is detached.
// 'order' includes completed nodes until their payload has been consumed.
pub(super) struct List {
    header: bool,
    order: [usize; LIVE],
    spare: usize,
}
impl List {
    pub(super) fn new(header: bool) -> Self {
        Self {
            header,
            order: [1, 2, 3, 4],
            spare: 0,
        }
    }
    fn addr<const TX: usize>(&self, a: *mut DmaArena<TX>, index: usize) -> u32 {
        unsafe {
            if self.header {
                addr_of_mut!((*a).rh[index]) as u32
            } else {
                addr_of_mut!((*a).rp[index]) as u32
            }
        }
    }
    fn node<const TX: usize>(&self, a: *mut DmaArena<TX>, position: usize) -> u32 {
        self.addr(a, self.order[position])
    }

    // Return an entire consumed prefix in one append. Matches rxl_hd_append
    // and rxl_pd_append, including the multi-PBD spare/penultimate case.
    fn recycle<const TX: usize>(
        &mut self,
        a: *mut DmaArena<TX>,
        count: usize,
    ) -> Result<(), RxError> {
        if count == 0 || count >= LIVE {
            return Err(RxError::Exhausted);
        }
        let current = read(if self.header {
            r::RX_HEADER_CURRENT
        } else {
            r::RX_PAYLOAD_CURRENT
        });
        let tail = self.node(a, LIVE - 1);
        if read(tail + RHD_NEXT) != 0 {
            return Err(RxError::Tail);
        }
        let mut returned = self.order;
        let mut next_spare = self.spare;
        if self.addr(a, self.spare) != current {
            next_spare = core::mem::replace(&mut returned[count - 1], self.spare);
            returned[..count].rotate_right(1);
        }
        for &index in &returned[..count] {
            if self.addr(a, index) == current {
                return Err(RxError::CurrentNode);
            }
        }
        for (pos, &index) in returned[..count].iter().enumerate() {
            let d = self.addr(a, index);
            let next = if pos + 1 < count {
                self.addr(a, returned[pos + 1])
            } else {
                0
            };
            write(d + RHD_NEXT, next);
            if self.header {
                write(d + RHD_FIRST_PBD, 0);
                unsafe { write_volatile((d + RHD_LENGTH) as *mut u16, 0) };
                write(d + RHD_STATUS, 0);
            } else {
                let buf = buffer(a, index);
                write(d + PBD_START, buf);
                write(d + PBD_END, buf + BUFFER as u32 - 1);
                unsafe { write_volatile((d + PBD_STATUS) as *mut u16, 0) };
            }
        }
        fence();
        write(tail + RHD_NEXT, self.addr(a, returned[0]));
        fence();
        write(
            r::DMA_DOORBELL,
            if self.header {
                r::RX_HEADER_APPEND
            } else {
                r::RX_PAYLOAD_APPEND
            },
        );
        fence();
        self.spare = next_spare;
        self.order.rotate_left(count);
        self.order[LIVE - count..].copy_from_slice(&returned[..count]);
        Ok(())
    }
}
impl<const TX_CAP: usize> Engine<TX_CAP> {
    /// Copy and reclaim one completed MPDU. Discard the destination on error.
    pub fn receive_raw(&mut self, bytes: &mut [u8]) -> Result<Option<RxMeta>, Error> {
        self.check_live()?;
        let result = self.receive(bytes);
        if result.is_err() {
            self.poisoned = true;
        }
        result.map_err(Error::Rx)
    }
    fn receive(&mut self, bytes: &mut [u8]) -> Result<Option<RxMeta>, RxError> {
        let a = self.arena;
        let h = self.headers.node(a, 0);
        let status = read(h + RHD_STATUS);
        if status & RX_DONE == 0 {
            return Ok(None);
        }
        fence();
        if read(h + RHD_NEXT) != self.headers.node(a, 1) {
            return Err(RxError::HeaderChain);
        }
        let length = read(h + RHD_LENGTH) & RHD_LENGTH_MASK;
        let mut p = read(h + RHD_FIRST_PBD);
        let mut count = 0;
        let mut copied = 0;
        let rssi = (read(h + RHD_RSSI_WORD) >> 24) as i8;
        let tsf = read(h + RHD_TSF_LOW);
        // Only follow links belonging to the consumed prefix of OUR list.
        while p != 0 {
            if count >= LIVE || p != self.payloads.node(a, count) {
                return Err(RxError::PayloadChain);
            }
            let base = buffer(a, self.payloads.order[count]);
            let end = read(p + PBD_END);
            if read(p + PBD_START) != base || !(base..base + BUFFER as u32).contains(&end) {
                return Err(RxError::BufferExtent);
            }
            let take = (bytes.len().min(length as usize) - copied).min((end - base + 1) as usize);
            for (i, b) in bytes[copied..copied + take].iter_mut().enumerate() {
                *b = unsafe { read_volatile((base as *const u8).add(i)) };
            }
            copied += take;
            count += 1;
            if read(p + PBD_STATUS) & PBD_LAST != 0 {
                break;
            }
            p = read(p + PBD_NEXT);
            if p == 0 {
                return Err(RxError::Unterminated);
            }
        }
        if length != 0 && count == 0 {
            return Err(RxError::MissingPayload);
        }
        write(r::TX_RX_ACK, read(r::TX_RX_STATUS) & r::RX_INDICATIONS);
        if count > 0 {
            self.payloads.recycle(a, count)?
        }
        self.headers.recycle(a, 1)?;
        self.recycled = self.recycled.wrapping_add(1);
        Ok(Some(RxMeta {
            length: length as usize,
            copied,
            status,
            tsf,
            rssi,
            good: length != 0 && status & RX_SUCCESS != 0 && status & RX_ERROR_MASK == 0,
        }))
    }
}
#[derive(Clone, Copy, Debug)]
pub struct RxMeta {
    pub status: u32,
    pub tsf: u32,
    pub length: usize,
    pub copied: usize,
    pub rssi: i8,
    pub good: bool,
}
impl RxMeta {
    pub const fn ccmp(self) -> CcmpRx {
        CcmpRx::from_status(self.status)
    }
    pub const fn truncated(self) -> bool {
        self.copied < self.length
    }
}
