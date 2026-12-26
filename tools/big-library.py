#!/usr/bin/env python3
"""A pretended library of many tracks for the window tests (a scenario's
`prepare`): the test library's own tracks repeated, with other names, in
albums of 12 and artists of 5 albums. The files do not exist, so
library/rescanOnStartup stays off.

    prepare python3 {repo}/tools/big-library.py {rt}/p/data/sonkore/library.json 20000
"""
import copy, json, sys

file, count = sys.argv[1], int(sys.argv[2])
data = json.load(open(file))
own, words = data["tracks"], "Night River Glass Stone Winter Light Copper North Harbor Signal Paper Echo".split()
first = len(own)
for i in range(first, count):
    t = copy.deepcopy(own[i % first])
    album, artist = i // 12, i // 60
    t["p"] = f"{t['p'].rsplit('/', 2)[0]}/Artist {artist:04}/Album {album:05}/{i % 12 + 1:02}.flac"
    t |= {"t": f"{words[i % 12]} {words[i // 12 % 12]} {i}", "al": f"{words[album % 12]} {album}",
          "a": f"{words[artist % 12]} {artist}", "tn": i % 12 + 1}
    own.append(t)
json.dump(data, open(file, "w"))
