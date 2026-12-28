#!/usr/bin/env python3
"""A version's changes, from the metainfo's <releases>, as Markdown for its
GitHub release page (.github/workflows/build.yml).

    tools/release-notes.py [VERSION]   (default: the newest entry)

Prints nothing, with a warning, if the metainfo has no entry for VERSION.
"""
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

METAINFO = Path(__file__).resolve().parent.parent / "packaging/linux/com.axiokyn.Sonkore.metainfo.xml"


def main():
    releases = ET.parse(METAINFO).getroot().findall("releases/release")
    wanted = sys.argv[1] if len(sys.argv) > 1 else releases[0].get("version")
    release = next((r for r in releases if r.get("version") == wanted), None)
    if release is None or release.find("description") is None:
        print(f"::warning::the metainfo has no notes for {wanted}", file=sys.stderr)
        return
    text = lambda e: " ".join("".join(e.itertext()).split())
    parts = ["## What's new"]
    for block in release.find("description"):
        parts.append("\n".join(f"- {text(item)}" for item in block) if block.tag in ("ul", "ol") else text(block))
    print("\n\n".join(parts))


if __name__ == "__main__":
    main()
