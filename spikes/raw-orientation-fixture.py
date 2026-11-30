#!/usr/bin/env python3
"""Copy the CC0 Sony DSC-R1 fixture and change only its IFD0 orientation from 1 to 6."""

import argparse
from pathlib import Path
import struct


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sony_sr2", type=Path)
    parser.add_argument("new_sr2", type=Path)
    args = parser.parse_args()
    data = bytearray(args.sony_sr2.read_bytes())
    endian = {b"II": "<", b"MM": ">"}.get(bytes(data[:2]))
    if endian is None or struct.unpack_from(endian + "H", data, 2)[0] != 42:
        raise SystemExit("expected a classic TIFF header")
    directory = struct.unpack_from(endian + "I", data, 4)[0]
    entries = struct.unpack_from(endian + "H", data, directory)[0]
    for offset in range(directory + 2, directory + 2 + entries * 12, 12):
        tag, kind, count, value = struct.unpack_from(endian + "HHIH", data, offset)
        if tag != 274:
            continue
        if (kind, count, value) != (3, 1, 1):
            raise SystemExit("expected EXIF orientation 1 in a single SHORT tag")
        struct.pack_into(endian + "H", data, offset + 8, 6)
        with args.new_sr2.open("xb") as result:
            result.write(data)
        return
    raise SystemExit("the fixture has no orientation tag")


if __name__ == "__main__":
    main()
