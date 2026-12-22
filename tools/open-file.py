#!/usr/bin/env python3
"""How a process reads a file it has open, from /proc/PID/fd and fdinfo: Play
from memory reads it only at given offsets (pread, a thread reading ahead),
so the file's position stays at 0; from the disk the decoder reads it in turn
and the position moves.

    tools/open-file.py PID PATTERN --memory   open, every position at 0
    tools/open-file.py PID PATTERN --disk     open, some position past 0

PATTERN: part of the path. In a ui-live scenario:
    sh python3 {repo}/tools/open-file.py {pid} 01-left --memory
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
    print(f"{pattern}: {len(positions)} open, positions {positions}")
    if not positions:
        sys.exit("it is not open")
    if mode == "--memory" and any(positions):
        sys.exit(f"it is read from the disk (positions {positions})")
    if mode == "--disk" and not any(positions):
        sys.exit("it is read only with pread (from memory)")


if __name__ == "__main__":
    main()
