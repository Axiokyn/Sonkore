#!/usr/bin/env bash
# The screenshots from the real window (tools/ui-live.py at 200 %, the made-up
# library of library.py): the README's (docs/screenshots/*.webp) and the app
# stores' (packaging/linux/screenshots/*.png, shown by the metainfo).
#   tools/readme/screenshots.sh [--app PATH]   (default: the debug build)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
python3 "$here/library.py" > /dev/null  # once: the two runs below share it
"$root/tools/ui-live.py" "$@" --scales 200 "$here/screenshots.txt" "$here/screenshots-light.txt"
python3 - "$root" <<'PY'
import sys
from pathlib import Path
from PIL import Image
root = Path(sys.argv[1])
live, readme, stores = root / "target/ui-live", root / "docs/screenshots", root / "packaging/linux/screenshots"
for shot, out in (
    ("screenshots-200/now-playing", readme / "now-playing.webp"),
    ("screenshots-200/albums", readme / "albums.webp"),
    ("screenshots-200/mini-player", readme / "mini-player.webp"),
    ("screenshots-200/now-playing", stores / "now-playing.png"),
    ("screenshots-200/tracks", stores / "tracks.png"),
    ("screenshots-light-200/albums", stores / "albums-light.png"),
):
    image = Image.open(live / f"{shot}-1.png")
    image.save(out, **(dict(quality=90, method=6) if out.suffix == ".webp" else dict(optimize=True)))
    print(f"{out.relative_to(root)}: {image.width}x{image.height}, {out.stat().st_size // 1024} KB")
PY
