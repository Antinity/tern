# Third-party material

| What | Where | Licence |
|---|---|---|
| Inter, by The Inter Project Authors | `assets/fonts/Inter-*.ttf` | [SIL Open Font License 1.1](assets/licenses/Inter-OFL.txt) |
| Twemoji Mozilla, by Mozilla, art by Twitter, Inc and contributors | `assets/fonts/TwemojiMozilla.ttf` | [Apache 2.0 and CC BY 4.0](assets/licenses/Twemoji.txt) |
| Tern Blank, made by `scripts/blank_font.py`; draws nothing, line heights taken from Inter | `assets/fonts/TernBlank.ttf` | MIT, as Tern |
| Phosphor Icons | `assets/icons` | [MIT](assets/licenses/Phosphor-MIT.txt) |
| Demo pictures and clips | `assets/demo` | CC0 and public domain, [listed one by one](assets/demo/SOURCES.md) |

Two sets of emoji are not included. Tern fetches them from their makers when someone asks for them in
the settings, at one fixed commit and only if the file has the expected SHA-256 (`src/emoji.rs`), and
keeps them in `%LOCALAPPDATA%\Tern\emoji`:

| What | From | Licence |
|---|---|---|
| Noto Color Emoji for Unicode 18, by Google | [googlefonts/noto-emoji](https://github.com/googlefonts/noto-emoji), `2D/fonts/NotoColorEmoji.ttf` | [SIL Open Font License 1.1](https://github.com/googlefonts/noto-emoji/blob/e20cbc2bbec1926686be9f9bee7d1d2cfa1fea0e/2D/fonts/LICENSE) |
| OpenMoji 17, by the OpenMoji project | [hfg-gmuend/openmoji](https://github.com/hfg-gmuend/openmoji), `font/OpenMoji-color-glyf_colr_0` | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) |

The emoji of Windows, Apple, Meta and Samsung belong to them. Tern does not contain or fetch them; it only
draws with a font or pictures that are already on the computer.

The program is built from about 600 crates under MIT, Apache-2.0, BSD, 0BSD, ISC, MPL-2.0, Zlib, BSL-1.0,
CC0, Unlicense, CDLA-Permissive-2.0 and Unicode licences. `licenses\crates.txt` in a released copy has the
text of each (`scripts/licenses.ps1` writes it).
The largest are [gpui](https://crates.io/crates/gpui) (Apache-2.0),
[gpui-component](https://crates.io/crates/gpui-component) (Apache-2.0),
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) (MIT),
[rusqlite](https://crates.io/crates/rusqlite) with SQLite (MIT, public domain),
[tokio](https://crates.io/crates/tokio) (MIT) and [symphonia](https://crates.io/crates/symphonia) (MPL-2.0).
`cargo tree --format "{p} {l}"` lists every one.
