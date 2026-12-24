<p align="center">
  <img src="assets/app/tern.png" width="96" alt="">
</p>

<h1 align="center">Tern</h1>

<p align="center">A native WhatsApp client for Windows, written in Rust.</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-MIT-22333b" alt="Licence: MIT"></a>
  <a href="#install"><img src="https://img.shields.io/badge/Windows-10_and_11-22333b" alt="Runs on Windows 10 and 11"></a>
  <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/Rust-1.100-22333b" alt="Written in Rust 1.100"></a>
</p>

<p align="center">
  <a href="#install">Install</a> · <a href="#make-it-yours">Make it yours</a> · <a href="#keyboard">Keyboard</a> ·
  <a href="#privacy">Privacy</a> · <a href="#limits">Limits</a> · <a href="#build-from-source">Build from source</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/dark.png">
  <img src="docs/images/light.png" alt="Tern with a group chat open: a photo of a frog, the replies to it, and the list of chats on the left">
</picture>

Tern is for people who want WhatsApp on a PC without a browser engine, and who want to decide for themselves
what it looks like. It links to your phone as a companion device, as WhatsApp Web does, and is one program
file that draws its own window with [GPUI](https://crates.io/crates/gpui), the toolkit of the Zed editor.
Its window is up in about a second, and it takes about 150 MB of private memory (measured on a laptop with
8 cores, with the made-up account). The download is 22 MB.

> [!IMPORTANT]
> Tern is unofficial. WhatsApp does not support other clients and may restrict accounts that use one.
> Read [Limits](#limits) before you link an account you depend on.

## What it does

### Write and read

Text with formatting and mentions, replies, edits, reactions, polls, contacts, places, stickers, photos,
videos, files and voice messages all go both ways. Point at the reactions of a message and a card shows
who chose what. Groups can be made, joined and managed, from the invite link to who may write.
Messages of businesses come with their buttons: copy the code, open the link, choose from the list.

A photo can be edited before it leaves: crop and straighten it, draw, write and point at things, and hide what
nobody should see. It goes out in HD or smaller, or to be viewed once. The emoji picker has stickers and, with a free
key from GIPHY, GIFs.

Drag a box around messages to select many at once. Deleting them can take back yours for everyone and hide the
rest only for you, in one step.

A message can wait: right-click the send button to schedule it for a time, or for the moment somebody comes online.
With Undo send every text stays with you for 3, 5 or 10 seconds before it leaves. Tern can also remind you of a
message later, unless there is an answer before that. Texts you write often become snippets, which you call up with
`/` and their shortcut, and which fill in the name, the time or the date.

| ![The emoji picker above the message field](docs/images/emoji.png) | ![A photo opened large, with the other photos of the chat below it](docs/images/viewer.png) |
|:---:|:---:|
| Emoji, stickers and GIFs, with a search | Photos and videos opened large; Windows can read the text in a picture |

### Find and sort

`Ctrl+K` goes to any chat or command. `Ctrl+Shift+F` searches every message on this computer and can narrow
the results to photos, videos, documents or what you wrote yourself. `Ctrl+G` shows a calendar with the days on
which something was written in a chat, and goes there. "To answer" lists the chats you have read but not answered.

Chats go into folders, favourites or the archive. Locked chats leave the list and open with your passcode.
Each chat can have its own notification rule, its own look and a private note. It can show who writes most
and when, and it can be exported as a web page, as plain text or as JSON.

### Follow

The page Updates has the status of your contacts, which plays by itself, and your own, with photos and videos. Below it
are the channels you follow. A channel reads like a chat: react, vote, forward and star what is in it, and hear from it
only when you want to.

### Call

Tern makes voice and video calls with one person, and voice calls in groups. A call has a small window of its
own that stays in front of the others while you go on working. Somebody who calls you appears in the same
place, where you can answer, decline or reply with a message. Microphone, loudspeaker, camera and the
ringtone, which can be a sound file of yours, are chosen in the settings.

### Fit in with Windows

Tern stays in the tray when you close it, can start with Windows, puts the number of unread messages on the
taskbar and sends Windows notifications, with a short sound if you like. You can answer in the notification itself, and
it goes away when you have read the chat, here or on your phone. Mentions and keywords of your choice
reach you from muted chats too. During focus hours, only keywords and the chats you set to always notify do.

A chat can have a window of its own, which can stay in front of all others, and a shortcut of your choice shows or
hides Tern from any other program.
`Ctrl` with `+` or `-` zooms the whole interface between 70 and 200 percent, and a narrow window shows the list
or the conversation.

A second account runs as a second Tern, with its own window, messages and settings. Add one from your
profile picture, or start `tern.exe --profile name`.

<p align="center">
  <img src="docs/images/call.png" height="390" alt="The small window of a video call, with a pug where the other person would be">
  <img src="docs/images/narrow.png" height="390" alt="A narrow window that shows only a conversation, in pink colours of its own">
  <img src="docs/images/glass.png" height="390" alt="A narrow window with a photo of a frog, whose green shines through the header, a menu and the message field">
</p>
<p align="center">A video call in the made-up account, a chat with a look of its own, and a header, a menu and a message field of liquid glass</p>

## Make it yours

Start from a style, then take any part from another one or set it yourself. This is one chat in six styles:

| | |
|:---:|:---:|
| ![The chat in the WhatsApp iPhone style](docs/images/style-whatsapp-iphone.png)<br>WhatsApp iPhone | ![The chat in the iMessage style](docs/images/style-imessage.png)<br>iMessage |
| ![The chat in the Telegram style](docs/images/style-telegram.png)<br>Telegram | ![The chat in the Discord style](docs/images/style-discord.png)<br>Discord |
| ![The chat in the Slack style](docs/images/style-slack.png)<br>Slack | ![The chat in the Tern style](docs/images/style-tern.png)<br>Tern |

WhatsApp, Signal and Messenger are there as well. The appearance studio (`Ctrl+Shift+A`) then has a setting
for every part:

- **Colours**: 12 palettes, light or dark, and an accent colour of your own.
- **Messages**: 7 bubble shapes, corner radius, width, spacing and text size, the side yours are on, and
  where the time, the ticks and the reactions go.
- **Background**: doodles drawn for Tern, dots, a grid, a gradient, a plain colour or your own picture.
- **Surface**: solid, frosted glass or liquid glass, for everything that floats: menus, dialogs, the header, the message
  field, the emoji picker and the controls over photos and calls. The glass shows what is really behind it, and text on
  it stays readable whatever that is.
- **Message field**: a capsule or a box that floats over the conversation, or a strip below it.
- **Window**: the shape of avatars, the chat list, the navigation as icons, labels or a bottom bar, and window
  buttons in the manner of Windows or macOS.
- **Emoji**: Twemoji is built in. Noto and OpenMoji are downloaded when you choose them, those of Windows and
  Apple are used if their font is on your computer, and any other font or folder of pictures can be added.
- **Motion**: a separate effect for messages, menus, dialogs, panels, reactions and more, one speed, and an
  easing curve that you pick from a list or draw. If Windows is set to show no animations, nothing moves.
- **Icon**: six to choose from, or a picture of your own.

A single chat can have a look of its own. Looks can be saved, exported to a file and imported from one.

![The appearance studio: a preview of a chat above the styles and settings](docs/images/studio.png)

## Install

Tern needs 64-bit Windows 10 or 11 and a phone with WhatsApp. There are two downloads on
[Releases](https://github.com/Antinity/tern/releases/latest):

| Download | What it is |
|---|---|
| `Tern-Setup-<version>.exe` | Installs Tern for your Windows account. It needs no administrator rights. |
| `Tern-<version>-portable-x64.zip` | Runs from the folder you unzip it into, and keeps everything in there. |

1. Run the setup, or `tern.exe` in the unzipped folder. Windows SmartScreen will warn you, because the program is
   not signed: choose **More info**, then **Run anyway**.
2. On your phone, open WhatsApp and go to **Settings > Linked devices > Link a device**, then scan the code
   that Tern shows. If you cannot scan it, choose **Link with a phone number instead** and type the code
   Tern gives you on the phone.

Your phone then sends your recent chats, which can take a few minutes. Older messages are asked for when you
scroll up to them.

**Update.** Tern looks for a new version when it starts and every six hours. When there is one, a yellow strip below the
chat list offers to download it. That happens in the background, and when it is done Tern asks before it restarts as
the new version. Your messages and settings stay as they are, installed or portable. **Settings > About > Look for
updates** turns this off. A version before 1.2 does not look: run the new setup once, or unzip the new files over the
old portable ones.

**Uninstall.** Use the list of apps in the settings of Windows. Your messages and settings stay on the computer unless
you choose to delete them too. A portable Tern is gone when you delete its folder. In both cases, remove the computer on
your phone under **Settings > Linked devices** as well.

**Portable.** Tern is portable when a file called `portable` lies beside `tern.exe`; the zip has one, and it is
empty. Everything then goes into a folder `data` beside the program: a folder for each account, and `emoji fonts` for the
fonts you download. Tern leaves the registry alone, except for the name and icon that Windows shows on its
notifications, so it cannot start with Windows.

**Scripts.** `Tern-Setup-<version>.exe --quiet` installs without a window, and `--dir <folder>` says where. The exit
code is 0 when Tern is installed, 2 when a running Tern did not quit, and 1 for everything else.
`tern.exe --uninstall --quiet` uninstalls it again and keeps your messages.

### Try it without an account

`tern.exe --demo` opens a made-up account with chats, groups, files and a call history. Nothing in it is sent
anywhere, so every button can be tried. The pictures on this page show this account; its people are invented.

## Keyboard

These are the keys Tern starts with. **Settings > Shortcuts** changes each of them.

| Keys | |
|---|---|
| `Ctrl+K` | Go to a chat or command |
| `Ctrl+F` | Search in this chat |
| `Ctrl+Shift+F` | Search all messages |
| `Ctrl+G` | Go to a day |
| `Ctrl+N` | New chat |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Next chat, previous chat |
| `Alt+Shift+Down` | Next unread chat |
| `Up` | Edit your last message, when the message field is empty |
| `Ctrl+Shift+A` | Appearance studio |
| `Ctrl+Shift+H` | Discreet mode |
| `Ctrl+/` | All shortcuts |

<details>
<summary>The rest</summary>

| Keys | |
|---|---|
| `Ctrl+Shift+N` | New group |
| `Ctrl+Shift+I`, `Ctrl+E` | Chat info, archive chat |
| `Ctrl+Shift+M`, `P`, `U` | Mute chat, pin chat, mark as unread |
| `Ctrl+1`, `2`, `3`, `4` | Chats, Updates, Calls, Starred messages |
| `Ctrl+,` | Settings |
| `Ctrl+\` | Show or hide the chat list |
| `Ctrl++`, `Ctrl+-`, `Ctrl+0` | Zoom in, zoom out, actual size |
| `Ctrl+B`, `Ctrl+I`, `Ctrl+Shift+X`, `Ctrl+Shift+C` | Bold, italic, strikethrough, monospace |
| `Shift+Tab` twice, then `Up`, `Down` | From the message field to the messages and through them; `Enter` opens the menu of one |
| `Esc` | Leave a reply, an edit or a search |
| `Ctrl+Shift+L` | Lock Tern |
| `Ctrl+Q` | Quit |

</details>

## Privacy

What Tern keeps is in `%APPDATA%\Tern\main`, and in a folder beside it for each further account:

| File | What is in it |
|---|---|
| `archive.db` | Messages, notes, folders and reminders, in an SQLite database |
| `session.db` | The keys of this linked device |
| `settings.json` | Your settings and saved looks |
| `media`, `avatars` | Files you sent or downloaded, and profile pictures |
| `icon.png`, `ringtone.wav` | An icon and a ringtone of your own, if you chose one |
| `tern.log`, `tern.previous.log` | What went wrong in the last two sessions, without messages and phone numbers |
| `%LOCALAPPDATA%\Tern\emoji` | Emoji fonts you downloaded, for all accounts |

None of this is encrypted by Tern: whoever can read the files of your Windows account can read it. The
passcode keeps people at this computer out of the window, not out of the files.

Tern connects to WhatsApp's servers and to nothing else, with four exceptions:

- When you send a link, it visits that page to make the preview. **Settings > Chats > Link previews** turns this off.
- It asks GitHub whether there is a new version of Tern, without saying anything about you. **Settings > About > Look
  for updates** turns this off.
- When you choose Noto or OpenMoji, it downloads that font from its project on GitHub.
- When you have entered a key of GIPHY and open the GIFs, it sends GIPHY that key and what you search for.

There is no telemetry, no crash reporting and no server of ours.

- **Ghost mode** sends no read receipts, no typing and no online status from this computer. Your phone keeps
  doing what it is set to do.
- **Discreet mode** covers names, messages and pictures so that people beside you cannot read them.
- **Hide from screenshots** leaves Tern out of screenshots, recordings and shared screens.
- **Keep deleted messages** keeps what others delete readable for you, marked as deleted. It is off at first.

## Limits

**The risk.** WhatsApp does not support clients other than its own and may restrict or ban accounts that use
them. Nothing in Tern can rule that out.

**Its age.** Tern is young, and tested mainly with the built-in demo account and with tests that run offline. Reading
and writing work with a real account; calls, channels, status and view-once photos have seen little use with one, so
treat your first days with it as a trial.

**What WhatsApp does not give linked devices.** View-once messages of others can only be opened on the phone. The phone
decides how much history it hands over. If you do not use WhatsApp on the phone for 14 days, WhatsApp unlinks
the other devices.

**What Tern does not do.** Group calls have no video. There is one call at a time; a second one rings on your
phone only. Channels can be read but not written, and are found by their link, not in a list. Paying, shopping and forms
of businesses need the phone. Scheduled messages and reminders need Tern to be running, if only in the tray. The
interface is in English, and there is no build for ARM.

## Build from source

You need [rustup](https://rustup.rs) and the C++ build tools of
[Visual Studio](https://visualstudio.microsoft.com/visual-cpp-build-tools/) (the workload "Desktop
development with C++"). `rust-toolchain.toml` pins the compiler, and rustup installs it on first use.

```powershell
git clone https://github.com/Antinity/tern
cd tern
cargo build --release
.\target\release\tern.exe --demo
```

`scripts\package.ps1` makes the setup and the portable zip of a release, and signs the announcement that every Tern
looks for. [CONTRIBUTING.md](CONTRIBUTING.md) has the shorter commands
for development, the tests, and the driver that made the pictures on this page.

## How it is built

The interface and the connection run on threads of their own and share the archive. What arrives is written
to the archive first; the interface is then told what changed and reads it from there.

| Path | What it does |
|---|---|
| `src/wa` | Speaks to WhatsApp (`live`) or plays the made-up account (`demo`); both take the same commands |
| `src/store.rs` | The archive: SQLite with full-text search |
| `src/call` | Microphone, loudspeaker, echo cancelling and camera |
| `src/ui` | The screens. `kit.rs` has the widgets and the grid they stand on |
| `src/theme.rs`, `src/motion.rs` | Every choice of the studio, and what it leads to |
| `vendor/gpui_renderer_d3d11` | GPUI's renderer for Direct3D 11, with the panes of glass added (`glass.rs`, `glass.hlsl`) |
| `src/update.rs`, `src/install.rs`, `setup` | New versions: finding, checking and installing them |
| `src/shots.rs` | Plays a script against the interface and takes pictures, for development |

[docs/DESIGN.md](docs/DESIGN.md) has the rules everything on screen follows. Ideas and bug reports are welcome as
[issues](https://github.com/Antinity/tern/issues/new).

## Credits and licence

Tern is made by [Lakshya Kumar](https://github.com/Antinity) and is under the [MIT licence](LICENSE).
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) does the
talking to WhatsApp, [GPUI](https://crates.io/crates/gpui) and
[gpui-component](https://crates.io/crates/gpui-component) the drawing, and [SQLite](https://sqlite.org) the
storing. The typeface is [Inter](https://rsms.me/inter/), the icons are
[Phosphor](https://phosphoricons.com), and the built-in emoji are Twemoji as packed by Mozilla. The photos of
the demo are CC0 or in the public domain. [THIRD_PARTY.md](THIRD_PARTY.md) lists all of it with licences.

Tern is not affiliated with, endorsed by or connected to WhatsApp or Meta; WhatsApp and Meta are their
trademarks. The other names among the styles belong to their owners too and only say what a style resembles.
