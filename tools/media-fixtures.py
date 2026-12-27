#!/usr/bin/env python3
"""Files of every container and codec that ffmpeg writes, and what must come
out of them, for `cargo run -p sonkore-media --example check`:

    tools/media-fixtures.py DIR [KIND ...]

Prints the arguments for `check`. KIND: pcm, alac, flac, lossy (all by
default). For lossless files the reference is the sound that went in; for the
others, what ffmpeg decodes."""

import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

LAYOUTS = {1: "mono", 2: "stereo", 3: "3.0", 4: "quad", 5: "5.0(side)", 6: "5.1(side)", 7: "6.1", 8: "7.1"}
# The only ones ALAC has.
ALAC = LAYOUTS | {4: "4.0", 5: "5.0", 6: "5.1", 7: "6.1(back)", 8: "7.1(wide)"}
FRAMES = 100_003


def ffmpeg(*args):
    done = subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", *map(str, args)],
                          capture_output=True, text=True)
    return done.returncode == 0, done.stderr.strip()


def source(folder, rate, channels, sample):
    layouts = ALAC if folder.endswith("alac") else LAYOUTS | {6: "5.1"} if folder.endswith("lossy") else LAYOUTS
    path = f"{folder}/in-{rate}-{channels}-{sample}.wav"
    if os.path.exists(path):
        return path
    seconds = FRAMES / rate + 0.1
    tones = "|".join(f"0.3*sin(2*PI*{220 * (c + 1)}*t)+0.2*sin(2*PI*{1700 + 311 * c}*t*(1+t/9))+0.05*random({c})"
                     for c in range(channels))
    ok, why = ffmpeg("-f", "lavfi", "-i", f"aevalsrc={tones}:s={rate}:d={seconds}:c={layouts[channels]}",
                     "-af", f"atrim=end_sample={FRAMES}", "-c:a", sample, "-f", "wav", "-rf64", "auto", path)
    assert ok, why
    return path


def pcm():
    for channels in (1, 2, 6):
        for codec in ("pcm_u8", "pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_f32le", "pcm_f64le", "pcm_alaw", "pcm_mulaw"):
            yield codec, 44100, channels, codec, "wav", []
        for codec in ("pcm_s8", "pcm_s16be", "pcm_s24be", "pcm_s32be", "pcm_s16le", "pcm_f32be", "pcm_f64be",
                      "pcm_alaw", "pcm_mulaw"):
            yield codec, 48000, channels, codec, "aiff", []
        for codec in ("pcm_s8", "pcm_s16be", "pcm_s16le", "pcm_s24be", "pcm_s24le", "pcm_s32le", "pcm_f32be",
                      "pcm_f32le", "pcm_f64be", "pcm_f64le", "pcm_alaw", "pcm_mulaw"):
            yield codec, 96000, channels, codec, "caf", []
        for codec in ("pcm_s8", "pcm_s16be", "pcm_s16le", "pcm_s24be", "pcm_s24le", "pcm_s32be", "pcm_f32be",
                      "pcm_f32le", "pcm_f64le", "pcm_alaw", "pcm_mulaw"):
            yield codec, 44100, channels, codec, "mov", []
        for codec in ("pcm_s16le", "pcm_s24be", "pcm_f32le"):
            yield codec, 48000, channels, codec, "mp4", []
        for codec in ("pcm_s16le", "pcm_s16be", "pcm_s24le", "pcm_s32le", "pcm_f32le", "pcm_f64le", "pcm_u8"):
            yield codec, 44100, channels, codec, "mka", []
    for channels in (1, 2):
        yield "ms", 44100, channels, "adpcm_ms", "wav", []
        yield "ima", 44100, channels, "adpcm_ima_wav", "wav", []
        yield "imaqt", 44100, channels, "adpcm_ima_qt", "aiff", []
        yield "imaqt", 44100, channels, "adpcm_ima_qt", "caf", []
    yield "rf64", 44100, 2, "pcm_s24le", "wav", ["-rf64", "always"]


