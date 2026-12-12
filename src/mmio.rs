use core::{
    arch::asm,
    ptr::{read_volatile, write_volatile},
};

pub(crate) const GLB: u32 = 0x2000_0000;
#[inline(always)]
pub(crate) fn read(a: u32) -> u32 {
    unsafe { read_volatile(a as *const u32) }
}
#[inline(always)]
pub(crate) fn write(a: u32, v: u32) {
    unsafe { write_volatile(a as *mut u32, v) }
}
#[inline(always)]
pub(crate) fn change(a: u32, mask: u32, v: u32) {
    write(a, (read(a) & !mask) | v)
}
#[inline(always)]
pub(crate) fn read8(a: u32) -> u8 {
    unsafe { read_volatile(a as *const u8) }
}
#[inline(always)]
pub(crate) fn write8(a: u32, v: u8) {
    unsafe { write_volatile(a as *mut u8, v) }
}
#[inline(always)]
pub(crate) fn fence() {
    unsafe {
        asm!("fence iorw,iorw", options(nostack));
    }
}
