#!/usr/bin/env bash
# The interface's views, rendered offscreen (no window, no display, no
# permission prompt) and compared with the last accepted ones:
#   tools/ui-tour.sh                  build (dev) + every view
#   tools/ui-tour.sh tracks settings  only those views
#   tools/ui-tour.sh --base           accept the current captures as the base
#   tools/ui-tour.sh --list           list the views
#   tools/ui-tour.sh --sheet          every capture on one 1500 px sheet
# Captures: target/ui-tour/captures/<view>.png. What changed against
# target/ui-tour/base: crops (before above, now below) in target/ui-tour/changes/
# — look at those, not at the full captures.
# The profile (settings, a tagged test library, covers) lives in
# target/ui-tour/profile and is made once (ffmpeg); delete it to remake it.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/.." && pwd)"
out="$root/target/ui-tour"
profile="$out/profile"
bin="$root/target/debug/sonkore"

# name | environment (SONKORE_* hooks: see screenshot.rs, controller.rs, pages.rs)
views=(
    "tracks|SONKORE_START_PAGE=tracks"
    "playing|SONKORE_START_PAGE=playing"
    "favorites|SONKORE_START_PAGE=favorites"
    "albums|SONKORE_START_PAGE=albums"
    "album|SONKORE_START_PAGE=albums SONKORE_OPEN_ALBUM=0"
    "artists|SONKORE_START_PAGE=artists SONKORE_BROWSE=0"
    "genres|SONKORE_START_PAGE=genres"
    "folders|SONKORE_START_PAGE=folders"
    "queue|SONKORE_START_PAGE=queue"
    "menu-track|SONKORE_START_PAGE=tracks SONKORE_SHOW=track"
    "menu-sort|SONKORE_START_PAGE=tracks SONKORE_SHOW=sort"
    "menu-columns|SONKORE_START_PAGE=tracks SONKORE_SHOW=columns"
    "outputs|SONKORE_START_PAGE=tracks SONKORE_SHOW=outputs"
    "volume|SONKORE_START_PAGE=tracks SONKORE_SHOW=volume"
    "tracks-150|SONKORE_START_PAGE=tracks SONKORE_SCREENSHOT_SCALE=1.5"
    "tracks-small|SONKORE_START_PAGE=tracks SONKORE_SCREENSHOT_SIZE=900x560"
    "settings|SONKORE_SCREENSHOT_WINDOW=settings"
    "equalizer|SONKORE_SCREENSHOT_WINDOW=equalizer"
    "pitch|SONKORE_SCREENSHOT_WINDOW=pitch"
    "mini|SONKORE_START_PAGE=tracks XDG_CONFIG_HOME=$profile/config-mini SONKORE_SCREENSHOT_SIZE=480x160"
)

case "${1:-}" in
--sheet)
    python3 "$here/ui-diff.py" --sheet "$out/captures" "$out/sheet.png"
    exit 0 ;;
--list) for v in "${views[@]}"; do echo "${v%%|*}"; done; exit 0 ;;
--base)
    rm -rf "$out/base" && mkdir -p "$out/base" && cp "$out"/captures/*.png "$out/base/"
    echo "base: $(ls "$out/base" | wc -l) captures"
    exit 0 ;;
esac
wanted=("$@")

make_profile() {
    local music="$profile/music" tmp="$profile/tmp"
    rm -rf "$profile" && mkdir -p "$music" "$tmp" "$profile/config/sonkore" "$profile/data" "$profile/cache"
    ff() { ffmpeg -nostdin -loglevel error -y "$@"; }
    local colors=(3a6ea5 a5523a 4f8a3a 8a3a7d) albums=("Light of the North" "City Noise" "Verdigris" "Night Without End")
    local artists=("Aurora South" "Loud Noises" "Aurora South" "Moon Tide") genres=(Pop Rock Ambient Jazz)
    for a in 0 1 2 3; do
        ff -f lavfi -i "color=c=0x${colors[$a]}:s=300x300" -frames:v 1 "$tmp/cover$a.png"
        for t in 1 2 3; do
            local f="$music/${albums[$a]}/0$t.flac"
            mkdir -p "$(dirname "$f")"
            ff -f lavfi -i "sine=frequency=$((220 * t + 110 * a)):sample_rate=44100:duration=$((2 + t))" -ac 2 \
                -i "$tmp/cover$a.png" -map 0:a -map 1:v -c:a flac -c:v png -disposition:v attached_pic \
                -metadata title="Track $((a * 3 + t)) of ${albums[$a]}" -metadata artist="${artists[$a]}" \
                -metadata album="${albums[$a]}" -metadata genre="${genres[$a]}" -metadata track="$t" \
                -metadata date="$((2019 + a))" "$f"
        done
    done
    rm -rf "$tmp"
    cat > "$profile/config/sonkore/sonkore.conf" <<EOF
[library]
onlineCovers=false
rescanOnStartup=false
watchFolders=false

[ui]
startPage=tracks
trayIcon=false
EOF
    XDG_CONFIG_HOME="$profile/config" XDG_DATA_HOME="$profile/data" XDG_CACHE_HOME="$profile/cache" \
        "$root/target/debug/examples/scan" "$profile/data/sonkore" "$profile/config/sonkore/sonkore.conf" "$music" >/dev/null
}

start=$SECONDS
cargo build --quiet --manifest-path "$root/Cargo.toml" -p sonkore
[ -d "$profile/data/sonkore" ] || {
    cargo build --quiet --manifest-path "$root/Cargo.toml" -p sonkore-library --example scan
    make_profile
}
# The mini player's profile, made again every time (a profile made before
# keeps working): the mini player without its list, 480x160.
mkdir -p "$profile/config-mini/sonkore"
sed 's/^\[ui\]$/[ui]\ncompactMode=true\ncompactPlaylist=false/' "$profile/config/sonkore/sonkore.conf" > "$profile/config-mini/sonkore/sonkore.conf"
built=$SECONDS

mkdir -p "$out/captures" "$profile/cache/fontconfig"
rm -rf "$out/changes" && mkdir -p "$out/changes"
jobs=()
for v in "${views[@]}"; do
    name="${v%%|*}"
    if [ ${#wanted[@]} -gt 0 ] && [[ ! " ${wanted[*]} " == *" $name "* ]]; then continue; fi
    jobs+=("$name|${v#*|}")
done
[ ${#jobs[@]} -gt 0 ] || { echo "no view with that name (--list)"; exit 1; }
printf '%s\n' "${jobs[@]}" | xargs -P "$(nproc)" -I{} bash -c '
    name="${1%%|*}"; envs="${1#*|}"
    env -i HOME="$HOME" PATH="$PATH" LANG=es_AR.UTF-8 \
        XDG_CONFIG_HOME="$2/config" XDG_DATA_HOME="$2/data" XDG_CACHE_HOME="$2/cache" \
        ALSA_CONFIG_PATH=/dev/null SONKORE_ASOUND_ROOT="$5/tests/asound" $envs SONKORE_SCREENSHOT="$3/captures/$name.png" "$4" \
        >"$3/captures/$name.log" 2>&1 || echo "FAILED $name (see $3/captures/$name.log)"
' _ {} "$profile" "$out" "$bin" "$root"
python3 "$here/ui-diff.py" "$out/base" "$out/captures" "$out/changes" "${jobs[@]%%|*}"
echo "build $((built - start)) s, captures $((SECONDS - built)) s"
