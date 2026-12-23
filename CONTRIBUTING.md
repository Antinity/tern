# Contributing

Bug reports and ideas are welcome as [issues](https://github.com/Antinity/tern/issues/new). For a larger change, open
one first, so that nobody works for nothing. Leave real names, numbers and messages out of issues,
pictures and tests: the made-up account (`--demo`) has a scene for nearly everything, and a new one can be
added in `src/wa/demo/script.txt`.

## Building

[README.md](README.md#build-from-source) says what to install. During development, use the aliases of
`.cargo/config.toml`. They all switch on the same features, so the libraries are compiled once:

| Command | |
|---|---|
| `cargo dev` | Builds `target\debug\tern.exe` with the off-screen driver in it |
| `cargo chk` | Checks the code and the tests without building them |
| `cargo tst` | Runs the tests, none of which needs an account or a network |
| `cargo lint` | Clippy, where every warning is an error |

A pull request has to pass the last three; CI runs the same commands. Leave `cargo fmt` alone: the code is
laid out by hand, mostly in lines of up to 140 characters, and formatting a file would rewrite all of it.

## Looking at a change

`tern.exe --demo` shows any screen without an account. The off-screen driver does the same from a script and
saves pictures, without a window:

```powershell
cargo dev
$env:TERN_DEMO_STILL = 1     # nobody writes or calls while pictures are taken
.\target\debug\tern.exe --demo --shots script.txt out
```

```text
size 1280 820
mode dark
open Kanaalstraat
shot chat
```

The top of `src/shots.rs` lists the commands. The pictures of the README come from `docs/images/shots.txt`; if
your change can be seen in them, make them again.

## The grid

Things that stand beside each other line up, across columns too. `docs/DESIGN.md` has the rules, and the
numbers are constants in `src/ui/kit.rs`. In short:

- Headers are 56 high and centred on 28. What follows is centred on 72, 116, 160 and so on, 44 apart.
- The message field, the picture on the rail and the bottom bar are 64 high and centred on 32 from below.
- Content starts and ends 16 from the edges of its column.

Use the constants, never the numbers, and look at a picture taken with `zoom 1.6` in the script: at that size a
missing pixel can be seen.

## Commits

One change per commit, with a [conventional](https://www.conventionalcommits.org) first line in the
imperative: `fix(send): show a message the server refused as failed`. The usual types are `feat`, `fix`,
`perf`, `refactor`, `style`, `build`, `docs` and `chore`; the scope is the part of the program. If the reason
is not plain from the first line, the body says what went wrong and why this is the cure.

A change that people notice gets a line under *Unreleased* in [CHANGELOG.md](CHANGELOG.md), in their words.
New files that are not your own work need a licence that allows them here and a row in
[THIRD_PARTY.md](THIRD_PARTY.md). What you contribute is under the [MIT licence](LICENSE).
