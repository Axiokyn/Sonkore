#!/usr/bin/env python3
"""A process's memory, from /proc/PID/smaps_rollup: what it holds of its own
(Pss_Anon: heap and anonymous maps, not the binary's code nor the window's
shared buffers), and the RSS a system monitor shows.

    tools/memory.py PID [LABEL] [--max-own MB] [--detail]

--detail also lists what weighs most, by mapping (the binary, the heap,
anonymous maps, fonts, shared buffers…), and the threads.

Fails (exit 1) when its own memory is over --max-own. In a ui-live scenario:
    sh python3 {repo}/tools/memory.py {pid} albums --max-own 60
"""
import sys


def main():
    args = sys.argv[1:]
    limit = None
    detail = "--detail" in args
    if detail:
        args.remove("--detail")
    if "--max-own" in args:
        i = args.index("--max-own")
        limit = float(args[i + 1])
        del args[i:i + 2]
    pid, label = args[0], (args[1] if len(args) > 1 else "")
    kb = {}
    with open(f"/proc/{pid}/smaps_rollup") as f:
        for line in f:
            parts = line.split()
            if len(parts) >= 2 and parts[1].isdigit():
                kb[parts[0].rstrip(":")] = int(parts[1])
    own = kb.get("Pss_Anon", 0) / 1024
    rss = kb.get("Rss", 0) / 1024
    shmem = kb.get("Pss_Shmem", 0) / 1024
    print(f"memory {label}: own {own:.1f} MB, RSS {rss:.1f} MB, shared (the window's buffers) {shmem:.1f} MB")
    if detail:
        for k in ("Rss", "Pss", "Pss_Anon", "Pss_File", "Pss_Shmem", "Private_Dirty", "Swap"):
            print(f"  {k:14} {kb.get(k, 0) / 1024:8.1f} MB")
        by_name, name = {}, None
        with open(f"/proc/{pid}/smaps") as f:
            for line in f:
                parts = line.split()
                if "-" in parts[0] and len(parts[0]) > 8 and not parts[0].endswith(":"):
                    name = parts[5] if len(parts) > 5 else "[anon]"
                    by_name.setdefault(name, [0, 0])
                    by_name[name][1] += 1
                elif parts[0] == "Rss:":
                    by_name[name][0] += int(parts[1])
        print("  what weighs most (Rss, number of maps):")
        for n, (r, count) in sorted(by_name.items(), key=lambda x: -x[1][0])[:15]:
            print(f"  {r / 1024:8.1f} MB  {count:5}  {n}")
        import os
        tasks = os.listdir(f"/proc/{pid}/task")
        names = {}
        for t in tasks:
            try:
                n = open(f"/proc/{pid}/task/{t}/comm").read().strip()
            except OSError:
                continue
            names[n] = names.get(n, 0) + 1
        print(f"  threads: {len(tasks)}: " + ", ".join(f"{n}×{c}" if c > 1 else n for n, c in sorted(names.items())))
    if limit is not None and own > limit:
        print(f"memory {label}: its own ({own:.1f} MB) is over {limit:g} MB", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
