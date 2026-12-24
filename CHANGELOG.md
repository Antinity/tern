# Changelog

What changed for people who use Tern. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.2.0] - 2026-12-24

### Added

- Tern finds new versions by itself. A yellow strip offers the download, which runs in the background, and after a
  question Tern restarts as the new version. What is offered has to be signed with the key of Tern's releases.
- Frosted and liquid glass are real now, and not only for the message field. Menus, dialogs, notices, the emoji picker,
  the header, the search and the controls over photos and calls show what is behind them, blurred and bent at the rim.
  How clear liquid glass is can be chosen.
- Photos can be edited before they are sent. Crop, straighten, rotate and flip them, draw, write and point at things, and
  hide what nobody should see: nothing of it is left in the photo that is sent.
- Notifications can be answered without opening Tern, or marked as read. They show who wrote, the last messages of the
  chat and a preview of a photo, and go away when you have read the chat, here or on your phone.
- A chat can have a window of its own, from its menu or with `Ctrl` and a double click in the list. It can stay in front
  of all others.
- Channels you follow, on the page that was called Status and is now called Updates. Read them like a chat, react, vote,
  forward and star, find others by their link, and hear from one only when you want to.
- Photos, videos and voice messages that can be viewed or played once, and photos in HD.
- Photos and videos as a status, with a caption.
- GIFs from GIPHY in the emoji picker, with a key of your own that GIPHY gives away for free.
- `Ctrl+G` opens a calendar with the days on which something was written, and goes there.
- "To answer" lists the chats you have read but not answered.
- A message can leave when somebody comes online, and a reminder can go away when somebody answers first.
- Snippets can fill in the name of the person, the time, the date and what you copied last.
- "Only once for a busy chat": one notification, and then quiet for ten minutes or until you read it.
- Downloaded files can remove themselves after 30, 90 or 180 days. What is starred, pinned or sent by you stays.
- A shortcut that shows or hides Tern from any other program. You choose its keys.

### Changed

- The keyboard reaches everything, and a clear line shows where it is. `Up` and `Down` go from message to message, and
  reactions can be chosen in the menu of a message.
- Screen readers hear what things are called, whether they are on, and what appears by itself.
- A call to a group asks first and says how many phones will ring.
- When WhatsApp refuses the connection, the reason stands above the conversation, with a button that helps.
- Files dragged over Tern show where they will land, or why they cannot be sent there.
- Reminders stay on the screen until you choose Done or In an hour.
- Photos and stickers keep their place in the portable version when its folder is moved to another drive.

### Fixed

- Profile pictures were missing for many people after linking, until the next start or until their chat was opened.
  Others stayed without one because WhatsApp now wants to be asked in another way. Both are found now, and appear
  everywhere as soon as they are there.
- Somebody's "last seen" could be missing for the same reason.
- A status went to everybody you had a chat with. Now it goes to the contacts you chose on your phone, and to nobody
  else. Deleting one works too.
- Videos were sent with the place they were filmed at, which phones write into them.
- A photo that was deleted while it was being uploaded was sent all the same.
- Photos that had just been sent were lost when Tern was closed in the same moment.
- A damaged video could close Tern.
- Files dropped on the message field were ignored.
- A message planned for a time when Tern was not running was sent days later without a word. Now it waits in the chat,
  and you choose.
- After logging out, whoever linked their phone next saw the conversation that was still open.
- The picture of a link no longer covers its title.
- The buttons above a photo no longer run into the window buttons in a narrow window.

## [1.1.0] - 2026-12-23

### Added

- Messages of businesses have their title, picture, small print and buttons. Codes are copied, links opened, quick
  replies sent, and lists open to choose from. Messages that came before get their buttons too.
- `@all` names everyone in a group. In a muted group it reaches you as any other mention does.
- A log file for problem reports, under **Settings > About**. Messages and phone numbers are not in it.

### Changed

- Small text, the time in bubbles and labels on coloured buttons are easier to read, in every palette.
- The interface uses fewer sizes of text.
- The dashed circle stands for status and for nothing else.

### Fixed

- One-time codes that a business only lets the phone show are announced instead of missing.
- Forwarding a message of a business no longer sends its buttons along, which WhatsApp does not allow.

## [1.0.0] - 2026-12-23

The first version that is published.

### Added

- A setup that installs Tern without administrator rights, with shortcuts and an entry in the list of apps, updates
  an older version in place, and uninstalls it again. Your messages stay unless you choose to delete them too.
