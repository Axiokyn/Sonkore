# Third-party components

Sonkore is © Axiokyn and is licensed under the
[GNU General Public License v3.0 or later](LICENSE). It is written in Rust;
the parts below come from other projects and keep their own licenses.

## Ported into Sonkore's own code

| Component | Author | License | Where |
|---|---|---|---|
| [libhdcd](https://github.com/bp0/libhdcd) 1.4 — HDCD decoding (based on foo_hdcd), ported to Rust | Burt P and others; Chris Moeller | BSD-2-Clause (below) | `crates/hdcd` |
| WavPack decoding, written after the [WavPack](https://www.wavpack.com) library 5.9 | David Bryant | BSD-3-Clause (below) | `crates/lossless/src/wavpack.rs` |
| Monkey's Audio decoding, written after the [Monkey's Audio](https://www.monkeysaudio.com) SDK 13.73 | Matthew T. Ashland | BSD-3-Clause (below) | `crates/lossless/src/ape.rs`, `crates/lossless/src/ape/` |
| Apple Lossless decoding, written after [Apple's decoder](https://github.com/macosforge/alac) | © 2011 Apple Inc. | Apache-2.0 ([licenses/Apache-2.0.txt](licenses/Apache-2.0.txt)) | `crates/lossless/src/alac.rs` |
| Opus decoding, written after the reference decoder of [RFC 6716](https://www.rfc-editor.org/rfc/rfc6716) (with the corrections of RFC 8251), whose tables it has, and [libopus](https://opus-codec.org) for the sound after a gap | IETF Trust, Xiph.Org, Skype Limited, Octasic, Jean-Marc Valin, Timothy B. Terriberry, CSIRO, Gregory Maxwell, Mark Borgerding, Erik de Castro Lopo | BSD-3-Clause (below) | `crates/opus` |
| Vorbis decoding, written from its [specification](https://xiph.org/vorbis/doc/) and [libvorbis](https://xiph.org/vorbis/), from which the decibel table of floor 1 comes | Xiph.org Foundation | BSD-3-Clause (below) | `crates/vorbis` |
| AAC: the standard's tables (Huffman codebooks, bands, SBR, parametric stereo) and the order of the operations in SBR, parametric stereo and Main prediction, as FFmpeg has them | Oded Shimon, Maxim Gavrilov, Robert Swain, Alex Converse and others (FFmpeg) | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/aac` |
| The standard's tables for MP1, MP2 and MP3, as FFmpeg has them | The FFmpeg developers (Fabrice Bellard and others) | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/mp3` |
| TTA decoding, written after the format as FFmpeg's `tta.c` reads it | Aleksander Djuric for the format; Alex Beregszaszi (FFmpeg) for the reference implementation | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/lossless/src/tta.rs` |
| TAK decoding, written after FFmpeg's `takdec.c` | Thomas Becker for the format; Paul B Mahol (FFmpeg) for the reference implementation | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/lossless/src/tak.rs`, `crates/lossless/src/tak/` |
| TrueHD and MLP decoding, written after FFmpeg's `mlpdec.c` | Ian Caulfield (FFmpeg) for the reference implementation | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/lossless/src/mlp.rs` |
| Musepack's tables, and its decoding as FFmpeg's `mpc7.c` and `mpc8.c` have it | The Musepack developers for the format; Konstantin Shishkov (FFmpeg) | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/musepack` |
| AC-3 and E-AC-3: the standard's tables (ETSI TS 102 366), the bit allocation and the decoding of E-AC-3's extensions, as FFmpeg has them; the vectors of the hybrid transform, from the standard itself (V1.4.1, tables E.3.1 to E.3.7) | Fabrice Bellard, Kartikey Mahendra BHATT, Bartlomiej Wolowiec and Justin Ruggles (FFmpeg) | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/ac3` |
| DTS and its extensions: the tables, the fixed point synthesis and the low bit rate decoding, as FFmpeg has them | foo86, Gildas Bazin, Benjamin Larsson and Konstantin Shishkov (FFmpeg) | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/dts` |
| WMA, WMA Pro, WMA Lossless, WMA Voice and ASF: the tables and the decoding, as FFmpeg has them | Fabrice Bellard, Baptiste Coudurier, Benjamin Larsson, Ulion, Sascha Sommer, Andreas Öman, Mashiat Sarker Shakkhar, Ronald S. Bultje, Vladimir Voroshilov and Reynaldo H. Verdejo Pinochet (FFmpeg) | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/wma` |
| DST decoder, written after ISO/IEC 14496-3 subpart 10 and the layout read by FFmpeg's `dstdec.c` | Peter Ross (FFmpeg) for the reference implementation | LGPL-2.1-or-later ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)), used under the GPL | `crates/dsd/src/dst.rs` |
| Headphone crossfeed, after [bs2b](https://bs2b.sourceforge.net) — Bauer stereophonic-to-binaural filter, same coefficients and presets | Boris Mikhaylov | MIT (below) | `crates/dsp/src/crossfeed.rs` |
| Interface icons, based on [Feather Icons](https://feathericons.com) | Cole Bemis | MIT (below) | `crates/app/icons` |

## The Axiokyn SDK

The interface, the windows, the pictures and what talks to the desktop come
from the [Axiokyn SDK](https://github.com/Axiokyn/Axiokyn-SDK), also ©
Axiokyn and GPL-3.0-or-later. What it takes from others (Unicode's tables,
HarfBuzz's rules, Wayland's protocols, WebP's tables, the fonts) is in its own
`THIRD-PARTY.md`, which the packages carry as `THIRD-PARTY-SDK.md`.

## Rust crates built into the app

The app is built from 50 crates (Linux and Windows together, each version
counted). Their copyright notices and license texts are in
[licenses/crates.txt](licenses/crates.txt), written by `tools/licenses.py`,
which the packages carry. They are used under these licenses, all compatible
with the GPL-3.0: MIT, Apache-2.0, BSD-3-Clause, ISC, Unicode-3.0 and
CDLA-Permissive-2.0 (the root certificates of `webpki-roots`).

## ASIO

ASIO is a trademark and software of Steinberg Media Technologies GmbH.
Sonkore does not include Steinberg's SDK: `crates/engine/src/output/asio.rs`
declares the driver interface (types, constants and the IASIO call table)
from its published binary layout, and the drivers are the ones installed on
the user's computer.

## In the AppImage only

The AppImage starts with AppImage's own
[type 2 runtime](https://github.com/AppImage/type2-runtime), unchanged, a
separate program that mounts the file and starts Sonkore. It is the only part
that comes already built.

| Component | License |
|---|---|
| [type2-runtime](https://github.com/AppImage/type2-runtime) | MIT |
| [libfuse](https://github.com/libfuse/libfuse) | LGPL-2.1 ([licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)) |
| [squashfuse](https://github.com/vasi/squashfuse) | BSD-2-Clause |
| [Zstandard](https://github.com/facebook/zstd) | BSD-3-Clause |
| [zlib](https://zlib.net) | Zlib |
| [musl](https://musl.libc.org) | MIT |
| [mimalloc](https://github.com/microsoft/mimalloc) | MIT |

## Used at run time

| Component | License | Notes |
|---|---|---|
| [alsa-lib](https://www.alsa-project.org) | LGPL-2.1-or-later | Linux only, loaded from the system (also by the AppImage): ALSA output and the DAC's volume control |
| [fontconfig](https://www.freedesktop.org/wiki/Software/fontconfig/) | MIT-style (HPND) | Linux only, loaded from the system (also by the AppImage): finds the system's fonts |
| [PipeWire](https://pipewire.org) | MIT | Linux only, `libpipewire-0.3` loaded from the system when present |
| [AutoEq](https://github.com/jaakkopasanen/AutoEq) by Jaakko Pasanen | MIT | Headphone correction profiles, downloaded only when you search for them |
| [MusicBrainz](https://musicbrainz.org) and [Cover Art Archive](https://coverartarchive.org) | Web services (CC0 data; each cover belongs to its rights holder) | Only with "Missing covers" turned on (off by default): the album is looked up by artist and album name and its cover is kept in Sonkore's cache, for personal use |

## Methods

The PCM-to-DSD modulator (`crates/dsd/src/sigma_delta.rs`) uses noise
transfer functions designed with the published procedure of R. Schreier's
Delta-Sigma Toolbox (`synthesizeNTF`: optimised zeros, out-of-band gain 1.5);
the coefficients were computed for Sonkore, no Toolbox code is included. The
F-weighted noise-shaping dither (`crates/engine/src/quantize.rs`) uses the
9-tap error-feedback coefficients published by Wannamaker (as used in SoX).

## Fonts

The interface fonts come with the SDK and are distributed under the SIL Open
Font License 1.1; each font's license is in the SDK's
`crates/kit/fonts/<font>/OFL.txt`, and in the packages.

| Font | Copyright |
|---|---|
| Inter (the default) | © 2016 The Inter Project Authors — https://github.com/rsms/inter |
| Manrope | © 2019 The Manrope Project Authors — https://github.com/google/fonts/tree/main/ofl/manrope |
| Plus Jakarta Sans | © 2020 The Plus Jakarta Sans Project Authors — https://github.com/tokotype/PlusJakartaSans |
| Figtree | © 2022 The Figtree Project Authors — https://github.com/erikdkennedy/figtree |
| Outfit | © 2021 The Outfit Project Authors — https://github.com/Outfitio/Outfit-Fonts |
| DM Sans | © 2014 The DM Sans Project Authors — https://github.com/googlefonts/dm-fonts |
| Nunito Sans | © 2016 The Nunito Sans Project Authors — https://github.com/Fonthausen/NunitoSans |
| Rubik | © 2015 The Rubik Project Authors — https://github.com/googlefonts/rubik |
| Sora (the sidebar's wordmark only) | © 2019 The Sora Project Authors — https://github.com/sora-xor/sora-font |

## libhdcd license

```
libhdcd:
 Copyright (c) 2016, Burt P and others (see libhdcd/AUTHORS),
 based on foo_hdcd by Chris Moeller (see below),
 All rights reserved.

 Redistribution and use in source and binary forms, with or without
 modification, are permitted provided that the following conditions are met:

 1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
 2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

 THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
 ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
 WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
 DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
 ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
 (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
 LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
 ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
 (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
 SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

Original HDCD decoder from foo_hdcd:
 Copyright (c) 2010, Chris Moeller,
 All rights reserved.
 Optimizations by Gumboot

 Redistribution and use in source and binary forms, with or without
 modification, are permitted provided that the following conditions are met:

 1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
 2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

 THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
 ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
 WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
 DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
 ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
 (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
 LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
 ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
 (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
 SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## WavPack license

```
                  Copyright (c) 1998 - 2025 David Bryant
                          All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

    * Redistributions of source code must retain the above copyright notice,
      this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above copyright notice,
      this list of conditions and the following disclaimer in the
      documentation and/or other materials provided with the distribution.
    * Neither the name of the copyright holder nor the names of its
      contributors may be used to endorse or promote products derived from
      this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Monkey's Audio license

```
Monkey's Audio License Agreement (3 clause BSD)

Copyright 2000-2027 Matthew T. Ashland. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1) Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
2) Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3) Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE FOR ANY
DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Opus license

```
Copyright 1994-2011 IETF Trust, Xiph.Org, Skype Limited, Octasic,
                    Jean-Marc Valin, Timothy B. Terriberry,
                    CSIRO, Gregory Maxwell, Mark Borgerding,
                    Erik de Castro Lopo. All rights reserved.

This file is extracted from RFC6716. Please see that RFC for additional
information.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

- Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

- Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

- Neither the name of Internet Society, IETF or IETF Trust, nor the
names of specific contributors, may be used to endorse or promote
products derived from this software without specific prior written
permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Vorbis license

```
Copyright (c) 2002-2020 Xiph.org Foundation

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

- Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

- Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

- Neither the name of the Xiph.org Foundation nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## bs2b license (crossfeed)

```
Copyright (c) 2005 Boris Mikhaylov

Permission is hereby granted, free of charge, to any person obtaining
a copy of this software and associated documentation files (the
"Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to
the following conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

## Feather Icons license

```
The MIT License (MIT)

Copyright (c) 2013-2023 Cole Bemis

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
