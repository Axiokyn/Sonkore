#!/usr/bin/env python3
"""Makes crates/lossless/tests/data again: the recordings of its tests, each
compressed with its format's official encoder (TTA with FFmpeg; TAK, whose
encoder is not for Linux, with the one of the decoder's tests).

    MAC=path/to/mac python3 -I tools/lossless-fixtures.py [flac wv ape ...]

(Some formats, or all of them.) Needs `flac`, `wavpack`, `ffmpeg` and Monkey's
Audio's console program in $MAC (it is not packaged: cmake -S its SDK).
"""
import os, pathlib, subprocess, sys, tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
DATA = ROOT / "crates/lossless/tests/data"
APE = {"fast": 1000, "normal": 2000, "high": 3000, "extra": 4000, "insane": 5000}
FLAC = {"fast": ["-0"], "best": ["-8", "-p"], "long": ["-5", "-b", "1152"]}
WAVPACK = {"fast": ["-f"], "high": ["-h"], "best": ["-hh", "-x3"], "hybrid": ["-b4", "-c"]}


def main():
    mac = os.environ.get("MAC")
    formats = sys.argv[1:] or ["flac", "wv", "ape", "tak", "tta"]
    if "ape" in formats and not mac:
        sys.exit(__doc__)
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as wavs:
        subprocess.run(
            ["cargo", "test", "--offline", "-q", "-p", "sonkore-lossless", "--test", "exact", "write_the_recordings", "--", "--ignored"],
            cwd=ROOT, check=True, env={**os.environ, "SONKORE_LOSSLESS_WAVS": wavs}, stdout=subprocess.DEVNULL,
        )
        DATA.mkdir(exist_ok=True)
        for old in DATA.iterdir():
            if old.suffix[1:].removesuffix("c") in formats or old.suffix[1:] in formats:
                old.unlink()
        for wav in sorted(pathlib.Path(wavs).iterdir()):
            out = DATA / wav.stem
            if out.suffix[1:] not in formats or out.suffix == ".tak":
                continue
            kind = out.stem.split("-")[0]
            if out.suffix == ".ape":
                command = [mac, wav, out, f"-c{APE.get(kind, 2000)}"]
            elif out.suffix == ".flac":
                command = ["flac", "-s", "-f", "--lax", "--channel-map=none", *FLAC.get(kind, []), wav, "-o", out]
            elif out.suffix == ".wv":
                command = ["wavpack", "-q", "-y", *WAVPACK.get(kind, []), wav, "-o", out]
            else:
                command = ["ffmpeg", "-v", "error", "-y", "-i", wav, "-bitexact", "-c:a", "tta", out]
            subprocess.run(command, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if "tak" in formats:
        subprocess.run(["cargo", "test", "--offline", "-q", "-p", "sonkore-lossless", "--lib", "make_files", "--", "--ignored"],
                       cwd=ROOT, check=True, stdout=subprocess.DEVNULL)
    for file in sorted(DATA.iterdir()):
        print(f"{file.stat().st_size:8} {file.name}")


main()
