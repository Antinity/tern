# Tern: design rules

**Thesis.** A Mac-quality messenger that happens to run on Windows. The conversation is the page;
everything else is quiet. Customisation changes the character of the app, never its legibility.

## Foundations

* **Colour** comes only from `cx.look().t` (`Tokens`), never a literal. One accent, spent on: the
  primary action, selection, unread, own voice progress. Red (`t.danger`) only destroys or fails. Yellow
  (`t.sun`) is a new version of Tern and nothing else.
  `t.text` / `t.text2` / `t.text3` are primary / secondary / metadata.
* **Type.** Inter only. 13 px interface, `look.a.text_size` for messages (14 default), 11 to 12 px
  metadata, 20 px bold pane titles. Emphasis is weight, never another family. Line height is set
  explicitly wherever the size is.
* **Shape.** Controls 8, rows 10, cards and popovers 12, dialogs 16, pills and avatars round.
  Bubbles use `look.a.radius`; avatars `look.avatar_radius(size)`.
* **Spacing** is on a 4 px grid, and everything stands on the lines of the next section.
* **What floats** is solid, frosted glass or liquid glass, as chosen, and gets that from `ui/glass.rs`: a card is
  `glass::card(div, part, radius, look)` (`kit::surface`, dialogs, tooltips and notices are), a ground of its own
  `glass::sheet`, controls over a picture `glass::over`. The renderer shows what was drawn before the pane, so it is
  painted after that. No border and no shadow on glass: its rim is light, and its shadow belongs to it.
  Quiet text on glass is stronger (`Look::on_glass`); wrap what lies on it in `glass::lying`. Never glass on glass,
  and never bubbles, rows or pages: inside a pane there are only translucent fills.
* **Icons** are Phosphor by name (`kit::icon("star", 18., colour)`, `-fill` when active, `-bold` at
  12 px and below). No emoji in chrome. Check the name exists in `assets/icons`. `view-once` is made of two of
  them; without the 1 in it, the dashed circle stands for status and nothing else.
* **Emoji** follow the chosen set, so nothing draws them by font: anything people wrote goes through
  `kit::words`, `shown`, `marked` or `styled`, a single one through `kit::emoji(text, side)`.
* **Motion** goes through `motion::enter`, `Look::place`, `Look::transition(ms)`, `Look::spring(ms)` and
  `Look::ease(t)`, which carry the chosen speed and easing. Hover and press are instant. Entrances 150
  to 280 ms, exits quicker. Nothing moves when `look.still`.
* **Indicators** (`nav::toast`) float in the top right corner; one that repeats has a `slot`.

## The grid

Things that stand beside each other line up. The constants are in `kit.rs`; do not write these numbers.

* **Horizontal lines.** The centres of the rail's icons are at 28, 72, 116, 160 ... (`BEAT` = 44 apart),
  and every column uses the same lines: a header (`kit::bar()`, `BAR` = 56) has its title and buttons
  centred on 28, like the window buttons; what comes directly below it (search field, pinned message,
  search bar, tabs) is `STRIP` = 32 high and starts at 56, so it is centred on 72; the row after that
  (filter chips, first row of a menu-like list) is centred on 116, and rows of 40 with a gap of 4 stay
  on the lines from there.
* **From the bottom.** The composer, my picture on the rail and the bottom bar are strips of `FOOT` =
  64 centred on 32. Round buttons and the one-line field are 40 high.
* **Vertical lines.** Content starts and ends `GUTTER` = 16 from the edges of its column: titles, search
  fields, chips, list pictures, times and counts, the pinned bar, message pictures, my bubbles, the
  composer's outer buttons, panel icons. A highlight behind a row reaches 8 px further out than its
  content (row margin 8, padding 8 including its border).
* **Icon buttons** are 32 with a 19 px glyph. The glyph, not the button, is on the gutter: put the button
  `EDGE` from the edge. Icons above pictures (Archived, menu rows above a list) are centred on the
  pictures, and their labels start where the names start.
* **Inside a row** everything is centred on one line, or on two shared lines: name and time share a
  baseline, preview and badge share a baseline.
