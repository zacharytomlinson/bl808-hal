# Register provenance

Use the pinned source paths and SHA-256 fingerprints when reviewing any offset or mask. A name ending in `_RAW` identifies the purpose of an observed value or register location. Individual fields within such a word can remain unknown. A name ending in `CANDIDATE` marks an inference that requires independent silicon evidence.

## E907 control and peripheral registers

The source checkout used here is Sipeed's M1s_BL808_SDK at `bf7e689cf49d57dd529e2492e5264ef602ed5b3c`. Paths below are under `components/platform/soc/bl808/bl808_e907_std/bl808_bsp_driver`. [Pinned SDK tree](https://github.com/sipeed/M1s_BL808_SDK/tree/bf7e689cf49d57dd529e2492e5264ef602ed5b3c/components/platform/soc/bl808/bl808_e907_std/bl808_bsp_driver)

| HAL area | Primary source and checked contract |
|---|---|
| CLIC and MTIME | `risc-v/Core/Include/core_rv32.h` for E907 CLIC info, per-source byte registers and MTIME/compare. `components/os/freertos_e907_helper/freertos_e907_helper_ps_with_irq_test.c` for MSIP, IRQ 3. The tested Phase 3 boot profile supplies a 320 MHz timer source and divider 319. |
| Clocks, GPIO and UART | `regs/bl808.h`, `regs/{glb,hbn,uart}_reg.h` and `std_drv/src/bl808_glb_gpio.c`. The UART pinmux and 460800 ceiling carry the Ox64 bench evidence. |
| Reset and Timer0 watchdog | `regs/timer_reg.h` and `std_drv/{inc/bl808_timer.h,src/bl808_timer.c}`, including watchdog unlock, divider, mode and reset latch. |
| TRNG and chip ID | `regs/{sec_eng_reg,sec_dbg_reg}.h`, and `std_drv/src/{bl808_sec_eng,bl808_sec_dbg}.c`. Baseline TRNG success writes match the existing path. Disabling the generator and clearing latches on failure uses exposed control bits. Recovery after timeout or health failure still needs a physical qualification run. |
| Flash | `regs/sf_ctrl_reg.h` and `std_drv/src/{bl808_sf_ctrl,bl808_xip_sflash,bl808_sflash}.c` for SAHB command fields and XIP ownership. NOR opcodes and WIP/WEL behavior follow the Ox64 W25Q128JW profile. The linker and disassembly audit cover the detached code path, with device behavior awaiting bench testing. |

The [pinned vendor register mirror](https://github.com/openbouffalo/bouffalo-vendor-data/tree/d047b454d4aa2fb6e3d11dbd6ee48d5b5582f02c/bl808) provides an independent copy of the GLB, UART, SEC_ENG, DMA and related headers. [Winbond W25Q128JW datasheet](https://mm.digikey.com/Volume0/opasdata/d220001/medias/docus/8919/256_W25Q128JW.pdf)

## WLAN

The lab's `BL808_WLAN_HARDWARE_REFERENCE.md` records hardware offsets, descriptor layouts, the exact previously exercised initialization sequence and uncertainty markings. The permanent HAL keeps the layout assertions and the observed write values in [MAC register definitions](../src/mac/regs.rs) and [DMA descriptor definitions](../src/mac/descriptors.rs). For independent reproduction, disassemble the following pinned archives from the SDK revision above:

| Archive | SHA-256 | Evidence |
|---|---|---|
| `components/network/wifi/lib/libwifi.a` | `90c1f966e3789c9946c13a766108c2ba4afa4e96e12771cdaec1ba3f6a245d1d` | `hal_machw_init`, `mm_hw_info_set`, `mm_sec_machwkey_wr`, `txl_frame_init`, `txl_frame_get`, `rxl_hwdesc_init`, `rxl_frame_release` and `mm_ap_probe_cfm` for initialization, key windows, pool geometry, spare-list ownership and completion fields. Analysis input only. |
| `components/platform/soc/bl606p/bl606p_phyrf/lib/libbl606p_phyrf.a` | `7fd993e1a3ca5d316eb474b27cf6d67280cd187230abbc972216dcc0cfa9bc8d` | Linked only by the Phase 3 application. `rf_init`, `phy_init`, `phy_set_channel` and the legacy TRPC table provide the calibration and tuning boundary. |

The host models pin both normal and lowered-power register-write streams and DMA snapshots to the workload captured before the cleanup. Sparse raw CCA/AGC and LO candidates, some MAC control fields and the individual retry encodings still require physical correlation. No new radio capabilities were inferred from the opaque fields.
