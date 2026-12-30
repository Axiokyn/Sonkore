# Sonkore's interface

[← Back](building.md)

Sonkore's interface is designed in `crates/app/ui/*.ui`, and compiled and
drawn by the [Axiokyn SDK](https://github.com/Axiokyn/Axiokyn-SDK), the engine
that Axiokyn's apps share. How the engine works and everything a design can
have is in the SDK's `docs/gui.md`; the pieces it brings made, in its
`docs/components.md`.

The SDK has to be beside this folder, as `../Axiokyn-SDK`: `Cargo.toml` and
the designs name it by that path.

## What Sonkore takes from it

| Part of the SDK | What for |
|---|---|
| `axiokyn-gui-build` | Compiles the designs, from `crates/ui/build.rs` |
| `axiokyn-gui` | The windows, and everything drawn in them; keyboard, clipboard, dragged files, screen readers |
| `axiokyn-kit` | The interface's fonts, the widths of texts, moving and resizing the windows, the system's file chooser, folders that are watched |
| `axiokyn-base` | D-Bus (media controls, tray, one instance, device reservation), covers (JPEG, PNG, WebP, GIF, BMP), files and signals of the system |

Its designs are Sonkore's own (`crates/app/ui`), not the kit's: only the fonts
come from there.

## What Sonkore does by itself

What the SDK does not have: audio (ALSA, PipeWire, WASAPI, ASIO), every
decoder, HTTPS (`ureq`), JSON (`serde_json`), and small things such as SHA-1
(`crates/core/src/sha1.rs`) and the library's folders on Linux
(`crates/library/src/watch/linux.rs`: one inotify for all of them, up to
thousands, following links).

What could do harm if it were wrong stays in crates that many people look at:
HTTPS and HTTP (`ureq`, `rustls`; Windows' own on Windows), JSON, and what
calls the system (`libc`, `windows`, `alsa`). What reads files or messages from
others with code of ours has no `unsafe` and a limit of its own: covers of up
to 50 million pixels, 64 MB for a D-Bus message.

## How it is checked

By comparison: a change is compared with the build from before, with
`tools/gui-tour.py` for views and `tools/gui-film.py` for animations frame by
frame; and the window scenarios (`tools/ui-live.py`) run on every check. The
engine has tests of its own, in the SDK. A change to the SDK reaches Sonkore
the next time it is built.
