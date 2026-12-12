# Minimal Ox64 qualification

Use the normally working DevCube serial settings within the 460800 ceiling. Program one board at a time using **BL808 → IOT → Single Download** at flash offset `0x0`. The supplied images already have their M0 header. Reset with BOOT released and connect the application's UART0 with common ground and 3.3 V UART signaling. GPIO14 is TX and GPIO15 is RX. [Ox64 flashing guide](https://pine64.org/documentation/Ox64/Software/Flashing/)

## Peripheral image

Use the default [peripheral image](../qualification/images/peripherals.bin). It keeps scratch erase/program disabled. UART is **460800 8N1**. A Linux serial terminal example is:

```sh
picocom -b 460800 /dev/ttyUSB0
```

1. Boot with BOOT released. Save the ID/reset line and the MTIME, software IRQ, FP and TRNG results. Require one timer compare delivered at or after 2,000 nominal 1 MHz ticks, one MSIP delivery and acknowledgement, FP save/restore returning the test value, and two accepted TRNG blocks. The entropy test checks status and repeat rejection. It does not certify statistical quality.
2. With power off, connect GPIO18 output to both GPIO16 and GPIO17 inputs through separate series resistors. Leave I²C/ADC/device loads off those pins. Power on and send uppercase `G`. The expected output is `GPIO delayed activation Ok(())`. A sees the first rising edge while B is disarmed. After switching the armed input, B sees the second edge and A remains unchanged. Confirm the pin assignments against your PCB revision. [Ox64 schematic](https://files.pine64.org/doc/ox64/PINE64_Ox64-Schematic-202221018.pdf#page=1)
3. Send uppercase `F` for the read-only flash test. Require the JEDEC match and scratch partition read message followed by `FLASH Ok(())`. `Profile` or `WrongJedec` means this image's conservative NOR/XIP profile is incompatible with the board's current configuration. The default probe assumes the documented EF 60 18 16 MiB part.
4. Send uppercase `R`. Require the feed/reset message, a new boot, and `reset=Watchdog` if the reset latch survived the ROM path. Completion of startup with `OtherOrCleared` needs reset-cause investigation to distinguish ROM-cleared status from an unexpected reset source.
5. For erase/program qualification, choose an unused 4 KiB sector on the test board first. The build option takes a hex flash offset without a prefix. This Ox64 image accepts aligned scratch addresses at or above `0xf00000`; confirm the actual flash map before using one. The example below is for a board where `0xfff000` is reserved for this test.

   ```sh
   BL808_FLASH_SCRATCH=fff000 "$HOME/PersonalCode/bl808-hal/qualification/build.sh"
   ```

   Program `$HOME/PersonalCode/bl808-hal/qualification/images/peripherals-scratch.bin`. Boot and send uppercase `W` only after confirming the scratch assignment. The image erases that sector, checks the full erase, programs across a page boundary, reads the bytes back and reports elapsed MTIME ticks and deferred compare delivery. Require all of those checks and continued UART output after the command. The test leaves its pattern in the scratch sector. A silent stop during flash is a failure. The detach path deliberately parks in SRAM if flash cannot safely return to XIP.
