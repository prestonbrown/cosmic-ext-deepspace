# Deepspace changelog

## 0.1.3 (2026-12-26)

- The window for removing files no longer ends the app when you press "Delete … as administrator…", or when you untick
  an item that is in the Trash and tick it again. The keyboard starts on the right button at every step.
- A removal with no problems shows a short message instead of a window. Moving to the Trash can be undone there.
- Enter moves to the Trash and closes the result, and never deletes. Escape goes back one step.
- Arrow keys, Enter and Delete no longer act on the list behind a dialog.
- "Freed" is said only for files that were really deleted.
- A file that could not be moved to the Trash shows a plain reason.
- About says "Source code".

## 0.1.2 (2026-12-24)

- Voice typing and input methods such as Fcitx can write in the text fields.
- The package now includes the licenses of the fonts built into it.

## 0.1.1 (2026-12-22)

- A file that changed since the scan is not removed, nor is a download or temporary folder with changes inside.
- Old downloads counts a folder as old only when nothing inside it changed for 90 days, and follows the Downloads folder set for your account.
- Emptying the Trash keeps the Trash folder, and items in a Trash are offered only permanent deletion.
- Other users' files in shared folders such as `/var/tmp` can be deleted as administrator.
- Closing the window finishes the removal under way first, and no longer risks a crash.
- Narrow windows keep every page reachable from a button in the header.
- The journal command is shown with `sudo`.
- The log no longer names files or folders.
- A menu with About Deepspace and a list of keyboard shortcuts (Ctrl+?).
- New user manual.

## 0.1.0 (2026-12-21)

- First release: a sunburst chart and a treemap of a folder or disk, cleanup suggestions, largest and old files, duplicates, search by name, and what grew since the last scan.
