#!/usr/bin/env python3
"""Makes the files of tests/data again, from sound made here and with the
encoder and the decoder of the system's libopus:

    python3 -I crates/opus/tests/data.py crates/opus/tests/data

NAME.bit has the length of the header in 16 bits, the header, and then the
packets as in the official vectors: length and final range in 32 bits, big end
first, and the bytes. NAME.ref has one of each 101 decoded samples, as f32.
"""
import array, ctypes, math, pathlib, random, struct, sys

lib = ctypes.CDLL("libopus.so.0")
for name in ("opus_encoder_create", "opus_decoder_create", "opus_multistream_surround_encoder_create",
             "opus_multistream_encoder_create", "opus_multistream_decoder_create"):
    getattr(lib, name).restype = ctypes.c_void_p

VOIP, AUDIO = 2048, 2049
SILK, HYBRID, CELT = 1000, 1001, 1002
NARROW, MEDIUM, WIDE, SUPER, FULL = range(1101, 1106)
BITRATE, BANDWIDTH, VBR, COMPLEXITY, FEC, LOSS, DTX, CHANNELS, MODE = (
    4002, 4008, 4006, 4010, 4012, 4014, 4016, 4022, 11002)
RANGE = 4031
STEP = 101


def speech(seconds, channels, pauses=True):
    """A buzz through three moving resonances, with hiss between syllables."""
    dice = random.Random(1)
    out, phase = [], 0.0
    states = [[0.0, 0.0] for _ in range(3)]
    for i in range(int(seconds * 48000)):
        t = i / 48000
        syllable = t * 3.5 % 1
        loud = max(0.0, math.sin(math.pi * syllable * 1.4)) if syllable < 0.7 else 0.0
        if pauses and t % 0.9 > 0.6:
            loud = 0.0
        phase += (120 + 30 * math.sin(2 * math.pi * 0.9 * t)) / 48000
        buzz = 0.0
        if phase >= 1:
            phase -= 1
            buzz = 1.0
        hiss = dice.gauss(0, 1)
        x = 9 * buzz * loud + (0.12 * hiss if 0.7 < syllable < 0.8 and loud == 0 and not pauses else 0.0) + 0.002 * hiss
        total = 0.0
        for state, (center, sway, width, gain) in zip(
                states, ((500, 250, 90, 1.0), (1500, 600, 130, 0.6), (2700, 300, 200, 0.4))):
            f = center + sway * math.sin(2 * math.pi * 1.7 * t + center)
            r = math.exp(-math.pi * width / 48000)
            y = x * (1 - r) * 4 + 2 * r * math.cos(2 * math.pi * f / 48000) * state[0] - r * r * state[1]
            state[1], state[0] = state[0], y
            total += gain * y
        total *= 0.13
        side = 0.3 * math.sin(2 * math.pi * 0.5 * t)
        out.extend([total] if channels == 1 else [total * (1 + side), total * (1 - side)])
    return out


def music(seconds, channels):
    """Chords, a drum and some noise, each at its own place."""
    dice = random.Random(2)
    out = []
    for i in range(int(seconds * 48000)):
        t = i / 48000
        beat = t * 4 % 1
        fall = math.exp(-5 * beat)
        root = 220 * 2 ** ((int(t * 4) * 5 % 12) / 12)
        left = sum(math.sin(2 * math.pi * root * k * t) / k for k in (1, 2, 3, 5, 8, 13)) * 0.12 * fall
        right = sum(math.sin(2 * math.pi * root * 1.5 * k * t) / k for k in (1, 2, 4, 9)) * 0.12
        drum = dice.gauss(0, 0.25) * math.exp(-60 * beat)
        hiss = dice.gauss(0, 0.01)
        a, b = left + 0.4 * right + drum + hiss, right + 0.3 * left + drum - hiss
        out.extend([0.5 * (a + b)] if channels == 1 else [a, b])
    return out


def tones(seconds, names):
    """A tone of its own in each channel."""
    pitch = dict(FL=400, FR=500, FC=600, LFE=60, BL=700, BR=800, SL=900, SR=1000)
    return [0.2 * math.sin(2 * math.pi * pitch[name] * i / 48000) for i in range(int(seconds * 48000)) for name in names]


