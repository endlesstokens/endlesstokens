# Third-Party Notices

EndlessTokens does not currently bundle third-party source code.

## Cargo Dependencies

- [bitflags](https://crates.io/crates/bitflags) - MIT OR Apache-2.0
- [bumpalo](https://crates.io/crates/bumpalo) - MIT OR Apache-2.0
- [cc](https://crates.io/crates/cc) - MIT OR Apache-2.0
- [cfg-if](https://crates.io/crates/cfg-if) - MIT OR Apache-2.0
- [equivalent](https://crates.io/crates/equivalent) - Apache-2.0 OR MIT
- [fallible-iterator](https://crates.io/crates/fallible-iterator) - MIT OR Apache-2.0
- [fallible-streaming-iterator](https://crates.io/crates/fallible-streaming-iterator) - MIT OR Apache-2.0
- [find-msvc-tools](https://crates.io/crates/find-msvc-tools) - MIT OR Apache-2.0
- [foldhash](https://crates.io/crates/foldhash) - Zlib
- [hashbrown](https://crates.io/crates/hashbrown) - MIT OR Apache-2.0
- [hashlink](https://crates.io/crates/hashlink) - MIT OR Apache-2.0
- [indexmap](https://crates.io/crates/indexmap) - Apache-2.0 OR MIT
- [itoa](https://crates.io/crates/itoa) - MIT OR Apache-2.0
- [js-sys](https://crates.io/crates/js-sys) - MIT OR Apache-2.0
- [libsqlite3-sys](https://crates.io/crates/libsqlite3-sys) - MIT
- [memchr](https://crates.io/crates/memchr) - Unlicense OR MIT
- [once_cell](https://crates.io/crates/once_cell) - MIT OR Apache-2.0
- [pkg-config](https://crates.io/crates/pkg-config) - MIT OR Apache-2.0
- [proc-macro2](https://crates.io/crates/proc-macro2) - MIT OR Apache-2.0
- [quote](https://crates.io/crates/quote) - MIT OR Apache-2.0
- [rsqlite-vfs](https://crates.io/crates/rsqlite-vfs) - MIT
- [rusqlite](https://crates.io/crates/rusqlite) - MIT
- [rustversion](https://crates.io/crates/rustversion) - MIT OR Apache-2.0
- [serde](https://crates.io/crates/serde) - MIT OR Apache-2.0
- [serde_core](https://crates.io/crates/serde_core) - MIT OR Apache-2.0
- [serde_derive](https://crates.io/crates/serde_derive) - MIT OR Apache-2.0
- [serde_json](https://crates.io/crates/serde_json) - MIT OR Apache-2.0
- [serde_spanned](https://crates.io/crates/serde_spanned) - MIT OR Apache-2.0
- [shlex](https://crates.io/crates/shlex) - MIT OR Apache-2.0
- [smallvec](https://crates.io/crates/smallvec) - MIT OR Apache-2.0
- [sqlite-wasm-rs](https://crates.io/crates/sqlite-wasm-rs) - MIT
- [syn](https://crates.io/crates/syn) - MIT OR Apache-2.0
- [thiserror](https://crates.io/crates/thiserror) - MIT OR Apache-2.0
- [thiserror-impl](https://crates.io/crates/thiserror-impl) - MIT OR Apache-2.0
- [toml](https://crates.io/crates/toml) - MIT OR Apache-2.0
- [toml_datetime](https://crates.io/crates/toml_datetime) - MIT OR Apache-2.0
- [toml_edit](https://crates.io/crates/toml_edit) - MIT OR Apache-2.0
- [toml_parser](https://crates.io/crates/toml_parser) - MIT OR Apache-2.0
- [toml_writer](https://crates.io/crates/toml_writer) - MIT OR Apache-2.0
- [unicode-ident](https://crates.io/crates/unicode-ident) - (MIT OR Apache-2.0) AND Unicode-3.0
- [vcpkg](https://crates.io/crates/vcpkg) - MIT OR Apache-2.0
- [wasm-bindgen](https://crates.io/crates/wasm-bindgen) - MIT OR Apache-2.0
- [wasm-bindgen-macro](https://crates.io/crates/wasm-bindgen-macro) - MIT OR Apache-2.0
- [wasm-bindgen-macro-support](https://crates.io/crates/wasm-bindgen-macro-support) - MIT OR Apache-2.0
- [wasm-bindgen-shared](https://crates.io/crates/wasm-bindgen-shared) - MIT OR Apache-2.0
- [winnow](https://crates.io/crates/winnow) - MIT
- [zmij](https://crates.io/crates/zmij) - MIT

## Price Data

The price table in `crates/eltk-core/src/pricing.rs` was checked against
`model_prices_and_context_window.json` from
[LiteLLM](https://github.com/BerriAI/litellm), which also supplied two dated
model ids. That file is available under the MIT License:

```text
MIT License

Copyright (c) 2023 Berri AI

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

## Prior Art And Credits

EndlessTokens is informed by these open-source projects and should continue to
credit them as the project develops:

- [ccusage](https://github.com/ryoppippi/ccusage) - MIT
- [tokscale](https://github.com/junhoyeo/tokscale) - MIT
- [CodexBar](https://github.com/steipete/CodexBar) - MIT
- [claude-telemetry](https://github.com/RyanTech00/claude-telemetry) - MIT

When dependencies are added or third-party source is incorporated, update this
file with the required license notices.
