# Building Sonkore

[← Back](../README.md)

Sonkore is written in Rust (stable toolchain, edition 2024). Its interface is
drawn by the [Axiokyn SDK](gui.md), which has to be beside it. Install Rust
with [rustup](https://rustup.rs) and clone both:

```sh
git clone https://github.com/Axiokyn/Axiokyn-SDK
git clone https://github.com/Axiokyn/Sonkore
cd Sonkore
```

## Linux

```sh
# Debian / Ubuntu
sudo apt install pkg-config libasound2-dev
# Fedora
sudo dnf install pkgconf-pkg-config alsa-lib-devel

cargo build --release -p sonkore
target/release/sonkore
```

Nothing else is needed to build: Wayland's or X11's libraries, xkbcommon,
fontconfig and `libpipewire-0.3` are loaded at run time. Every format is decoded by Sonkore itself. (Some tests compare
its decoders with the `ffmpeg` command's; the program never uses it.)

For day-to-day work, `cargo build -p sonkore` (the dev profile is optimized
enough to play music) and `--profile fast` (optimized, without the release
profile's fat LTO) build in seconds; `--release` takes a few minutes.

## Windows

With the MSVC toolchain (Visual Studio Build Tools, "Desktop development with
C++"):

```powershell
cargo build --release -p sonkore
target\release\sonkore.exe
```

The C runtime is linked statically (`.cargo/config.toml`): the `.exe` runs on
a clean Windows 10/11 with nothing else installed.

From Linux, `tools/check-windows.sh` type-checks the whole workspace for
Windows (it downloads the Windows standard library once).

## Tests

```sh
tests/make_corpus.sh "$PWD/target/test-corpus"   # needs ffmpeg and flac
SONKORE_TEST_CORPUS="$PWD/target/test-corpus" \
ALSA_CONFIG_PATH="$PWD/tests/pipewire/alsa-null.conf" \
cargo test --workspace
```

Without the corpus, the tests that need audio files are skipped.
`ALSA_CONFIG_PATH` points ALSA's default device at a null sink, so nothing
reaches your speakers. Optional extras:

- `tools/lossless-matrix.py` compresses recordings of every kind with each
  setting of the official WavPack, Monkey's Audio and TTA encoders that are
  installed, and checks that `crates/lossless` gives them back bit by bit;
  `SONKORE_LOSSLESS_DAMAGE=2000 cargo test -p sonkore-lossless` tries many
  more damaged files than usual.
- libhdcd's test files (the `test/` folder of
  [libhdcd](https://github.com/bp0/libhdcd)) in `target/test-corpus/libhdcd/`
  check the HDCD decoder against the md5 sums libhdcd expects.
- `crates/dsd/tests/reference/make_reference.sh DIR`, then
  `SONKORE_DSD_CORPUS=DIR`, compares DSD and DST decoding with FFmpeg.
- The less common formats' tests (`tests/formats.rs` of the engine and of the
  library) use the corpus's `ffmpeg/` folder, and check nothing without it.
- `tests/pipewire/run.sh` runs a small PipeWire daemon of its own with a null
  sink, to test the PipeWire output without touching the desktop's sound.

`tools/check.sh` runs everything before a release: build, tests, untranslated
texts, the interface's views drawn offscreen against a baseline
(`tools/ui-tour.sh`) and the real window driven in a headless Wayland
compositor (`tools/ui-live.py`).

## AppImage (Linux, any distribution)

```sh
packaging/appimage.sh [--fast] [runtime]
# -> dist/Sonkore-x86_64.AppImage (+ .sha256)
```

`runtime` is an AppImage type 2 runtime (from
[type2-runtime](https://github.com/AppImage/type2-runtime/releases)) or any
type 2 AppImage to take it from; the squashfs is written by `tools/mkappimage`,
no appimagetool needed. The binary depends on the glibc it was built with: the
published AppImage is built on AlmaLinux 9 (glibc 2.34).

## Published packages

`.github/workflows/build.yml` builds and tests on Linux and Windows, checks
the AppImage on six distributions and, on a `v*` tag or a commit marked
`[release]`, publishes `Sonkore-x86_64.AppImage` and `Sonkore-windows-x64.zip`
as a GitHub release named after the version in `Cargo.toml`. A published
version is never replaced: raise the version first.

## Translations

The interface texts are translated in `i18n/<lang>.po` (gettext; Spanish,
Brazilian Portuguese, French, German, Italian), with `{0}`
placeholders; `crates/ui/build.rs` bundles them into the app. After changing interface text, add the
translations to `i18n/translations_*.py` and run `python3 i18n/update.py`;
`tools/untranslated-texts.py` lists what is missing.

## Registering Sonkore with the desktop (Linux)

```sh
packaging/linux/install-user.sh [path/to/sonkore]   # default: target/release/sonkore
```

adds the menu entry and icons for your user, so the dock shows the right icon
and the media controls find the app.

## Code layout

| Crate | What it holds |
|---|---|
| `crates/core` | Settings (`sonkore.conf`), paths, shared types |
| `crates/engine` | The player, gapless, the signal path, outputs (ALSA, PipeWire, WASAPI) |
| `crates/media` | Opens any music file: the containers, and the decoder each one needs |
| `crates/dsp` | Convolution, crossfeed, limiter, resampling, test signals |
| `crates/eq` | Equalizer (graphic, parametric, linear phase), AutoEQ |
| `crates/stretch` | Pitch, tempo and rate: a phase vocoder and a resampler |
| `crates/dsd` | DSF/DFF and DST decoding, DSD → PCM, the sigma-delta modulator |
| `crates/lossless` | FLAC, ALAC, WavPack, Monkey's Audio, TTA and Wave64 decoding |
| `crates/aac`, `crates/mp3`, `crates/vorbis`, `crates/opus` | A decoder each |
| `crates/fft` | The Fourier and cosine transforms that decoders and filters use |
| `crates/hdcd` | HDCD decoding (a port of libhdcd) and CUE sheets |
| `crates/library` | Scanning and watching folders, tags, covers, loudness, playlists |
| `crates/platform` | MPRIS, tray, single instance, ALSA mixer, device reservation (Linux) and their Windows counterparts |
| `crates/app` | The interface (`ui/*.ui`, `icons/`) and what ties it to the engine |
| `crates/ui` | The interface made from those files for the engine |
| `../Axiokyn-SDK` | [The interface's engine](gui.md), and what prepares the design files for it |
| `vendor/zbus` | D-Bus for the tests of `crates/platform`, with small changes (marked "Sonkore:") |
| `tools/` | Checks, screenshots, the headless compositor, the AppImage writer |
