<img src="assets/app/tern.png" width="72" alt="">

# Tern

A fast, native WhatsApp client for Windows with the manners of a Mac app. Written in Rust with
[GPUI](https://crates.io/crates/gpui) and [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust).
There is no browser inside and no server in between: Tern links to your phone as a companion device,
like WhatsApp Web does, and keeps your messages in a database on your computer.

> Tern is an independent client. It is not made by, affiliated with or endorsed by WhatsApp or Meta.
> WhatsApp does not support unofficial clients, and using one can put an account at risk.

![Tern in light mode, showing a group chat](docs/images/light.png)

## Try it

```powershell
tern.exe --demo
```

opens a made-up account, so you can look around before linking anything. Without `--demo`, Tern shows
a code to scan from **WhatsApp > Settings > Linked devices > Link a device**, or gives you an
eight-character code to type instead.

| Option | |
|---|---|
| `--demo` | A made-up account that never touches the network |
| `--profile name` | A second account with its own window, archive and settings |
| `--hidden` | Start in the tray |

Everything lives in `%APPDATA%\Tern\<profile>`.

## Make it yours

Every visual decision is its own setting. Start from a style (WhatsApp, iMessage, Telegram, Signal,
Messenger, Discord, Slack or Tern) and take each part from a different one: colours, bubble shape,
which side your messages sit on, corner radius, width, density, avatars, where the time goes, how
delivery is shown, reactions, wallpaper, composer, chat list, navigation and window buttons. Each part
of the app also has its own motion, and all of it stops when Windows asks for less animation. A single
chat can have a look of its own, and looks can be saved, exported and shared as a file.

## Build

Needs the Visual Studio C++ build tools. The right compiler is chosen by `rust-toolchain.toml`.

```powershell
cargo build --release
```

`cargo tst` runs the tests. `cargo dev` builds with the off-screen driver, which plays a script against
the real interface and saves pictures without opening a window (see `src/shots.rs`):

```powershell
.\target\debug\tern.exe --demo --shots script.txt out
```

[docs/PLAN.md](docs/PLAN.md) describes the architecture and [docs/DESIGN.md](docs/DESIGN.md) the design
rules.

## Limits

* Calls ring and can be declined, but not answered: there is no voice or video call in Tern.
* WhatsApp does not send view-once media to linked devices.
* Linking, sending and receiving on a real account have not been tested yet; see the first run as a trial.
* Scheduled messages and reminders fire while Tern is running, including in the tray.

## Licence

MIT. Fonts, icons and demo pictures have their own licences, listed in
[THIRD_PARTY.md](THIRD_PARTY.md).
