# Third-party notices

mu itself is MIT licensed (see `LICENSE`). The release binary statically links many open-source Rust crates
(see `Cargo.lock`), each under its own license. `THIRD_PARTY_LICENSES.txt` holds their license texts. The pieces
below need an explicit notice.

## gpui and gpui-kit (Apache-2.0)

mu's UI is built on `gpui-pre` (a packaging of Zed's GPUI) and `gpui-kit` / `gpui-base` /
`gpui-component`, all licensed under the Apache License, Version 2.0
(<https://www.apache.org/licenses/LICENSE-2.0>). The published crates ship `LICENSE-APACHE` and no separate
NOTICE file. The full license text is in `THIRD_PARTY_LICENSES.txt`.

Two of those crates are kept in this repository with changes (listed above `[patch.crates-io]` in `Cargo.toml`),
each with its license: `vendor/gpui-pre/LICENSE-APACHE` and `vendor/gpui-pre-windows/LICENSE-APACHE`.

## Zstandard (BSD-3-Clause), via zstd / zstd-safe / zstd-sys

Stream compression for the phone link uses `zstd` 0.13.6, `zstd-safe` 7.4.2, and `zstd-sys` 2.2.1+zstd.1.6.0
(BSD-3-Clause, Copyright (c) 2026 Alexandre Bury), which bundles the Zstandard 1.6.0 C library (Copyright (c)
Meta Platforms, Inc. and affiliates, <https://github.com/facebook/zstd>, dual-licensed BSD-3-Clause / GPL-2.0
and used by mu under the 3-clause BSD license; legacy decoders Copyright (C) 2013-2016 Yann Collet under
BSD-2-Clause). The full license texts are in `THIRD_PARTY_LICENSES.txt`.

## Lucide icons (ISC and MIT), via gpui-kit-assets

The icon set bundled by `gpui-kit-assets` 0.12.0 is Lucide. Its `LICENSE-LUCIDE` reads:

    ISC License
    
    Copyright (c) 2026 Lucide Icons and Contributors
    
    Permission to use, copy, modify, and/or distribute this software for any
    purpose with or without fee is hereby granted, provided that the above
    copyright notice and this permission notice appear in all copies.
    
    THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
    WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
    MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
    ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
    WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
    ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
    OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
    
    ---
    
    The following Lucide icons are derived from the Feather project:
    
    airplay, alert-circle, alert-octagon, alert-triangle, aperture, arrow-down-circle, arrow-down-left, arrow-down-right, arrow-down, arrow-left-circle, arrow-left, arrow-right-circle, arrow-right, arrow-up-circle, arrow-up-left, arrow-up-right, arrow-up, at-sign, calendar, cast, check, chevron-down, chevron-left, chevron-right, chevron-up, chevrons-down, chevrons-left, chevrons-right, chevrons-up, circle, clipboard, clock, code, columns, command, compass, corner-down-left, corner-down-right, corner-left-down, corner-left-up, corner-right-down, corner-right-up, corner-up-left, corner-up-right, crosshair, database, divide-circle, divide-square, dollar-sign, download, external-link, feather, frown, hash, headphones, help-circle, info, italic, key, layout, life-buoy, link-2, link, loader, lock, log-in, log-out, maximize, meh, minimize, minimize-2, minus-circle, minus-square, minus, monitor, moon, more-horizontal, more-vertical, move, music, navigation-2, navigation, octagon, pause-circle, percent, plus-circle, plus-square, plus, power, radio, rss, search, server, share, shopping-bag, sidebar, smartphone, smile, square, table-2, tablet, target, terminal, trash-2, trash, triangle, tv, type, upload, x-circle, x-octagon, x-square, x, zoom-in, zoom-out
    
    The MIT License (MIT) (for the icons listed above)
    
    Copyright (c) 2013-present Cole Bemis
    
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

## RaTeX (MIT) and the KaTeX fonts (SIL OFL 1.1)

Formulas are typeset by the `ratex-*` 0.1.16 crates (MIT, <https://github.com/erweixin/RaTeX>), which embed
the font files of KaTeX (Copyright (c) 2013-2020 Khan Academy and other contributors,
<https://github.com/KaTeX/KaTeX>). The fonts are under the SIL Open Font License:

    SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007
    -----------------------------------------------------------

    PREAMBLE
    The goals of the Open Font License (OFL) are to stimulate worldwide
    development of collaborative font projects, to support the font creation
    efforts of academic and linguistic communities, and to provide a free and
    open framework in which fonts may be shared and improved in partnership
    with others.

    The OFL allows the licensed fonts to be used, studied, modified and
    redistributed freely as long as they are not sold by themselves. The
    fonts, including any derivative works, can be bundled, embedded,
    redistributed and/or sold with any software provided that any reserved
    names are not used by derivative works. The fonts and derivatives,
    however, cannot be released under any other type of license. The
    requirement for fonts to remain under this license does not apply
    to any document created using the fonts or their derivatives.

    DEFINITIONS
    "Font Software" refers to the set of files released by the Copyright
    Holder(s) under this license and clearly marked as such. This may
    include source files, build scripts and documentation.

    "Reserved Font Name" refers to any names specified as such after the
    copyright statement(s).

    "Original Version" refers to the collection of Font Software components as
    distributed by the Copyright Holder(s).

    "Modified Version" refers to any derivative made by adding to, deleting,
    or substituting -- in part or in whole -- any of the components of the
    Original Version, by changing formats or by porting the Font Software to a
    new environment.

    "Author" refers to any designer, engineer, programmer, technical
    writer or other person who contributed to the Font Software.

    PERMISSION & CONDITIONS
    Permission is hereby granted, free of charge, to any person obtaining
    a copy of the Font Software, to use, study, copy, merge, embed, modify,
    redistribute, and sell modified and unmodified copies of the Font
    Software, subject to the following conditions:

    1) Neither the Font Software nor any of its individual components,
    in Original or Modified Versions, may be sold by itself.

    2) Original or Modified Versions of the Font Software may be bundled,
    redistributed and/or sold with any software, provided that each copy
    contains the above copyright notice and this license. These can be
    included either as stand-alone text files, human-readable headers or
    in the appropriate machine-readable metadata fields within text or
    binary files as long as those fields can be easily viewed by the user.

    3) No Modified Version of the Font Software may use the Reserved Font
    Name(s) unless explicit written permission is granted by the corresponding
    Copyright Holder. This restriction only applies to the primary font name as
    presented to the users.

    4) The name(s) of the Copyright Holder(s) or the Author(s) of the Font
    Software shall not be used to promote, endorse or advertise any
    Modified Version, except to acknowledge the contribution(s) of the
    Copyright Holder(s) and the Author(s) or with their explicit written
    permission.

    5) The Font Software, modified or unmodified, in part or in whole,
    must be distributed entirely under this license, and must not be
    distributed under any other license. The requirement for fonts to
    remain under this license does not apply to any document created
    using the Font Software.

    TERMINATION
    This license becomes null and void if any of the above conditions are
    not met.

    DISCLAIMER
    THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
    EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF
    MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT
    OF COPYRIGHT, PATENT, TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL THE
    COPYRIGHT HOLDER BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
    INCLUDING ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL
    DAMAGES, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
    FROM, OUT OF THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM
    OTHER DEALINGS IN THE FONT SOFTWARE.

