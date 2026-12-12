# Ox64 BootROM profile

`bl808-m0.prefix` is the first 4,096 bytes of the BL808 M0 blinky image in rustsbi/bouffalo-hal, Git blob `b33256f881482c01e73b4373484af7aee5e9ac75`. It contains the BFNP header, flash and clock configuration, and JEDEC table. The qualification packer updates the payload size, hash and header CRC. See the bundled MIT notice for this fixture. [Upstream fixture](https://github.com/rustsbi/bouffalo-hal/blob/main/blri/tests/blinky-bl808.bin)
