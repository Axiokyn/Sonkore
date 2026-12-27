#!/usr/bin/env python3
"""Compresses recordings of every kind with each setting of the official
encoders and checks that crates/lossless gives the original back, bit by bit.

    python3 -I tools/lossless-matrix.py [wavpack] [ape] [tak] [tta] [--keep]

Needs `wavpack` and `ffmpeg`; for APE, Monkey's Audio's console program in
$MAC (it is not packaged: cmake -S its SDK). Encoders that are missing are
said and left out. TAK's is not for Linux: a thousand files of the encoder of
our tests, which uses all that the format has, are read by FFmpeg instead, whose
decoder has to agree with ours. The recordings are made here, always the same; the files go
to target/lossless-corpus/matrix, deleted at the end unless --keep.
"""
import array, concurrent.futures, itertools, math, os, pathlib, random, shutil, struct, subprocess, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
WORK = ROOT / "target/lossless-corpus/matrix"
DECODE = ROOT / "target/debug/examples/decode"
FRAMES = 150_000


def recording(kind, bits, channels, frames=FRAMES):
    """Interleaved samples (integers of `bits`), the same every time."""
    rnd = random.Random(f"{kind} {bits} {channels}")
    top = (1 << (bits - 1)) - 1
    out = []
    phases = [rnd.uniform(0, 6) for _ in range(channels)]
    low = [0.0] * channels
    for i in range(frames):
        t = i / 44100
        part = i * 12 // frames
        for c in range(channels):
            if kind == "music":
                # Notes that fade, some noise, silences, a loud end.
                fade = math.exp(-4 * (t * 2 % 1))
                note = 110 * 2 ** ((part * 5 % 12) / 12)
                v = 0.4 * fade * math.sin(6.2832 * note * t + phases[c]) + 0.2 * fade * math.sin(6.2832 * note * 3.01 * t)
                low[c] += 0.1 * (rnd.uniform(-1, 1) - low[c])
                v += 0.1 * low[c]
                if part == 4:
                    v = 0
                elif part == 5:
                    v *= 0.001
                elif part == 11:
                    v *= 4
            elif kind == "noise":
                v = rnd.uniform(-1, 1)
            elif kind == "square":
                v = 1 if (i // 50 + c) % 2 else -1
                if part % 3 == 1:
                    v = 0
            elif kind == "same":
                v = 0.5 * math.sin(6.2832 * 440 * t) * (1 + 0.3 * math.sin(t * 9))
            elif kind == "one side":
                v = 0 if c else 0.6 * math.sin(6.2832 * 330 * t) + rnd.uniform(-0.01, 0.01)
            elif kind == "low zeros":
                v = 0.7 * math.sin(6.2832 * 220 * t + phases[c]) + rnd.uniform(-0.05, 0.05)
            s = max(-top - 1, min(top, round(v * top)))
            if kind == "low zeros":
                s = s >> 4 << 4
            out.append(s)
    return out


def write_wav(path, samples, bits, channels, rate=44100, floats=False):
    width = bits // 8
    if floats:
        data = struct.pack(f"<{len(samples)}f", *[s / 2 ** (bits - 1) for s in samples])
        width, bits = 4, 32
    elif width == 1:
        data = bytes(s + 128 for s in samples)
    elif width == 3:
        data = b"".join((s & 0xFFFFFF).to_bytes(3, "little") for s in samples)
    else:
        data = array.array("h" if width == 2 else "i", samples).tobytes()
    if channels > 2:
        mask = {3: 7, 4: 0x33, 5: 0x37, 6: 0x3F, 7: 0x70F, 8: 0x63F}[channels]
        guid = struct.pack("<H", 3 if floats else 1) + bytes.fromhex("000000001000800000aa00389b71")
        fmt = struct.pack("<HHIIHHHHI", 0xFFFE, channels, rate, rate * width * channels, width * channels, bits, 22, bits, mask) + guid
    else:
        fmt = struct.pack("<HHIIHH", 3 if floats else 1, channels, rate, rate * width * channels, width * channels, bits)
    pad = b"\0" * (len(data) % 2)
    size = 4 + 8 + len(fmt) + 8 + len(data) + len(pad)
    path.write_bytes(b"RIFF" + struct.pack("<I", size) + b"WAVEfmt " + struct.pack("<I", len(fmt)) + fmt + b"data" + struct.pack("<I", len(data)) + data + pad)
    path.with_suffix(".raw").write_bytes(data)


KINDS = ["music", "noise", "square", "same", "one side", "low zeros"]


def sources():
    """(name, kind, bits, channels, floating point)"""
    for kind, bits, channels in itertools.product(KINDS, (8, 16, 24, 32), (1, 2)):
        yield f"{kind.replace(' ', '-')}-{bits}-{channels}", kind, bits, channels, False
    for channels in (1, 2):
        for kind in ("music", "noise", "low zeros"):
            yield f"{kind.replace(' ', '-')}-float-{channels}", kind, 24, channels, True
    for channels in (3, 6, 8):
        yield f"music-16-{channels}", "music", 16, channels, False
        yield f"music-24-{channels}", "music", 24, channels, False


def make_source(source):
    name, kind, bits, channels, floats = source
    path = WORK / f"{name}.wav"
    if not path.exists() or not path.with_suffix(".raw").exists():
        frames = FRAMES if channels <= 2 else FRAMES // 3
        write_wav(path, recording(kind, bits, channels, frames), bits, channels, floats=floats)
    return source


def encoders(wanted, source):
    """(label, extension, command with {in} and {out}, exact)"""
    name, kind, bits, channels, floats = source
    if "wavpack" in wanted:
        for i, mode in enumerate(["-f", "", "-h", "-hh", "-x3", "-hhx4", "-j0", "-hh -m --blocksize=5000"]):
            yield f"wavpack{i}", "wv", f"wavpack -q -y {mode} {{in}} -o {{out}}", True
        for i, mode in enumerate(["-b4", "-hb3 -s0.5", "-fb5 -s-0.5", "-b8x -cc", "-b2.5 -j0", "-hhb6x2 --use-dns"]):
            yield f"hybrid{i}", "wv", f"wavpack -q -y -c {mode} {{in}} -o {{out}}", True
            yield f"lossy{i}", "wv", f"wavpack -q -y {mode.replace('-cc', '')} {{in}} -o {{out}}", False
        # (It makes 32-bit files of 24-bit ones.)
        if (bits in (16, 32) or floats) and channels <= 2:
            yield "ffmpeg", "wv", "ffmpeg -v error -y -i {in} -c:a wavpack {out}", True
    if "tta" in wanted and not floats and bits in (8, 16, 24) and channels <= 2:
        yield "ffmpeg", "tta", "ffmpeg -v error -y -i {in} -c:a tta {out}", True
    if "ape" in wanted:
        for level in (1000, 2000, 3000, 4000, 5000):
            yield f"mac{level}", "ape", f"{os.environ['MAC']} {{in}} {{out}} -c{level}", True


def check(job):
    source, (label, extension, command, exact) = job
    name = source[0]
    wav = WORK / f"{name}.wav"
    out = WORK / f"{name}.{label}.{extension}"
    parts = [p.format(**{"in": wav, "out": out}) for p in command.split()]
    done = subprocess.run(parts, capture_output=True, text=True)
    if done.returncode or not out.exists():
        return "encoder", f"{out.name}: {(done.stderr or done.stdout).strip()[-200:]}"
    if exact:
        expected = wav.with_suffix(".raw").read_bytes()
    else:
        expected = subprocess.run(["wvunpack", "-q", "-y", "-r", out, "-o", "-"], capture_output=True).stdout
    problems = []
    # (Whole, and from a frame in the middle.)
    width = len(expected) // (FRAMES if source[3] <= 2 else FRAMES // 3)
    for at in (0, 1, random.Random(str(out)).randrange(len(expected) // width)):
        got = subprocess.run([DECODE, out, "--at", str(at)], capture_output=True)
        if got.stdout != expected[at * width :]:
            where = next((i for i, (a, b) in enumerate(zip(got.stdout, expected[at * width :])) if a != b), None)
            problems.append(f"from {at}: {len(got.stdout)} of {len(expected) - at * width} bytes, first different {where}: {got.stderr.decode()[-200:].strip()}")
            break
    if not problems and "--keep" not in sys.argv:
        out.unlink()
        out.with_suffix(".wvc").unlink(missing_ok=True)
    return ("wrong", f"{out.name}: {problems[0]}") if problems else ("right", out.name)


def tak(path):
    """FFmpeg gives back what our encoder was given (and so does our decoder:
    crates/lossless/src/tak/encode.rs)."""
    kind = {"8": "u8", "16": "s16le", "24": "s24le"}[path.stem.split("-")[1]]
    got = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", kind, "-c:a", f"pcm_{kind}", "-"], capture_output=True)
    right = got.stdout == path.with_suffix(".pcm").read_bytes()
    return ("right", path.name) if right else ("wrong", f"{path.name}: {got.stderr.decode()[-200:].strip()}")


def main():
    wanted = {a for a in sys.argv[1:] if not a.startswith("-")} or {"wavpack", "ape", "tak", "tta"}
    needs = {"wavpack": "wavpack", "ape": os.environ.get("MAC", "mac (set $MAC)"), "tak": "ffmpeg", "tta": "ffmpeg"}
    for name in sorted(wanted):
        if not shutil.which(needs[name]):
            print(f"left out: {name}, there is no {needs[name]}")
            wanted.discard(name)
    subprocess.run(["cargo", "build", "--offline", "-q", "-p", "sonkore-lossless", "--example", "decode"], cwd=ROOT, check=True, stderr=subprocess.DEVNULL)
    WORK.mkdir(parents=True, exist_ok=True)
    with concurrent.futures.ProcessPoolExecutor(max(2, os.cpu_count() - 2)) as pool:
        made = list(pool.map(make_source, sources()))
        jobs = [(s, e) for s in made for e in encoders(wanted, s)]
        results = list(pool.map(check, jobs, chunksize=4))
        if "tak" in wanted:
            files = WORK / "tak"
            files.mkdir(exist_ok=True)
            subprocess.run(
                ["cargo", "test", "--offline", "-q", "-p", "sonkore-lossless", "--lib", "make_files", "--", "--ignored"],
                cwd=ROOT, check=True, env={**os.environ, "SONKORE_TAK_FILES": str(files)}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            results += pool.map(tak, sorted(files.glob("*.tak")), chunksize=8)
    for kind in ("encoder", "wrong"):
        for result, text in results:
            if result == kind:
                print(f"{'the encoder refused' if kind == 'encoder' else 'WRONG'} {text}")
    count = {kind: sum(r == kind for r, _ in results) for kind in ("right", "wrong", "encoder")}
    print(f"{count['right']} right, {count['wrong']} wrong, {count['encoder']} not encoded")
    if "--keep" not in sys.argv and not count["wrong"]:
        shutil.rmtree(WORK)
    return count["wrong"] > 0


if __name__ == "__main__":
    sys.exit(main())
