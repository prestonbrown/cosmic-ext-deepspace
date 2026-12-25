# deepspace design

A disk space app for COSMIC: see what fills a disk, review it, remove it.

## Crates

- `scanner`: scan engine, tree, finders, disks, removal. No GUI dependencies. Ships `dspace-scan`.
- `deepspace`: the libcosmic app. It holds no scan or removal rules of its own.

## Scan engine

- Worker threads share a stack of directories. Reading and `stat` happen without a lock. Each directory is then added
  to the tree in one short locked step, which also adds its size to every ancestor.
- The tree is one `Vec` of 48-byte nodes plus one name buffer. Children of a directory are contiguous. Ids never
  change: removing an item flags it and subtracts its size from its ancestors.
- A node stores allocated and apparent size, so switching needs no rescan.
- The app reads the tree while the scan runs. There is no event stream to keep up with.
- Hard links count once. Symlinks are never followed. Mount points are not crossed unless asked. `/proc`, `/sys` and
  `/dev` are never walked.

Budgets, on a warm cache with 4.3 million entries: scan under 1.5 s in the app, memory under 400 MB, no UI update over
16 ms, no CPU use when idle.

## Window

- **Sidebar:** disks with a used/free bar, places (Home, Downloads, Trash), recent folders, "Choose folder". Below them
  the tools: Cleanup, Largest files, Old files, What grew.
- **Main area:** path bar, then the list (largest first, with a share bar) beside the sunburst. Hovering or selecting
  in one marks the other. Narrow windows show one at a time.
- **Sunburst:** dark center with name and size, hairline dividers instead of wide gaps, so angles stay true to size.
  Strong top-level colors, lighter toward the rim. Deeper rings get thinner. A label appears only where it fits inside
  its segment: level where the name fits level, otherwise along the ring (turned on the lower half to read
  left to right). Segments too small to draw are merged into one gray "smaller items" segment. The selection gets an
  accent outline.
- **Details:** thumbnail, name, path, size, share of parent, item count, modified date, actions.
- **Review bar:** along the bottom while anything is marked: total, item count, "Review". Nothing is removed from the
  chart or a list directly.
- Follows the COSMIC theme, light and dark. Keyboard: arrows move, Enter opens, Backspace goes up, Space previews,
  Delete marks for removal, Ctrl+F searches.

## Removal

- A removal with nothing to report closes the review and shows a toast; after a move to the Trash it has Undo. The
  review stays only when something failed. Enter never presses a button that deletes.
- Items are marked first, then shown in a review list with sizes, where each can be unticked.
- The default is the trash, following the freedesktop trash spec, on the item's own disk. The review says that space is
  freed only when the trash is emptied.
- "Delete permanently" is a separate choice in the same review, for anything marked. It needs a second confirmation
  that names the count and size. It is never the default and never remembered.
- Never removable: `/`, mount points, the home folder itself, top-level system folders, and any ancestor of these.
- When an item is marked, its kind must still match the scan, and for a file its modification time too. Its device, inode and kind are kept then, and checked again just before removal, without following symlinks.
  Deletion does not follow symlinks or cross mounts. A failure leaves the item marked, with the reason.
- The tree updates in place from what was really removed.

## Cleanup

Categories on the left, their items on the right, each with a size, a reason and a checkbox. Nothing is ticked at
first. A folder belongs to one category only, and nested matches count once.

| Category | Matches |
|---|---|
| Build folders | `target` beside `Cargo.toml`, `node_modules` beside `package.json`, `.venv`/`venv` with `pyvenv.cfg`, `build` with `CMakeCache.txt`, any folder with a valid `CACHEDIR.TAG` |
| App caches | entries of `~/.cache` and `~/.var/app/*/cache` |
| Package caches | `~/.cargo/registry`, `~/.npm/_cacache`, `~/.gradle/caches`, pip, uv, Go modules |
| Old downloads | entries of the Downloads folder not modified for 90 days |
| Trash | trash folders on the scanned disk |

## Previews

Space shows the file through cosmic-ext-previewer's D-Bus service, or its command when the service is unavailable. The
details panel uses the desktop's thumbnail cache, then the `thumbnailers` installed on the system, which include the
previewer's. deepspace links none of the previewer's code: its viewers bring PDF, video and CAD libraries that this
app does not need. Without the previewer, Space offers the default app.

## Full disk view

Scanning a disk from its root adds two segments: free space, and "not readable" (used space minus what was found).
"Scan as administrator" runs `dspace-scan` through polkit and reads its tree back. It only reads. Items found that way
can be removed only with the user's own permissions.

## What grew

After a scan, folder sizes down to a 10 MB cutoff are saved per root. The next scan of that root lists the folders that
grew or shrank, deepest cause first, with the date of the earlier scan. Only folder names and sizes are stored, locally,
for the last 10 scans.

## Later

Duplicate files (compared byte by byte), treemap view, Flatpak.
