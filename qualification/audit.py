#!/usr/bin/env python3
"""Verify that the linked detached-flash path is an executable SRAM island."""
from pathlib import Path
import re
import struct
import subprocess
import sys

elf = Path(sys.argv[1])
image = Path(sys.argv[2]).read_bytes()
objdump = sys.argv[3]
symbols = {}
for line in subprocess.check_output(["nm", "-n", elf], text=True).splitlines():
    fields = line.split()
    if len(fields) == 3:
        symbols[fields[2]] = int(fields[0], 16)
lo = symbols["__flash_ram"]
hi = symbols["__flash_ram_end"]
assert lo == 0x22038000 and lo < hi <= 0x22039000
assert symbols["bl808_flash_trap"] == lo and lo % 64 == 0
assert symbols["__top"] == 0x22030000
assert symbols["__ebss"] + 16384 <= symbols["__top"]
b = elf.read_bytes()
phoff = struct.unpack_from("<I", b, 28)[0]
step, count = struct.unpack_from("<2H", b, 42)
segments = [struct.unpack_from("<8I", b, phoff + i*step) for i in range(count)]
segment, = [entry for entry in segments if entry[0] == 1 and entry[2] == lo]
_, offset, _, lma, size, memory, flags, _ = segment
assert lma == symbols["__flash_lma"] and flags == 5 and size == memory == hi - lo
start = 4096 + lma - 0x58000000
assert image[start:start+size] == b[offset:offset+size]
assert not subprocess.check_output(["nm", "-u", elf], text=True).strip()
assembly = subprocess.check_output([objdump, "-d", "--no-show-raw-insn", elf], text=True)
assert "<unknown>" not in assembly
detached = subprocess.check_output([objdump, "-d", "-j", ".flash_ram", "--no-show-raw-insn", elf], text=True)
for opcode, operands in re.findall(r"^\s*[0-9a-f]+:\s+(\S+)\s*(.*)$", detached, re.M):
    assert opcode not in {"auipc", "call", "tail", "jal", "jalr", "jr"}, (opcode, operands)
    if opcode.startswith("b") or opcode == "j":
        addr = int(re.search(r"\b0x([0-9a-f]+) <", operands)[1], 16)
        assert lo <= addr < hi, (opcode, operands)

# The non-nesting integer trap wrapper can return only because the image's
# floating-point instructions are confined to the explicit FP test helpers.
label = None
for line in assembly.splitlines():
    symbol = re.match(r"^[0-9a-f]+ <([^>]+)>:", line)
    if symbol:
        label = symbol[1]
    if re.search(r"^\s*[0-9a-f]+:\s+f(?!ence)\w+[.\s]", line):
        startup = label == "boot" and re.search(r"\bfscsr\s+zero\s*$", line)
        assert startup or label in {"fp_qualification", "bl808_fp_save", "bl808_fp_restore"}, line
print(f"Qualification ELF: .flash_ram [{lo:#010x},{hi:#010x}), exact packaged bytes, no detached calls or external branches")
