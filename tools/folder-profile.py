#!/usr/bin/env python3
"""A scenario's library with a music folder of its own, to rename, move and
take away (the test profile's music is shared by every scenario).

    prepare python3 {repo}/tools/folder-profile.py {rt} [--loose]

Copies the profile's music to RT/Music (the only folder of the library, not
scanned yet), marks "City Noise/02.flac" as a favourite, writes a playlist
"Mix" with one track of each album, and puts in RT/bin a `zenity` that answers
every dialog with the path in RT/choose (the scenario's `env PATH=…`).
--loose: a file added by itself too, RT/Loose/one.flac, out of the library
folder."""
import json
import pathlib
import shutil
import sys

rt = pathlib.Path(sys.argv[1])
repo = pathlib.Path(__file__).resolve().parent.parent
music = rt / "Music"
shutil.copytree(repo / "target/ui-tour/profile/music", music, copy_function=shutil.copy2)
data = rt / "p/data/sonkore"


def write(name, value):
    (data / name).write_text(json.dumps(value))


library = json.loads((data / "library.json").read_text())
library["folders"], library["tracks"] = [str(music)], []
if "--loose" in sys.argv:
    (rt / "Loose").mkdir()
    shutil.copy2(music / "Verdigris/01.flac", rt / "Loose/one.flac")
    library["files"] = [str(rt / "Loose/one.flac")]
write("library.json", library)
write("favorites.json", {"tracks": [str(music / "City Noise/02.flac")]})
write("playlists.json", [{"name": "Mix", "tracks": [str(p) for p in sorted(music.glob("*/01.flac"))]}])
(rt / "bin").mkdir()
zenity = rt / "bin/zenity"
zenity.write_text(f'#!/bin/sh\ncat "{rt}/choose"\n')
zenity.chmod(0o755)
