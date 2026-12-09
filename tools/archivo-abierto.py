#!/usr/bin/env python3
"""How a process reads a file it has open, from /proc/PID/fd and fdinfo: Play
from memory reads it only at given offsets (pread, a thread reading ahead),
so the file's position stays at 0; from the disk the decoder reads it in turn
and the position moves.

    tools/archivo-abierto.py PID PATRON --memoria   open, every position at 0
    tools/archivo-abierto.py PID PATRON --disco     open, some position past 0

PATRON: part of the path. In a ui-live scenario:
    sh python3 {repo}/tools/archivo-abierto.py {pid} 01-izquierda --memoria
"""
import os
import sys


def main():
    pid, pattern, mode = sys.argv[1], sys.argv[2], sys.argv[3]
    positions = []
    for fd in os.listdir(f"/proc/{pid}/fd"):
        try:
            target = os.readlink(f"/proc/{pid}/fd/{fd}")
            with open(f"/proc/{pid}/fdinfo/{fd}") as f:
                pos = next(int(l.split()[1]) for l in f if l.startswith("pos:"))
        except (OSError, StopIteration):
            continue
        if pattern in target:
            positions.append(pos)
    print(f"{pattern}: {len(positions)} abierto(s), posiciones {positions}")
    if not positions:
        sys.exit("no está abierto")
    if mode == "--memoria" and any(positions):
        sys.exit(f"se lee del disco (posiciones {positions})")
    if mode == "--disco" and not any(positions):
        sys.exit("se lee solo con pread (desde memoria)")


if __name__ == "__main__":
    main()
