#![no_std]
#![no_main]

use bl808_hal::{
    clock::{self, BootClocks},
    dma,
    flash::{self, Flash, Geometry},
    gpio::{Drive, Edge, Gpio, Pin, Pull},
    interrupt::{self, Clic, Trigger},
    security::Entropy,
    system,
    time::{self, Monotonic, PollBudget},
    uart::{self, Uart0},
    watchdog::Watchdog,
};
use core::{
    arch::global_asm,
    ptr::{addr_of, addr_of_mut},
    sync::atomic::{AtomicU32, Ordering::Relaxed},
};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

global_asm!(include_str!("start.S"));
global_asm!(
    ".pushsection .text.fp_qualification,\"ax\",@progbits",
    ".option push",
    ".option arch, +f",
    ".globl fp_qualification",
    "fp_qualification:",
    "addi sp,sp,-160",
    "sw ra,144(sp)",
    "fmv.x.w t1,f0",
    "sw t1,148(sp)",
    "li t0,0x41234567",
    "fmv.w.x f0,t0",
    "mv a0,sp",
    "call bl808_fp_save",
    "fmv.w.x f0,zero",
    "mv a0,sp",
    "call bl808_fp_restore",
    "fmv.x.w a0,f0",
    "lw t1,148(sp)",
    "fmv.w.x f0,t1",
    "lw ra,144(sp)",
    "addi sp,sp,160",
    "ret",
    ".option pop",
    ".popsection",
);
extern "C" {
    fn irq_entry();
    fn fp_qualification() -> u32;
    static __flash_lma: u8;
    static mut __flash_ram: u8;
    static __flash_ram_end: u8;
}

const CLOCKS: BootClocks = BootClocks {
    crystal_hz: 40_000_000,
    m0_timer_source_hz: 320_000_000,
};
const FLASH: Geometry = Geometry {
    jedec: [0xef, 0x60, 0x18],
    capacity: 16 * 1024 * 1024,
};
const SCRATCH_DEFAULT: u32 = 0x00ff_f000;
const ECHO_PINS: u64 = (1 << 14) | (1 << 15) | (1 << 16) | (1 << 17) | (1 << 18);

static TIMER_COUNT: AtomicU32 = AtomicU32::new(0);
static SOFT_COUNT: AtomicU32 = AtomicU32::new(0);
static IN_A_COUNT: AtomicU32 = AtomicU32::new(0);
static IN_B_COUNT: AtomicU32 = AtomicU32::new(0);
// These owners are accessed only from the non-nesting ISR or with MIE masked.
static mut IN_A: Option<Pin> = None;
static mut IN_B: Option<Pin> = None;

macro_rules! log {
    ($($arg:tt)*) => {
        if unsafe { uart::console_write(format_args!("{}\r\n",format_args!($($arg)*))) }.is_err() {
            system::halt();
        }
    };
}
#[no_mangle]
extern "C" fn irq_handler() {
    let trap = interrupt::Trap::current();
    if trap.is_interrupt() {
        match trap.code() {
            interrupt::MTIME => {
                unsafe {
                    time::set_compare_us(u64::MAX);
                }
                TIMER_COUNT.fetch_add(1, Relaxed);
                return;
            }
            interrupt::SOFTWARE => {
                interrupt::set_software_pending(false);
                SOFT_COUNT.fetch_add(1, Relaxed);
                return;
            }
            interrupt::GPIO => {
                unsafe {
                    for (input, count) in [
                        (addr_of_mut!(IN_A), &IN_A_COUNT),
                        (addr_of_mut!(IN_B), &IN_B_COUNT),
                    ] {
                        if let Some(pin) = (&mut *input).as_mut() {
                            if pin.armed() && pin.pending() {
                                pin.acknowledge();
                                count.fetch_add(1, Relaxed);
                            }
                        }
                    }
                }
                return;
            }
            _ => {}
        }
    }
    log!(
        "STOP trap mcause={:08x} pc={:08x} val={:08x}",
        trap.cause,
        trap.pc,
        trap.value
    );
    system::halt();
}

