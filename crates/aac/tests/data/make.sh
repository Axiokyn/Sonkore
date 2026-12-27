#!/bin/bash
# Makes the files of this directory with FFmpeg, out of sound that is made
# here too: noise that comes and goes, tones, and clicks. SBR, parametric
# stereo and the prediction of Main and LTP are added by chance with
#   cargo build --profile fast -p sonkore-aac --example matrix
# whose program is the only argument.
matrix=$(realpath "$1") || exit 1
cd "$(dirname "$0")" || exit 1

left="0.25*sin(2*PI*(200+400*t)*t)+0.2*random(0)*(0.6+0.4*sin(3*t))-0.1+0.5*lt(mod(t,0.31),0.002)"
right="0.2*sin(2*PI*997*t)+0.2*random(1)*(0.6+0.4*cos(4*t))-0.1+0.5*lt(mod(t,0.47),0.002)"

# NAME, the sound, its options, and those of the encoder.
make() {
    ffmpeg -v error -y -f lavfi -i "aevalsrc=exprs='$2':$3" -c:a aac -fflags +bitexact -flags +bitexact "${@:4}" "$1"
}

# One of every 41 samples that FFmpeg gives, in 32 bits.
reference() {
    ffmpeg -v error -flags2 +skip_manual -i "$1.aac" -f f32le - |
        python3 -I -c 'import sys; d = sys.stdin.buffer.read(); sys.stdout.buffer.write(b"".join(d[i:i + 4] for i in range(0, len(d), 164)))' >"$1.f32"
}

make noise.aac "$left|$right" s=44100:d=2.5 -b:a 64k -aac_pns 1
make pair.aac "$left|$right" s=22050:d=2.1 -b:a 40k -aac_pns 0
make one.aac "$left" s=24000:d=2 -b:a 24k -aac_pns 0
# A tone in each channel, 300 Hz more in each.
tones=$(for i in 1 2 3 4 5 6 7 8; do printf '0.3*sin(2*PI*%d*t)|' $((300 * i)); done)
make surround.aac "$(cut -d'|' -f1-3 <<<"$tones")|0.3*sin(2*PI*60*t)|$(cut -d'|' -f5-6 <<<"$tones")" s=48000:d=0.3:c=5.1 -b:a 192k
make wide.aac "$(cut -d'|' -f1-3 <<<"$tones")|0.3*sin(2*PI*60*t)|$(cut -d'|' -f5-8 <<<"$tones")" s=48000:d=0.3:c=7.1 -b:a 256k

"$matrix" write main 1 pair.aac main.aac
"$matrix" write ltp 1 pair.aac ltp.aac
"$matrix" write sbr 3 pair.aac sbr.aac
"$matrix" write ps 2 one.aac ps.aac
"$matrix" write phases 5 one.aac phases.aac
for name in pair ltp sbr ps; do
    reference $name
done