* **Window buttons.** The rightmost header leaves `shell::captions_width(cx)`; the leftmost one
  `shell::lights_width(..)`. The leftmost column ends with `shell::bottom_bar(cx)`.

Check with `zoom 1.6` in the off-screen driver.

## Rules of behaviour

* Every list has an empty state that says how to fill it (`kit::empty`). Failures appear next to what
  failed, in a plain sentence, with a way to retry.
* Everything clickable has hover, press, keyboard focus and disabled states, a role and an accessible
  name. The kit widgets already do. Icon-only buttons always name themselves.
* What has the keyboard has a line of two pixels: `kit::ring` inside its edge, or `kit::around` it where it is filled
  or a picture. Nothing is drawn below it, where a fill that lets its ground through would take on the colour.
* A plain string is only drawn. What a screen reader has to find is `kit::read`, what it says by itself `kit::aloud`,
  and `kit::say` tells the row the arrows are on while a field keeps the keyboard. Nothing without an id and a role
  may have the keyboard, or the whole window is read out instead.
* A channel is no chat. It is in no list, count, badge or folder of chats and stays silent until it is unmuted; what
  can be done with a message there is decided by `can` in `ui/chat`, and nothing that needs to write is offered.
* Destructive actions ask first (`nav::confirm`) and the button says the verb: "Delete chat". What only
  others notice asks with `nav::propose`. Enter on a focused button is that button's, also in a dialog.
* What opens above the window goes through `nav::{menu, popover, dialog, viewer}`: that keeps Tab inside it,
  gives the keyboard back afterwards and silences the tooltips below it.
* A conversation that is left with files, a recording or an edit in it is set aside, not dropped.
* Copy is sentence case, short, without exclamation marks, jargon or em dashes. Buttons are verbs.
* Whatever offers to call goes through `call::place`, which asks before the phones of a whole group ring.
* Why there is no connection stands above the conversation, and above the list while none is on screen, with what helps
  beside it (`ui/offline.rs`). The backend gives the reason in whole sentences, or none when it was only lost.
* Files can be dropped anywhere on a window. `ui/drops.rs` frames where they land, or says why they land nowhere.
* In discreet mode names and text go through `kit::private`; pictures are hidden. In the conversation the
  real content is laid out and covered, so that nothing changes its size when it is uncovered.
* Nothing names anybody while `Hub::locked` is set: not notifications, not a call, not a reminder.
* A shortcut is a line in `ui/keys.rs`, and people can give it other keys or none. Write `keys::of::<NewChat>(cx)`
  wherever it is shown, never the keys themselves.
* Keyboard first: Escape leaves the innermost thing, Enter does the main thing, arrows move in lists.
  A column that scrolls follows the keyboard: `kit::follows` on the column, `kit::in_sight` around what
  has to be seen as a whole (the rows of a `kit::section` already are).
* Work off the interface thread for anything over a few milliseconds (`cx.background_spawn`).
* Films that move side by side are a `video::Reel` each, read once and held. An open decoder takes 65 MB.
* What is done to a photo before it is sent is a list in the pixels of that photo (`ui/editor/marks.rs`). The screen
  and the result are both drawn from the same steps, so they look alike, and undo is another list. What is hidden
  takes nothing from what is below it: not even its average, which would be enough to find out a number.

## Windows of a call

A call lives in a small window of its own (`ui/call`), in front of everything and never in the way: it takes no
focus when somebody calls, stays inside the screen, remembers its place and folds to a pill. The conversation
shows a strip that leads back to it.

## Windows of a chat

A chat can have a window of its own (`ui/popout`), which is never smaller than the main one can be made. It is open
in one place at a time, and the main window says where. Go through `nav` for everything that opens: `nav::layers` finds
the window it was asked in, `nav::shell` always means the main one, and `nav::in_front` brings that forward as well.

## Notifications

`notify` decides and words them, `toast` hands them to Windows. A chat has one, with its last messages in it, and it
goes when they are read, here or on the phone. What may not be seen has no name, no text and no field (`must_hide`).

## The wallpaper

`scripts/doodles.py` draws the doodles and packs them into `assets/wallpaper/doodles.svg`; change them there. The
tile is printed once per size and colour, off the interface thread, in the hue of the ground.