fn gpio_test(out: &mut Pin) -> Result<(), &'static str> {
    out.write(false);
    interrupt::masked(|| unsafe {
        let a = (&mut *addr_of_mut!(IN_A)).as_mut().unwrap();
        let b = (&mut *addr_of_mut!(IN_B)).as_mut().unwrap();
        a.prepare_edge(Edge::Rising);
        b.prepare_edge(Edge::Rising);
        IN_A_COUNT.store(0, Relaxed);
        IN_B_COUNT.store(0, Relaxed);
        a.arm();
    });
    out.write(true);
    let a = PollBudget::new(100_000, 3_200_000)
        .wait(|| IN_A_COUNT.load(Relaxed) == 1)
        .is_ok();
    let b = IN_B_COUNT.load(Relaxed) == 0;
    interrupt::masked(|| unsafe {
        (&mut *addr_of_mut!(IN_A)).as_mut().unwrap().disarm();
        (&mut *addr_of_mut!(IN_B)).as_mut().unwrap().arm();
    });
    out.write(false);
    // Allow the Schmitt input and synchronous edge sampler to settle.
    let start = time::now_us_low();
    PollBudget::new(1000, 32_000)
        .wait(|| time::now_us_low().wrapping_sub(start) >= 10)
        .map_err(|_| "GPIO settling timeout")?;
    out.write(true);
    let second = PollBudget::new(100_000, 3_200_000)
        .wait(|| IN_B_COUNT.load(Relaxed) == 1)
        .is_ok();
    interrupt::masked(|| unsafe { (&mut *addr_of_mut!(IN_B)).as_mut().unwrap().disarm() });
    out.write(false);
    if a && b && second && IN_A_COUNT.load(Relaxed) == 1 {
        Ok(())
    } else {
        Err("edge counts")
    }
}

fn flash_test(base: u32, program: bool, timer: &mut Monotonic) -> Result<(), flash::Error> {
    let ram = addr_of!(__flash_ram) as usize..addr_of!(__flash_ram_end) as usize;
    let end = base.checked_add(4096).ok_or(flash::Error::OutOfBounds)?;
    let mut flash = unsafe { Flash::claim(FLASH, base..end, ram)? };
    let mut data = [0; 32];
    flash.read(0, &mut data)?;
    log!("FLASH read and JEDEC PASS at {:08x}", base);
    if !program {
        return Ok(());
    }
    let before = timer.now_us().map_err(|_| flash::Error::Verify)?;
    let count = TIMER_COUNT.load(Relaxed);
    let (result, elapsed) = interrupt::masked(|| {
        timer.set_deadline_us(before + 500);
        let result = flash.erase(0, 4096);
        let elapsed = timer.now_us().map(|now| now.saturating_sub(before));
        (result, elapsed)
    });
    result?;
    let elapsed = elapsed.map_err(|_| flash::Error::Verify)?;
    if elapsed < 500
        || !PollBudget::new(100_000, 3_200_000)
            .wait(|| TIMER_COUNT.load(Relaxed) != count)
            .is_ok()
    {
        return Err(flash::Error::Verify);
    }
    // Cross a page boundary to exercise both page program commands.
    let expected = core::array::from_fn::<_, 32, _>(|i| i as u8 ^ 0xa5);
    flash.write(248, &expected)?;
    flash.read(248, &mut data)?;
    if data != expected {
        return Err(flash::Error::Verify);
    }
    log!(
        "FLASH erase/program/read PASS erase elapsed={} ticks compare delivered",
        elapsed
    );
    Ok(())
}

fn scratch_address() -> Option<u32> {
    let mut address = 0u32;
    let hex = option_env!("BL808_FLASH_SCRATCH")?.as_bytes();
    if hex.is_empty() || hex.len() > 6 {
        return None;
    }
    for &b in hex {
        address = (address << 4)
            | u32::from(match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return None,
            });
    }
    // This image uses the Ox64 layout. Keep low loaders and shipped payloads out.
    (address >= 0x00f0_0000 && address & 4095 == 0).then_some(address)
}

