#!/usr/bin/env python3
"""Reject x64 Windows executables that crash once Windows loads them at another address.

GNU ld before 2.44 writes a 32-bit base relocation for each native thread-local access. The loader then
changes the thread-local offset, and the program ends with 0xC0000005. Rust 1.101 and later use native
thread-local storage for windows-gnu. Wine loads the executable at its preferred address, so running it
there does not show the fault. A correct x64 executable has only 64-bit (DIR64) relocations.
"""

import struct
import sys
from pathlib import Path

PADDING, DIR64 = 0, 10


def wrong_relocations(data: bytes) -> int:
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0" or struct.unpack_from("<H", data, pe + 24)[0] != 0x20B:
        raise ValueError("not an x64 Windows executable")
    count, header_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    address, size = struct.unpack_from("<II", data, pe + 24 + 112 + 5 * 8)
    if not size:
        raise ValueError("no base relocations")
    for i in range(count):
        virtual_size, start, raw_size, raw = struct.unpack_from("<IIII", data, pe + 24 + header_size + 40 * i + 8)
        if start <= address and address + size <= start + min(virtual_size, raw_size):
            position = raw + address - start
            break
    else:
        raise ValueError("the relocation table is outside the file")
    end, wrong = position + size, 0
    while position < end:
        block = struct.unpack_from("<I", data, position + 4)[0]
        if block < 8 or position + block > end:
            raise ValueError("invalid relocation block")
        entries = struct.unpack_from(f"<{(block - 8) // 2}H", data, position + 8)
        wrong += sum(entry >> 12 not in (PADDING, DIR64) for entry in entries)
        position += block
    return wrong


def main(paths: list[str]) -> int:
    if not paths:
        print(f"Usage: {sys.argv[0]} program.exe...", file=sys.stderr)
        return 2
    failed = False
    for path in paths:
        try:
            wrong = wrong_relocations(Path(path).read_bytes())
        except (ValueError, struct.error) as error:
            print(f"{path}: {error}", file=sys.stderr)
            failed = True
            continue
        if wrong:
            print(
                f"{path}: {wrong} relocations would break it on Windows. "
                "Build with Rust 1.100 or link with GNU Binutils 2.44 or later.",
                file=sys.stderr,
            )
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
