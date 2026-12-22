# Sonkore: status and pending work

A hi-fi player in Rust with a Slint interface, for Linux and Windows. The
engine (threads, signal chain, constants, configuration keys) is described
in `docs/engine.md`; the features, in `docs/features.md`; how to build and
test, in `docs/building.md`.

## Done

- **Engine:** decoding with Symphonia (FLAC, WAV, AIFF, CAF, MP3, AAC/ALAC in
  MP4, Vorbis, MKV) and with FFmpeg, loaded at run time if it is installed
  (Opus, APE, WavPack, TTA, TAK, Musepack, WMA, Wave64, AC-3, DTS;
  `crates/ffmpeg`), bit-exact and with sample-exact seeks (tested with FFmpeg
  6.1, 7.0, 7.1 and 8, `tools/ffmpeg-versions.sh`; FFmpeg 5 only against its
  headers, it is not on PyPI any more); gapless with an exact join (MP4 edit
  list, real length of AIFF); lock-free ring; 8 ms anti-click fade with
  dither; bit-perfect block by block.
- **Outputs:** direct ALSA (`alsa|hw:…`: S32 / S24 / S24_3 / S16, 40 ms × 3
  periods), native PipeWire loaded at run time (it follows the track's sample
  rate, stream volume at 100 %) and WASAPI shared and exclusive on Windows.
  Multichannel in each output's order (on ALSA, the card's channel map: it is
  chosen or reordered, without mixing). The device thread asks rtkit (or its
  portal in Flatpak) for real-time priority. The PipeWire volume is that of
  the sink the stream is linked to (for example, Easy Effects').
- **DSP:** graphic and parametric equalizer (Vicanek/RBJ design, Newton fit
  for the graphic one, linear phase), AutoEQ, convolution, crossfeed (bs2b),
  true-peak limiter, headroom, ReplayGain, resampling and oversampling with
  rubato, quantizer with dither and noise shaping; SoundTouch ported (pitch,
  tempo, speed); HDCD (libhdcd ported).
- **DSD:** DSF/DFF and DST, native output and DoP, DSD→PCM, PCM→DSD
  (8th-order sigma-delta modulator, DSD64 to DSD512, native or DoP).
- **Library:** folder scanning and watching, tags, covers (from the internet
  too), EBU R128 loudness, CUE, playlists; `library.json`, `favorites.json`,
  `playlists.json` and `sonkore.conf` in the same format as always, so an
  existing installation opens without losing anything.
- **Platform:** MPRIS, tray, single instance, ALSA mixer, PipeWire volume,
  DAC reservation (ReserveDevice1); on Windows, the system's media controls,
  tray, single instance over a named pipe and the device's volume
  (`IAudioEndpointVolume`).
- **Interface:** main window, every page, mini player, Settings, equalizer,
  pitch and tempo, menus, themes, visualizer, backdrops and interface scale;
  5 languages (`i18n/<language>.po`). Genre → Artist → Album filters above
  Tracks (`ui/trackBrowser`). Files and folders dropped on the window (X11,
  Windows and macOS through winit; Wayland with a `wl_data_device` of its
  own, `dropped.rs`).
- **Delivery:** AppImage (`packaging/appimage.sh`, without appimagetool: the
  runtime is `target/appimage-runtime-x86_64` and the squashfs is written by
  `tools/mkappimage`), Flatpak (`packaging/flatpak`, freedesktop runtime
  25.08, which brings the full FFmpeg with `codecs-extra`) and a Windows zip.
  The two Linux packages install the same files
  (`packaging/linux/install-files.sh`). The CI (`.github/workflows/build.yml`)
  builds and tests on Linux and Windows, makes the AppImage on AlmaLinux 9
  (glibc 2.34), tests it on Ubuntu 22.04 and 24.04, Debian 12, Fedora, Arch
  and openSUSE, and publishes with `[release]` or a `v*` tag.

## Pending

- **Engine:**
  - multichannel in WASAPI exclusive: the WAVE mask is asked for (5.1 =
    0x3F); a device that only takes the side-speakers one (0x60F) is untested.
- **From the 2026-11-24 audit, not done:**
  - the outputs menu lists the devices on the interface thread (7 ms in the
    test). A cache will not do as it is: /dev/snd does not tell about the
    outputs that only exist in PipeWire (Bluetooth);
  - the design of the linear-phase EQ (up to 4 s at 384 kHz) runs on the
    audio thread: it already reuses buffers and is spaced out, moving it to
    another thread is still to do;
  - with a buffer longer than a short track (2000 ms), that join is not
    gapless (the engine reaches the end before `set_next`).
- **Windows:** it builds and runs in the CI (with all the tests since
  2026-11-25); still to confirm are WASAPI exclusive, ASIO (PCM, DoP and
  native DSD; `output/asio.rs`, only tested with a fake driver) and the
  device's volume with real DACs, and whether a music folder can be renamed
  in Explorer while Sonkore watches it (a test could not rename it: "Access
  is denied").
- **Delivery:**
  - Flatpak: the CI job (`flatpak`, like the one of the C++ version: it
    builds it, installs it and leaves it running for 20 s in Xvfb) has not
    run with Rust yet. Flathub would also need the crates listed
    (flatpak-cargo-generator) instead of `--share=network`;
  - before publishing: raise the version in `Cargo.toml` and add the entry
    to the metainfo's `<releases>`;
  - the local AppImage uses the system's glibc (2.44): to hand it out, use
    the CI's.

## Patched dependencies

`vendor/` (`[patch.crates-io]`; the changes carry "Sonkore:" comments):
`softbuffer` (ARGB buffers on Wayland: transparent corners),
`i-slint-backend-winit` (`SLINT_SCALE_FACTOR_MULTIPLIER` multiplies the
screen's scale; fill of the last row/column at fractional scales),
`i-slint-renderer-software` (edges on whole screen pixels), `i-slint-core`
(more dirty areas per frame) and `parley` (vertical metrics rounded to
logical pixels). They have to be applied again when Slint is updated; the
details are in each patch's "Sonkore:" comments.
