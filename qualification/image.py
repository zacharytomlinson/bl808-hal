#!/usr/bin/env python3
"""Package the M0 load image and check it against the linked ELF, offline."""
import argparse
import hashlib
import struct
import zlib
from pathlib import Path

XIP = 0x58000000
PREFIX_SIZE = 4096
ERASE_SIZE = 4096
# Keep the packaged image below the reserved 0xe000 and 0xf000 sectors.
WRITE_LIMIT = 0xe000
PREFIX = Path(__file__).resolve().parent / "boot/bl808-m0.prefix"
PREFIX_SHA = "17114a206a2976289ccc3f28240e6b7d532ac668e5a8d110d30aa1f9d2a672c7"


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def word(data, offset):
    return struct.unpack_from("<I", data, offset)[0]


def crc(data, begin, end):
    require(zlib.crc32(data[begin:end]) == word(data, end), f"bad CRC at {end:#x}")


def load_payload(elf):
    ident, kind, machine, _, entry, phoff, _, flags, _, step, count = struct.unpack_from(
        "<16sHHIIIIIHHH", elf
    )
    require(ident[:7] == b"\x7fELF\x01\x01\x01" and (kind, machine, entry, flags) ==
            (2, 243, XIP, 3), "expected M0 ELF32 little-endian RVC ILP32F executable")
    segments = []
    for i in range(count):
        tag, offset, va, pa, size, mem, perms, _ = struct.unpack_from("<8I", elf, phoff+i*step)
        if tag != 1:
            continue
        require(mem >= size and offset + size <= len(elf), "invalid LOAD")
        if perms & 2:
            require(0x22020000 <= va < va+mem <= 0x22048000, "RAM range")
        if size:
            require(XIP <= pa < pa+size <= XIP+WRITE_LIMIT-PREFIX_SIZE, "flash LMA range")
            segments.append((pa, elf[offset:offset+size]))
    require(segments and min(x[0] for x in segments) == XIP, "missing entry segment")
    payload = bytearray()
    for pa, data in sorted(segments):
        gap = pa-XIP-len(payload)
        require(gap >= 0, "overlapping payload")
        payload.extend(bytes(gap))
        payload.extend(data)
    payload.extend(bytes((-len(payload)) % 16))
    return payload


def prefix():
    b = PREFIX.read_bytes()
    require(len(b) == PREFIX_SIZE and hashlib.sha256(b).hexdigest() == PREFIX_SHA, "board profile")
    return b


def verify(image, payload):
    template = prefix()
    require(len(image) == PREFIX_SIZE+len(payload), "image extent")
    require((len(image)+ERASE_SIZE-1)//ERASE_SIZE*ERASE_SIZE <= WRITE_LIMIT,
            "sector-rounded image footprint exceeds the M0 image limit")
    require(image[:4] == b"BFNP" and image[8:12] == b"FCFG" and image[100:104] == b"PCFG",
            "ROM magic")
    for lo, hi in [(12, 96), (104, 124), (0, 348)]:
        crc(image, lo, hi)
    require(word(image, 0x84) == PREFIX_SIZE and word(image, 0xc0) == XIP and
            word(image, 0xbc) == 0, "XIP mapping/entry")
    require(image[0xb0:0xb2] == bytes([1, 0]) and image[0xc8] == image[0xe0] == 0,
            "core enables")
    require(word(image, 0x80) & 0x3010f == 0x100, "security/no-segment flags")
    require(word(image, 0x8c) == len(payload) and image[0x90:0xb0] == hashlib.sha256(payload).digest(),
            "length or SHA-256")
    require(image[PREFIX_SIZE:] == payload, "payload differs from ELF")
    # Everything except the three application-derived fields is pinned.
    for lo, hi in [(0, 0x8c), (0xb0, 0x15c), (0x160, PREFIX_SIZE)]:
        require(image[lo:hi] == template[lo:hi], "board configuration changed")
    at, size = struct.unpack_from("<II", image, 0x100)
    require(image[at:at+4] == b"FCTG" and at+size <= PREFIX_SIZE, "flash table")
    crc(image, at+4, at+size-4)
    ids = []
    for pos in range(at+4, at+size-4, 8):
        ids.append(image[pos:pos+3])
        cfg = word(image, pos+4)
        require(cfg+92 <= PREFIX_SIZE and image[cfg:cfg+4] == b"FCFG", "flash config pointer")
        crc(image, cfg+4, cfg+88)
    require(bytes.fromhex("ef6018") in ids, "missing Ox64 Winbond profile")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["pack", "verify"])
    parser.add_argument("elf", type=Path)
    parser.add_argument("image", type=Path)
    args = parser.parse_args()
    payload = load_payload(args.elf.read_bytes())
    if args.mode == "pack":
        image = bytearray(prefix())
        struct.pack_into("<I", image, 0x8c, len(payload))
        image[0x90:0xb0] = hashlib.sha256(payload).digest()
        struct.pack_into("<I", image, 0x15c, zlib.crc32(image[:0x15c]))
        image.extend(payload)
        verify(image, payload)
        args.image.write_bytes(image)
    image = args.image.read_bytes()
    verify(image, payload)
    end = (len(image)+4095) & ~4095
    print(f"{args.image}: BFNP M0 entry={XIP:#x}, payload={len(payload):#x}, "
          f"sector-rounded image footprint=[0,{end:#x}), sha256={hashlib.sha256(image).hexdigest()}")


if __name__ == "__main__":
    main()
