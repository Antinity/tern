# Third-party material

| What | Where | Licence |
|---|---|---|
| Inter, by The Inter Project Authors | `assets/fonts/Inter-*.ttf` | [SIL Open Font License 1.1](assets/licenses/Inter-OFL.txt) |
| Twemoji Mozilla, by Mozilla, art by Twitter, Inc and contributors | `assets/fonts/TwemojiMozilla.ttf` | [Apache 2.0 and CC BY 4.0](assets/licenses/Twemoji.txt) |
| Phosphor Icons | `assets/icons` | [MIT](assets/licenses/Phosphor-MIT.txt) |
| Demo pictures and clips | `assets/demo` | CC0 and public domain, [listed one by one](assets/demo/SOURCES.md) |

The program is built from about 600 crates under MIT, Apache-2.0, BSD, 0BSD, ISC, MPL-2.0, Zlib, BSL-1.0,
CC0, Unlicense, CDLA-Permissive-2.0 and Unicode licences. `licenses\crates.txt` in a released copy has the
text of each (`scripts/licenses.ps1` writes it).
The largest are [gpui](https://crates.io/crates/gpui) (Apache-2.0),
[gpui-component](https://crates.io/crates/gpui-component) (Apache-2.0),
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) (MIT),
[rusqlite](https://crates.io/crates/rusqlite) with SQLite (MIT, public domain),
[tokio](https://crates.io/crates/tokio) (MIT) and [symphonia](https://crates.io/crates/symphonia) (MPL-2.0).
`cargo tree --format "{p} {l}"` lists every one.