- A portable version that keeps messages, settings and fonts in its own folder.
- Voice and video calls with one person, and voice calls in groups. A call has a small window of its own that
  stays in front. Somebody who calls you appears there too, and you can answer, decline or reply with a message.
- Settings for calls: microphone, loudspeaker, camera and ringtone, each with a way to try it.
- Zoom for the whole interface, from 70 to 200 percent: `Ctrl` with `+`, `-` and `0`.
- A choice of emoji: Twemoji, Noto, OpenMoji, the ones of Windows, Apple's from your own computer, or any font
  or folder of pictures you have.
- The style WhatsApp iPhone.
- Easing: eight ways for movement to start and settle, one of which is a curve you draw yourself.
- The conversation glides up when a message arrives. This can be turned off.
- Messages can be selected by dragging a box around them. `Ctrl` only adds, `Shift` only takes away, and without
  a key everything in the box turns into the opposite of what it was.
- Deleting several messages at once can take back yours for everyone and hide the others' only here, in one step.
- Menus, dialogs and photos grow out of the place they are opened from. The effect can be changed for each.
- The message field floats over the conversation, which goes on behind it. The field and its buttons can be
  solid, frosted glass or liquid glass, for which the bubbles and photos behind shine through.
- Six icons for the app, or any picture you have.
- Every keyboard shortcut can be changed.
- Six ringtones, or a sound file of your own, with a volume of its own.
- A short sound with notifications, which can be turned off.
- Who made Tern, its source and a place to report problems, under **Settings > About**.
- A card that shows who reacted with what, when the pointer rests on the reactions of a message.
- A card behind your own picture, with your status, ghost mode, discreet mode and your other accounts.
- Folders can be renamed and put in another order.
- The licence texts of every library, in the download.

### Changed

- Headers, lists, buttons and the message field now stand on the same lines across all columns.
- The doodles behind a conversation were drawn anew for Tern.
- The bubble tail at the bottom has the shape it has on an iPhone.
- Short notices appear in the top right corner instead of over the message field.
- Discreet mode covers names, messages and pictures without changing the size of anything.
- Status updates play by themselves, videos and voice messages included, and the next one is loaded ahead.
- The conversation makes room smoothly when the info panel opens beside it.
- The button that discards a voice recording is beside the one that sends it.
- You are shown as online only while Tern is in front, not all day while it runs in the tray.

### Fixed

- Undo send gives a message back with its mentions and the message it answered. Scheduled messages and drafts
  keep them too.
- Polls that allow several answers are sent, and a poll is sent once even if the connection drops.
- A message that WhatsApp refuses is shown as failed instead of sent.
- Tern reconnects at once when the computer wakes up or the network returns, not up to 15 minutes later.
- The first import of your history continues where it stopped if you quit Tern while it runs.
- Edits and deletions that arrive before the message they belong to are no longer lost.
- Guessing the passcode of locked chats is slowed down after five wrong tries, as it already was for the lock.
- Messages that arrive while you quit Tern are stored before it closes.
- During focus hours, reactions and mentions stay quiet as well. Keywords and chats set to always notify still
  come through.
- Status, calls, starred messages and the search open in a narrow window while a chat is open.
- Files of messages that were deleted or have disappeared are deleted as well.
- A damaged archive no longer keeps Tern from starting, and settings that cannot be read are no longer replaced
  by the defaults. The old files are kept.

## 0.1.0 - 2026-12-23

The first version.

- Linking with a QR code or a phone number, and a made-up account to look around in without one (`--demo`).
- Chats and groups with formatted text, replies, edits, reactions, forwards, polls, contacts, places, stickers,
  voice messages, photos, videos and documents, and status updates.
- A search across all messages, folders, favourites, locked chats, starred messages, private notes, statistics
  and export.
- Scheduled messages, reminders, snippets and Undo send.
- Eight styles with a setting for every part, a look for a single chat, and looks as files.
- A passcode, ghost mode, discreet mode and a way to stay out of screenshots.
- The tray, Windows notifications with keywords and focus hours, and several accounts side by side.
- Incoming calls were shown and could be declined, but not answered.

[Unreleased]: https://github.com/Antinity/tern/compare/v1.2.0...HEAD
[1.2.0]: https://github.com/Antinity/tern/releases/tag/v1.2.0
[1.1.0]: https://github.com/Antinity/tern/releases/tag/v1.1.0
[1.0.0]: https://github.com/Antinity/tern/releases/tag/v1.0.0
