#!/bin/bash
# Makes the files of this directory with FFmpeg, out of sound that is made
# here too: noise that comes and goes, tones, and clicks. The numbers are what
# is decoded of the streams that the tests write by themselves
# (`common/writer.rs`), by FFmpeg where it can.
#   cargo build --profile fast -p sonkore-ac3 --example written
# makes a program that is the only argument.
written=$(realpath "$1") || exit 1
cd "$(dirname "$0")" || exit 1

left="0.25*sin(2*PI*(200+400*t)*t)+0.2*random(0)*(0.6+0.4*sin(3*t))-0.1+0.1*random(2)+0.4*lt(mod(t,0.31),0.002)"
right="0.2*sin(2*PI*997*t)+0.2*random(1)*(0.6+0.4*cos(4*t))-0.1+0.1*random(2)+0.4*lt(mod(t,0.47),0.002)"

# NAME, the sound, its options, and those of the encoder.
make() {
    ffmpeg -v error -y -f lavfi -i "aevalsrc=exprs='$2':$3" -fflags +bitexact -flags +bitexact -c:a "${1#*.}" "${@:4}" "$1"
}

# One of every 41 samples that FFmpeg gives, in 32 bits.
reference() {
    ffmpeg -v error -drc_scale 0 -i "$1" -f f32le - |
        python3 -I -c 'import sys; d = sys.stdin.buffer.read(); sys.stdout.buffer.write(b"".join(d[i:i + 4] for i in range(0, len(d), 164)))' >"$1.f32"
}

# With bits for all the coefficients: a decoder fills the others with noise of
# its own.
options="-b:a 256k -cutoff 7000 -channel_coupling 1 -cpl_start_band 3"
make pair.ac3 "$left|$right" s=44100:d=0.7 $options
make pair.eac3 "$left|$right" s=48000:d=0.7 $options
reference pair.ac3
reference pair.eac3
# A tone in each channel, 300 Hz more in each.
tones=$(for i in 1 2 3 4 5 6; do printf '0.3*sin(2*PI*%d*t)|' $((300 * i)); done)
for name in five.ac3 five.eac3; do
    make $name "$(cut -d'|' -f1-3 <<<"$tones")|0.3*sin(2*PI*60*t)|$(cut -d'|' -f5-6 <<<"$tones")" "s=48000:d=0.3:c=5.1(side)" -b:a 384k
done

"$written" keep . 0 4 5 10 12 15 22 23 24 28 31 36 37 39 49 50 51 53