## Inter and Geist Mono (SIL OFL 1.1)

The interface font Inter (Copyright 2020 The Inter Project Authors, <https://github.com/rsms/inter>) and the code
font Geist Mono (Copyright 2024 The Geist Project Authors, <https://github.com/vercel/geist-font>) are included
unmodified in [assets/fonts](assets/fonts), each with its licence. Both are under the SIL Open Font License 1.1, the
text of which is given above.

## Fonts in the Android app (SIL OFL 1.1)

The phone app includes Inter (as above) and JetBrains Mono (Copyright 2020 The JetBrains Mono Project Authors,
<https://github.com/JetBrains/JetBrainsMono>), each with its licence in
[mobile/mu_mobile/assets/fonts](mobile/mu_mobile/assets/fonts).

## Theme pictures

The pictures in [assets/themes](assets/themes) were made for mu with an AI image model. They show no real place, person
or brand and are under the same licence as mu.

## mu Design add-on (part of mu)

The skill in [assets/mu-design](assets/mu-design) (`SKILL.md` and six scripts) was written by the author of mu for mu
and is under mu's own licence. It contains no third-party code, fonts or pictures. It needs two programs that are not
included: Node, and an installed Chrome, Edge or Chromium.

## Local AI downloads (not part of mu)

When you set up local AI, mu downloads these from their publishers to your PC; mu does not ship them.

- llama.cpp (MIT), <https://github.com/ggml-org/llama.cpp>, release b13865.
- Qwen3.5 models (Apache-2.0), GGUF files from <https://huggingface.co/unsloth>.
- Nemotron 3.5 Bolt E2B (OpenMDW-1.1) by NVIDIA, based on Google's Gemma 4 E2B,
  <https://huggingface.co/nvidia/NVIDIA-Nemotron-3.5-Bolt-E2B-2GB>.
- Ajax-9B (Apache-2.0), <https://huggingface.co/pewdsiepie/Ajax-9B-GGUF>.

## Logos of local models and AI programs (`assets/logos`)

They show whose model or program it is, and are trademarks of their owners. The shapes are those of the source; the
color is adjusted to the theme.

- Qwen, Meta (Llama), Google (Gemma), Mistral AI, DeepSeek, Kimi, MiniMax, NVIDIA, Hugging Face, Ollama, LM Studio and
  vLLM: Simple Icons 16.42.0 (CC0-1.0 for the collection; the marks stay their owners'), <https://simpleicons.org>.
- Microsoft (Phi): the four squares of Microsoft's own sign-in page logo,
  <https://aadcdn.msauth.net/shared/1.0/content/images/microsoft_logo_564db913a7fa0ca42727161c6d031bef.svg>.
- Z.ai (GLM): `resources/logo.svg` of <https://github.com/zai-org/GLM-4.5>, in one color.
- Ajax: the sign in `assets/ajax-logo-dark.png` of <https://huggingface.co/pewdsiepie/Ajax-9B-GGUF> (Apache-2.0), its
  edges measured from the picture and written as SVG, without the word beside it.

## Trademarks

Claude, Anthropic, OpenAI, Codex, ChatGPT, Gemini, Google and Grok are trademarks of their respective owners; their
logos are used only to identify those providers. The same holds for the names and logos of the makers of local models
and AI programs: Qwen, Ajax, Meta and Llama, Gemma, Mistral AI, DeepSeek, Microsoft and Phi, NVIDIA, Kimi, MiniMax,
Z.ai, Hugging Face, Ollama, LM Studio and vLLM. mu is not affiliated with or endorsed by any of them.