def check(result):
    if result < 0:
        raise SystemExit(f"libopus says {result}")
    return result


def ctl(kind, coder, request, value):
    check(getattr(lib, f"opus_{kind}ctl")(ctypes.c_void_p(coder), request, ctypes.c_int(value)))


def final_range(kind, coder):
    value = ctypes.c_uint32()
    check(getattr(lib, f"opus_{kind}ctl")(ctypes.c_void_p(coder), RANGE, ctypes.byref(value)))
    return value.value


def write(folder, name, sound, channels, ms, changes, application=AUDIO, layout=None):
    """`changes` says what to set before some packets. `layout` is the mapping
    family, streams, pairs and table of a multistream file."""
    error = ctypes.c_int()
    head = b"OpusHead\x01" + bytes([channels]) + struct.pack("<HIh", 312, 48000, 0)
    many = ""
    if layout is None:
        encoder = lib.opus_encoder_create(48000, channels, application, ctypes.byref(error))
        check(error.value)
        decoder = lib.opus_decoder_create(48000, channels, ctypes.byref(error))
        head += b"\0"
    else:
        many = "multistream_"
        family, streams, pairs, table = layout
        encoder = lib.opus_multistream_encoder_create(
            48000, channels, streams, pairs, bytes(table), application, ctypes.byref(error))
        check(error.value)
        decoder = lib.opus_multistream_decoder_create(
            48000, channels, streams, pairs, bytes(table), ctypes.byref(error))
        head += bytes([family, streams, pairs, *table])
    check(error.value)
    encode, decode = getattr(lib, f"opus_{many}encode_float"), getattr(lib, f"opus_{many}decode_float")
    encoder_, decoder_ = ctypes.c_void_p(encoder), ctypes.c_void_p(decoder)
    frames = int(48 * ms)
    size = frames * channels
    file = struct.pack("<H", len(head)) + head
    decoded = array.array("f")
    packet, block = ctypes.create_string_buffer(20000), (ctypes.c_float * size)()
    for number, at in enumerate(range(0, len(sound) - size + 1, size)):
        for request, value in changes.get(number, ()):
            ctl(many + "encoder_", encoder, request, value)
        count = check(encode(encoder_, (ctypes.c_float * size)(*sound[at:at + size]), frames, packet, len(packet)))
        file += struct.pack(">II", count, final_range(many + "encoder_", encoder)) + packet.raw[:count]
        assert check(decode(decoder_, packet, count, block, frames, 0)) == frames
        decoded.extend(block)
    few = decoded[::STEP]
    (folder / f"{name}.bit").write_bytes(file)
    (folder / f"{name}.ref").write_bytes(few.tobytes())
    print(f"{name:18} {len(file):6} bytes, {len(few) * 4:5} of samples")


def splice(folder, name, parts):
    """Some packets of each stereo file after those of another: a change of model
    that the encoder did not prepare."""
    files = {}
    for source, _ in parts:
        file = (folder / f"{source}.bit").read_bytes()
        rest, packets = file[21:], []
        while rest:
            size = 8 + struct.unpack(">I", rest[:4])[0]
            packets.append(rest[:size])
            rest = rest[size:]
        files[source] = file[:21], packets
    head = files["celt-stereo"][0]
    packets = [packet for source, chosen in parts for packet in files[source][1][chosen]]
    decoder = ctypes.c_void_p(lib.opus_decoder_create(48000, 2, ctypes.byref(ctypes.c_int())))
    decoded, block = array.array("f"), (ctypes.c_float * 11520)()
    for packet in packets:
        frames = check(lib.opus_decode_float(decoder, packet[8:], len(packet) - 8, block, 5760, 0))
        decoded.extend(block[:2 * frames])
    (folder / f"{name}.bit").write_bytes(head + b"".join(packets))
    (folder / f"{name}.ref").write_bytes(decoded[::STEP].tobytes())


