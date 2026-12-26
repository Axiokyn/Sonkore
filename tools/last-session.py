#!/usr/bin/env python3
"""A session left halfway, for a ui-live scenario: the library in the queue,
the longest track first, SECONDS into it, as if Sonkore had been closed there.

    prepare python3 {repo}/tools/last-session.py {rt}/p/data/sonkore SECONDS
"""
import json, sys
from pathlib import Path

folder, seconds = Path(sys.argv[1]), float(sys.argv[2])
tracks = json.loads((folder / "library.json").read_text())["tracks"]
# The longest one first.
paths = [t["p"] for t in sorted(tracks, key=lambda t: -t["d"])]
(folder / "session.json").write_text(json.dumps({"queue": paths, "index": 0, "position": seconds}))
