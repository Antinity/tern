# Tern: design rules

**Thesis.** A Mac-quality messenger that happens to run on Windows. The conversation is the page;
everything else is quiet. Customisation changes the character of the app, never its legibility.

## Foundations

* **Colour** comes only from `cx.look().t` (`Tokens`), never a literal. One accent, spent on: the
  primary action, selection, unread, own voice progress. Red (`t.danger`) only destroys or fails.
  `t.text` / `t.text2` / `t.text3` are primary / secondary / metadata.
* **Type.** Inter only. 13 px interface, `look.a.text_size` for messages (14 default), 11 to 12 px
  metadata, 20 px bold pane titles. Emphasis is weight, never another family. Line height is set
  explicitly wherever the size is.
* **Shape.** Controls 8, rows 10, cards and popovers 12, dialogs 16, pills and avatars round.
  Bubbles use `look.a.radius`; avatars `look.avatar_radius(size)`.
* **Spacing** is on a 4 px grid. Pane padding 16. Headers are `shell::BAR` (56) high and drag the
  window (`window_control_area(WindowControlArea::Drag)`; buttons on them use `.on_bar()`).
  The rightmost header leaves `shell::captions_width(cx)` free.
* **Icons** are Phosphor by name (`kit::icon("star", 18., colour)`, `-fill` when active, `-bold` at
  12 px and below). No emoji in chrome. Check the name exists in `assets/icons`.
* **Motion** goes through `motion::enter`, `Look::place`, `Look::duration`, or `gpui_base::{spring,
  transition}` with `look.duration(ms)`. Hover and press are instant. Entrances 150 to 280 ms, exits
  quicker. Nothing moves when `look.still`. Nothing the user is reading moves for style.

## Rules of behaviour

* Every list has an empty state that says how to fill it (`kit::empty`). Failures appear next to what
  failed, in a plain sentence, with a way to retry.
* Everything clickable has hover, press, keyboard focus and disabled states, a role and an accessible
  name. The kit widgets already do. Icon-only buttons always name themselves.
* Destructive actions ask first (`nav::confirm`) and the button says the verb: "Delete chat".
* Copy is sentence case, short, without exclamation marks, jargon or em dashes. Buttons are verbs.
* In discreet mode names and text go through `kit::private`; pictures are hidden.
* Keyboard first: Escape leaves the innermost thing, Enter does the main thing, arrows move in lists.
* Work off the interface thread for anything over a few milliseconds (`cx.background_spawn`).
