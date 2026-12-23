# Tern: design rules

**Thesis.** A Mac-quality messenger that happens to run on Windows. The conversation is the page;
everything else is quiet. Customisation changes the character of the app, never its legibility.

* **Type.** Inter only. 13 px interface, 14 px messages (user-scalable), 11 px metadata, 22 px
  semibold for pane titles. Emphasis is weight, never another family.
* **Colour.** One accent, spent on: primary action, selection, unread, own voice progress. One grey
  family per theme. Red is reserved for destructive actions and failures.
* **Shape.** Controls 8, rows 10, cards and popovers 12, dialogs 16, pills and avatars round.
  Bubble radius is the user's.
* **Spacing.** 4 px grid. Sidebar rows 64 px (cozy), 52 px (compact), 76 px (roomy).
* **Icons.** Phosphor regular, fill when active. No emoji in chrome.
* **Motion.** Frequency decides: hover and press under 120 ms; messages, popovers and sheets are
  150 to 280 ms with a strong ease-out or a critically damped spring; nothing the user is reading
  moves for style. Exits are quicker than entrances. Windows' "show animations: off" is honoured.
* **States.** Every list has an empty state that says how to fill it. Failures appear next to what
  failed, with a retry.
