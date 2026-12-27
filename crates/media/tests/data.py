#!/usr/bin/env python3
"""Remakes the files of tests/data, with ffmpeg and lame:

    python3 -I crates/media/tests/data.py crates/media/tests/data

The sound is two tones in each channel (`tone` below, and in files.rs). What
is lossless holds what source-*.wav has; the rest is compared with the tones."""

import math
import os
import struct
import subprocess
import sys
import wave

RATE = 44100
SHORT, LONG = 3007, 30011


def tone(frame, channel, rate=RATE):
    t = 2 * math.pi * frame / rate
    return 0.4 * math.sin((440 + 220 * channel) * t) + 0.2 * math.sin((1500 + 400 * channel) * t)


def wav(path, kind, frames, channels=2, rate=RATE):
    bits, tag = {"s16": (16, 1), "s24": (24, 1), "f32": (32, 3)}[kind]
    data = bytearray()
    for i in range(frames):
        for c in range(channels):
            x = tone(i, c, rate)
            if tag == 3:
                data += struct.pack("<f", x)
            else:
                data += struct.pack("<i", round(x * (1 << bits - 1)))[:bits // 8]
    align = channels * bits // 8
    head = struct.pack("<4sI4s4sIHHIIHH4sI", b"RIFF", 36 + len(data), b"WAVE", b"fmt ", 16, tag, channels, rate,
                       rate * align, align, bits, b"data", len(data))
    with open(path, "wb") as f:
        f.write(head + data)


def main():
    out = sys.argv[1]
    os.chdir(out)
    for kind in ("s16", "s24", "f32"):
        wav(f"source-{kind}.wav", kind, SHORT)
    wav("long.tmp.wav", "s24", LONG)
    wav("mono.tmp.wav", "s24", LONG, 1)
    wav("low.tmp.wav", "s24", LONG, 2, 22050)
    wav("opus.tmp.wav", "s24", LONG, 2, 48000)

    def ff(source, name, *args):
        subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-i", source, "-fflags", "+bitexact",
                        "-flags:a", "+bitexact", *args, name], check=True)

    s16, s24, f32 = "source-s16.wav", "source-s24.wav", "source-f32.wav"
    # The same samples in other clothes.
    ff(s16, "pcm-s16.aiff", "-c:a", "pcm_s16be")
    ff(s16, "pcm-s16-swapped.aifc", "-c:a", "pcm_s16le", "-f", "aiff")
    ff(s16, "pcm-s16.mka", "-c:a", "pcm_s16le")
    ff(s16, "pcm-s16.mov", "-c:a", "pcm_s16be")
    ff(s24, "pcm-s24.caf", "-c:a", "pcm_s24le")
    ff(s24, "pcm-s24.mov", "-c:a", "pcm_s24le")
    ff(f32, "pcm-f32.aiff", "-c:a", "pcm_f32be")
    ff(f32, "pcm-f32.caf", "-c:a", "pcm_f32le")
    ff(f32, "pcm-f64.w64", "-c:a", "pcm_f64le")
    ff(s16, "pcm-s16.rf64.wav", "-c:a", "pcm_s16le", "-rf64", "always")
    ff(s16, "flac-s16.flac", "-c:a", "flac")
    ff(s16, "flac-s16.oga", "-c:a", "flac", "-f", "ogg")
    ff(s24, "flac-s24.mka", "-c:a", "flac", "-sample_fmt", "s32")
    ff(s16, "flac-s16.mp4", "-c:a", "flac", "-strict", "-2")
    ff(s16, "flac-s16.caf", "-c:a", "flac")
    ff(s16, "alac-s16.m4a", "-c:a", "alac", "-sample_fmt", "s16p")
    ff(s24, "alac-s24.caf", "-c:a", "alac", "-sample_fmt", "s32p")
    ff(s16, "wavpack-s16.wv", "-c:a", "wavpack")
    ff(s16, "truehd-s16.mka", "-c:a", "truehd", "-strict", "-2", "-sample_fmt", "s16p")
    ff(s24, "truehd-s24.mka", "-c:a", "truehd", "-strict", "-2", "-sample_fmt", "s32p")
    ff("truehd-s24.mka", "truehd-s24.mp4", "-c", "copy", "-strict", "-2")
    # (MLP is exact too, but of 16 bits here, and its last unit is whole.)
    ff("mono.tmp.wav", "mlp.mka", "-c:a", "mlp", "-strict", "-2", "-sample_fmt", "s16p")
    # Not exact, but close.
    ff(s16, "pcm-u8.wav", "-c:a", "pcm_u8")
    ff(s16, "alaw.wav", "-c:a", "pcm_alaw")
    ff(s16, "mulaw.aiff", "-c:a", "pcm_mulaw")
    ff(s16, "ima.wav", "-c:a", "adpcm_ima_wav")
    ff(s16, "ms.wav", "-c:a", "adpcm_ms")
    ff(s16, "ima4.caf", "-c:a", "adpcm_ima_qt")
    long, mono, low, opus = "long.tmp.wav", "mono.tmp.wav", "low.tmp.wav", "opus.tmp.wav"
    ff(long, "aac.m4a", "-c:a", "aac", "-b:a", "128k")
    for name in ("aac.aac", "aac.mka"):
        ff("aac.m4a", name, "-c", "copy")
    ff("aac.m4a", "aac-pieces.mp4", "-c", "copy", "-movflags", "frag_keyframe+empty_moov+default_base_moof",
       "-frag_duration", "200000")
    ff(low, "aac-low.m4a", "-c:a", "aac", "-b:a", "96k", "-aac_pns", "0")
    # The kinds that ffmpeg does not encode.
    aac = "../../../aac/tests/data"
    for name, kind in (("he.m4a", "sbr"), ("he2.m4a", "ps"), ("he2.mka", "ps"), ("ltp.m4a", "ltp"), ("main.m4a", "main")):
        ff(f"{aac}/{kind}.aac", name, "-c", "copy")
    ff(long, "vorbis.ogg", "-c:a", "libvorbis", "-q:a", "4", "-serial_offset", "7")
    # (Copied from the Ogg, ffmpeg would say that 128 frames too many of the
    # last packet are not to be heard.)
    for name in ("vorbis.mka", "vorbis.webm"):
        ff(long, name, "-c:a", "libvorbis", "-q:a", "4")
    ff(opus, "opus.opus", "-c:a", "libopus", "-b:a", "96k", "-serial_offset", "7")
    for name in ("opus.webm", "opus.mp4"):
        ff("opus.opus", name, "-c", "copy")
    ff(long, "mp2.mp2", "-c:a", "mp2", "-b:a", "192k")

    ff(long, "wma1.wma", "-c:a", "wmav1", "-b:a", "128k")
    ff(long, "wma2.wma", "-c:a", "wmav2", "-b:a", "128k")
    ff(long, "ac3.ac3", "-c:a", "ac3", "-b:a", "192k")
    ff(opus, "eac3.eac3", "-c:a", "eac3", "-b:a", "128k")
    ff(long, "dts.dts", "-c:a", "dca", "-strict", "-2", "-b:a", "768k")
    for name in ("ac3.mka", "ac3.mp4", "eac3.mka", "eac3.mp4", "dts.mka", "dts.mp4"):
        ff({"ac3": "ac3.ac3", "eac": "eac3.eac3", "dts": "dts.dts"}[name[:3]], name, "-c", "copy")
    # As the sound of a CD, for a receiver to undo.
    for codec in ("ac3", "dts"):
        ff(f"{codec}.{codec}", "cd.tmp.raw", "-c", "copy", "-f", "spdif", "-t", "0.25")
        with open("cd.tmp.raw", "rb") as raw, wave.open(f"{codec}-cd.wav", "wb") as cd:
            cd.setparams((2, 2, RATE, 0, "NONE", ""))
            cd.writeframes(b"\0" * 4000 + raw.read())

    def lame(source, name, *args):
        subprocess.run(["lame", "--quiet", *args, source, name], check=True)

    lame(long, "cbr.mp3", "-b", "128", "-q", "2")
    lame(long, "vbr.mp3", "-V", "4", "-q", "2")
    lame(mono, "mono.mp3", "-b", "64", "-q", "2", "-m", "m")
    lame(low, "low.mp3", "-b", "64", "-q", "2")
    lame(long, "bare.mp3", "-b", "128", "-q", "2", "-t")
    for name in ("mp3.mka", "mp3.mp4", "mp3.wav"):
        ff("cbr.mp3", name, "-c", "copy")
    # (There is no Musepack encoder: a test has a small one.)
    subprocess.run(["cargo", "test", "--offline", "-q", "-p", "sonkore-musepack", "--", "--ignored"], check=True)
    for name in os.listdir("."):
        if ".tmp." in name:
            os.remove(name)


main()
