# Third-party notices

InferenceBench software is MIT licensed (`LICENSE`). MIT is compatible with everything below. The dataset in `datasets/ledger-consolidated-2026-12-06/` is licensed CC BY 4.0 (see its `LICENSE-CC-BY-4.0.txt`); it contains no third-party material.

## Code adapted into this repository
`src/pack.rs` (experimental, gated by `IB_EXPERIMENTAL=1`) is a Rust port that includes logic adapted from the helpers `q8_0.py` and `model_file.py` of **Basalt**, which is MIT licensed:

```
MIT License

Copyright (c) 2026 Jesús Gulfo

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
Basalt's own files are not redistributed here.

## Cargo dependencies (resolved by `Cargo.lock`)
Checked with `cargo metadata` on 2026-12-02: all are permissive (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, Unlicense, 0BSD, CDLA-Permissive-2.0). Notable:
- `ring` (Apache-2.0 AND ISC; bundles BoringSSL-derived code) and `rustls*` (default `tls` feature).
- `webpki-roots` (**CDLA-Permissive-2.0**): Mozilla CA root data compiled into the default binary.
- `r-efi` is offered as `MIT OR Apache-2.0 OR LGPL-2.1-or-later`; we take the MIT/Apache option. No dependency is GPL/AGPL-only.
- `nvml-wrapper` loads the NVIDIA driver's NVML library at runtime; nothing from NVIDIA is redistributed.

Release binaries statically link these crates. Regenerate the exact list with `cargo metadata --format-version 1` or `cargo install cargo-about`. This is not legal advice.

## Names
llama.cpp, Basalt, tqserve, vLLM, SGLang, Qwen and other product names are used only to identify the endpoints InferenceBench has been (or is meant to be) tested against. No affiliation or endorsement is implied.