def alac():
    for channels in range(1, 9):
        for bits, sample in ((16, "s16p"), (24, "s32p")):
            for kind in ("m4a", "caf", "mka"):
                yield f"alac{bits}", 44100, channels, "alac", kind, ["-sample_fmt", sample]
    yield "alacfrag", 96000, 2, "alac", "mp4", ["-sample_fmt", "s32p", "-movflags", "frag_keyframe+empty_moov",
                                               "-frag_duration", "200000"]


def flac():
    for channels in (1, 2, 6, 8):
        for bits, sample in ((16, "s16"), (24, "s32")):
            for kind in ("mp4", "oga", "mka", "caf"):
                yield f"flac{bits}", 48000, channels, "flac", kind, ["-sample_fmt", sample]
    yield "flacfrag", 44100, 2, "flac", "mp4", ["-movflags", "frag_keyframe+empty_moov+default_base_moof",
                                                "-frag_duration", "200000"]


def lossy():
    for rate, channels in ((44100, 2), (48000, 1), (48000, 6), (32000, 2), (22050, 2), (96000, 2)):
        for kind in ("m4a", "aac", "caf", "mka"):
            yield "aac", rate, channels, "aac", kind, ["-b:a", f"{64 * channels}k", "-aac_pns", "0"]
        for kind in ("ogg", "mka"):
            yield "vorbis", rate, channels, "libvorbis", kind, ["-b:a", f"{64 * channels}k"]
    yield "aacfrag", 44100, 2, "aac", "mp4", ["-aac_pns", "0", "-movflags", "frag_keyframe+empty_moov", "-frag_duration", "200000"]
    for channels in (1, 2, 6, 8):
        for kind in ("opus", "ogg", "webm", "mp4", "mka"):
            yield "opus", 48000, channels, "libopus", kind, ["-b:a", f"{64 * channels}k"]
    for rate, channels in ((44100, 2), (48000, 1), (32000, 2), (22050, 2), (16000, 1), (11025, 2)):
        for kind in ("mp3", "mka", "mp4", "wav"):
            yield "mp3", rate, channels, "libmp3lame", kind, ["-b:a", "64k"]
        yield "mp3vbr", rate, channels, "libmp3lame", "mp3", ["-q:a", "4"]
        yield "mp3bare", rate, channels, "libmp3lame", "mp3", ["-b:a", "64k", "-write_xing", "0", "-id3v2_version", "0"]
        yield "mp2", rate, channels, "mp2", "mp2", ["-b:a", "64k"]


EXACT = {"pcm_u8": "pcm_u8", "pcm_s8": "pcm_u8", "pcm_alaw": None, "pcm_mulaw": None}


def sample_of(name, codec):
    """The samples of the file to encode from."""
    if codec.startswith("pcm"):
        return EXACT.get(codec, codec.replace("be", "le")) or "pcm_s16le"
    return "pcm_s24le" if "24" in name else "pcm_s16le"


def make(folder, job):
    name, rate, channels, codec, kind, options = job
    start = source(folder, rate, channels, sample_of(name, codec))
    path = f"{folder}/{name}-{rate}-{channels}.{kind}"
    ok, why = ffmpeg("-i", start, "-map", "0:a", "-c:a", codec, *options, "-strict", "-2", path)
    if not ok:
        return None, f"# {path}: {why.splitlines()[0] if why else 'refused'}"
    raw = path + ".f64"
    lossless = codec in ("alac", "flac") or (codec.startswith("pcm") and EXACT.get(codec, codec))
    ok, why = ffmpeg("-i", start if lossless else path, "-f", "f64le", "-c:a", "pcm_f64le", raw)
    return (f"{path}={raw}" if ok else path), None


def main():
    folder = sys.argv[1]
    kinds = sys.argv[2:] or ["pcm", "alac", "flac", "lossy"]
    os.makedirs(folder, exist_ok=True)
    jobs = [job for kind in kinds for job in {"pcm": pcm, "alac": alac, "flac": flac, "lossy": lossy}[kind]()]
    with ThreadPoolExecutor(6) as pool:
        # The sources first: several files share each.
        list(pool.map(lambda s: source(folder, *s), sorted({(r, c, sample_of(n, k)) for n, r, c, k, _, _ in jobs})))
        for made, why in pool.map(lambda job: make(folder, job), jobs):
            print(made or why, file=sys.stdout if made else sys.stderr)


if __name__ == "__main__":
    main()