#[no_mangle]
extern "C" fn boot() -> ! {
    unsafe { system::initialize_core() };
    let mut pins = unsafe { Gpio::claim(ECHO_PINS) };
    let mut uart = unsafe {
        Uart0::initialize(
            pins.take(14).unwrap(),
            pins.take(15),
            CLOCKS.crystal_hz,
            460800,
        )
    }
    .unwrap();
    log!(
        "BL808 HAL peripheral qualification baud={}",
        uart.actual_baud()
    );
    let mut wdt = unsafe { Watchdog::claim() };
    let cause = system::reset_cause(&mut wdt);
    wdt.disable();
    wdt.clear_reset_status();
    unsafe {
        clock::set_gate(clock::Peripheral::Security, true);
    }
    let ids = system::identify();
    log!(
        "ID {:08x}/{:08x}/{:08x} hart={} isa={:08x} reset={:?}",
        ids.vendor,
        ids.architecture,
        ids.implementation,
        ids.hart,
        ids.isa,
        cause
    );
    unsafe {
        dma::select_full_wram().unwrap();
        let dest = addr_of_mut!(__flash_ram);
        system::relocate_code(
            addr_of!(__flash_lma),
            dest,
            addr_of!(__flash_ram_end) as usize - dest as usize,
        );
    }
    let mut timer = unsafe { Monotonic::configure(CLOCKS.m0_timer_source_hz) }.unwrap();
    timer.park();
    let mut clic = unsafe { Clic::initialize() }.unwrap();
    let max = ((1u16 << clic.level_bits()) - 1) as u8;
    for (id, trigger) in [
        (interrupt::MTIME, Trigger::LevelHigh),
        (interrupt::SOFTWARE, Trigger::LevelHigh),
        (interrupt::GPIO, Trigger::LevelHigh),
    ] {
        clic.configure(id, trigger, max).unwrap();
        clic.enable(id, true).unwrap();
    }
    interrupt::set_software_pending(false);
    let mut a = pins.take(16).unwrap();
    let mut b = pins.take(17).unwrap();
    let mut out = pins.take(18).unwrap();
    a.input(Pull::Down);
    b.input(Pull::Down);
    out.output(Drive::Level1, false);
    unsafe {
        addr_of_mut!(IN_A).write(Some(a));
        addr_of_mut!(IN_B).write(Some(b));
        interrupt::install_vector(irq_entry as *const () as usize).unwrap();
        interrupt::raw::enable_global();
    }
    let start = timer.now_us().unwrap();
    timer.set_deadline_us(start + 2000);
    let fired = PollBudget::new(100_000, 3_200_000)
        .wait(|| TIMER_COUNT.load(Relaxed) == 1)
        .is_ok();
    let elapsed = timer.now_us().unwrap() - start;
    log!(
        "MTIME {} compare elapsed={} ticks frequency={:?}",
        if fired && elapsed >= 2000 {
            "PASS"
        } else {
            "FAIL"
        },
        elapsed,
        clock::monotonic_hz(CLOCKS)
    );
    interrupt::set_software_pending(true);
    log!(
        "software IRQ {}",
        if PollBudget::new(100_000, 3_200_000)
            .wait(|| SOFT_COUNT.load(Relaxed) == 1)
            .is_ok()
        {
            "PASS"
        } else {
            "FAIL"
        }
    );
    let fp_ok = unsafe { fp_qualification() } == 0x41234567;
    log!("FP state {}", if fp_ok { "PASS" } else { "FAIL" });
    let mut entropy = unsafe { Entropy::claim() };
    log!(
        "TRNG {}",
        if entropy.block().and_then(|_| entropy.block()).is_ok() {
            "PASS"
        } else {
            "FAIL"
        }
    );
    log!("G GPIO, F flash read, R watchdog reboot, W optional scratch erase/program");
    loop {
        if let Some(byte) = uart.try_read() {
            let _ = uart.write_available(&[byte]);
            match byte {
                b'G' => log!("GPIO delayed activation {:?}", gpio_test(&mut out)),
                b'F' => log!(
                    "FLASH {:?}",
                    flash_test(
                        scratch_address().unwrap_or(SCRATCH_DEFAULT),
                        false,
                        &mut timer
                    )
                ),
                b'W' => {
                    if let Some(address) = scratch_address() {
                        log!("FLASH scratch at {:08x}", address);
                        log!("FLASH {:?}", flash_test(address, true, &mut timer));
                    } else {
                        log!("FLASH scratch write disabled");
                    }
                }
                b'R' => {
                    log!("WDT reset after a feed");
                    if !PollBudget::new(100_000, 3_200_000)
                        .wait(|| uart.tx_idle())
                        .is_ok()
                    {
                        system::halt();
                    }
                    if wdt.configure_crystal(CLOCKS.crystal_hz, 100).is_ok() {
                        wdt.start().unwrap();
                        wdt.feed();
                    }
                    system::halt();
                }
                _ => {}
            }
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    system::halt()
}