def main():
    folder = pathlib.Path(sys.argv[1])
    voice, voices, song, songs = speech(1.2, 1), speech(1.2, 2, False), music(0.6, 1), music(0.6, 2)

    def force(mode, bandwidth, bitrate, *more):
        return [(MODE, mode), (BANDWIDTH, bandwidth), (BITRATE, bitrate), *more]

    write(folder, "silk-8k-mono", voice, 1, 10, {0: force(SILK, NARROW, 9000)}, VOIP)
    write(folder, "silk-12k-60ms", voice, 1, 60, {0: force(SILK, MEDIUM, 14000)}, VOIP)
    write(folder, "silk-16k-stereo", voices, 2, 20, {0: force(SILK, WIDE, 32000)}, VOIP)
    write(folder, "silk-fec-40ms", voices, 2, 40, {0: force(SILK, WIDE, 40000, (FEC, 1), (LOSS, 20))}, VOIP)
    quiet = [0.02 * x for x in voice[32000:42000] * 8]
    write(folder, "silk-dtx", voice[:28800] + quiet + voice, 1, 20, {0: force(SILK, WIDE, 16000, (DTX, 1))}, VOIP)
    write(folder, "hybrid-10ms", voice[:36000], 1, 10, {0: force(HYBRID, SUPER, 28000)})
    write(folder, "hybrid-stereo", voices[:72000], 2, 20, {0: force(HYBRID, FULL, 48000)})
    write(folder, "celt-stereo", songs, 2, 20, {0: force(CELT, FULL, 96000)})
    write(folder, "celt-10ms-mono", song, 1, 10, {0: force(CELT, SUPER, 48000)})
    write(folder, "celt-5ms-low", songs[:24000], 2, 5, {0: force(CELT, WIDE, 40000)})
    write(folder, "celt-2.5ms", songs[:24000], 2, 2.5, {0: force(CELT, FULL, 128000, (VBR, 0))})
    write(folder, "celt-120ms", songs, 2, 120, {0: force(CELT, FULL, 64000)})
    write(folder, "celt-loud", [3 * x for x in songs[:28800]], 2, 20, {0: force(CELT, FULL, 96000)})
    # From one model to another and back, and from stereo to mono.
    write(folder, "changes", voices, 2, 20, {
        0: force(SILK, WIDE, 24000), 6: force(CELT, FULL, 64000), 12: force(HYBRID, FULL, 48000),
        18: force(SILK, NARROW, 16000), 24: force(SILK, WIDE, 24000, (CHANNELS, 1)), 30: force(CELT, FULL, 48000),
        36: force(CELT, SUPER, 64000, (CHANNELS, 2)), 42: force(SILK, MEDIUM, 24000), 48: force(HYBRID, SUPER, 40000),
        54: force(CELT, NARROW, 32000),
    })
    write(folder, "changes-10ms", voices[:96000], 2, 10, {
        0: force(CELT, FULL, 64000), 10: force(SILK, WIDE, 30000), 20: force(HYBRID, FULL, 56000),
        30: force(CELT, FULL, 64000), 40: force(HYBRID, SUPER, 48000), 50: force(SILK, NARROW, 24000),
        60: force(SILK, WIDE, 24000), 70: force(CELT, WIDE, 32000),
    })
    splice(folder, "splices", [
        ("celt-stereo", slice(4, 8)), ("silk-16k-stereo", slice(4, 9)), ("celt-5ms-low", slice(20, 28)),
        ("hybrid-stereo", slice(4, 8)), ("silk-8k-mono", slice(60, 66)), ("celt-stereo", slice(8, 12)),
        ("hybrid-10ms", slice(20, 26)), ("celt-2.5ms", slice(20, 36)), ("silk-12k-60ms", slice(1, 3)),
        ("hybrid-stereo", slice(8, 11)), ("silk-16k-stereo", slice(8, 12)), ("celt-10ms-mono", slice(20, 25)),
    ])
    # The first of these have their channels in the order of Vorbis.
    write(folder, "surround-5.1", tones(0.3, "FL FC FR SL SR LFE".split()), 6, 20, {0: [(BITRATE, 160000)]},
          layout=(1, 4, 2, [0, 4, 1, 2, 3, 5]))
    write(folder, "surround-7.1", tones(0.3, "FL FC FR SL SR BL BR LFE".split()), 8, 20, {0: [(BITRATE, 200000)]},
          layout=(1, 5, 3, [0, 6, 1, 2, 3, 4, 5, 7]))
    write(folder, "discrete", tones(0.3, "FL FR FC".split()), 3, 40, {0: [(BITRATE, 90000)]},
          layout=(255, 2, 1, [1, 2, 0]))


main()
