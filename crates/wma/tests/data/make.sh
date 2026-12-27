#!/bin/bash
# Makes the files of this directory. No encoder at hand writes most of what WMA
# can have, so the tests of the crate itself make streams by chance; FFmpeg
# makes the two that are of real sound, and says how all of them sound.
cd "$(dirname "$0")" || exit 1

cargo test --offline -q --profile fast -p sonkore-wma --lib -- --ignored write_the || exit 1

# Something that never repeats, for its place in time to be sure, and clicks.
# The tests know it too.
left="0.25*sin(2*PI*(200+400*t)*t)+0.5*lt(mod(t,0.31),0.002)"
right="0.2*sin(2*PI*997*t)+0.2*sin(2*PI*(3000-500*t)*t)"

# NAME, the sound, its options, and those of the encoder.
make() {
    ffmpeg -v error -y -f lavfi -i "aevalsrc=exprs='$2':$3" -fflags +bitexact -flags +bitexact "${@:4}" "$1"
}
make made-1.wma "$left|$right" s=44100:d=1.1 -c:a wmav1 -b:a 64k
make made-2.wma "$left|$right" s=48000:d=1.1 -c:a wmav2 -b:a 64k

# What FFmpeg makes of a file, for a program that takes it. It complains of the
# end of WMA Lossless, where nothing is missing.
sound() {
    ffmpeg -v fatal -flags2 +skip_manual -i "$1" -f "$2" -
}

# One of every so many samples, in 32 bits.
few='
import sys
every, data = 4 * int(sys.argv[1]), sys.stdin.buffer.read()
sys.stdout.buffer.write(b"".join(data[i:i + 4] for i in range(0, len(data), every)))'
for name in standard-?.wma made-?.wma pro-*.wma voice-?.wma; do
    name=${name%.wma}
    every=61
    [[ $name == [ms]* ]] && every=331
    sound "$name.wma" f32le | python3 -I -c "$few" $every >"$name.f32"
done

# All the samples, in a number (FNV-1a of 64 bits, sample by sample).
number='
import sys
name, channels, skip = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
data, result = memoryview(sys.stdin.buffer.read()).cast("I"), 0xCBF29CE484222325
data = data[channels * skip:]
for sample in data:
    result = (result ^ sample) * 0x100000001B3 % 2 ** 64
print(name, len(data) // channels, f"{result:016x}")'
for one in "16 2 0" "24 2 0" "old 1 0" "5.1 6 100" "measured 2 0"; do
    # FFmpeg does not leave out the frames of the start that the stream says.
    read -r name channels skip <<<"$one"
    sound "lossless-$name.wma" s32le | python3 -I -c "$number" "lossless-$name.wma" "$channels" "$skip"
done >lossless.txt
