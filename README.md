# Deepspace

A disk usage viewer for the COSMIC desktop. It shows what fills a folder or a
whole disk as a sunburst chart beside a list of the largest items, and helps
free space without removing the wrong thing.

![The overview: a sunburst of the home folder beside its largest items](docs/images/overview.png)

## What it does

- Scans a folder or disk with several threads. A tree of 4.3 million entries
  scans in about a second on a warm cache and takes about 320 MB.
- A running scan shows a progress bar. A folder or disk is measured against its
  last scan, and a whole disk scanned as administrator against its used
  inodes; otherwise the bar just moves.
  Time left appears after a few seconds.
- Sunburst chart with angles true to size; click a folder to zoom in, the
  center or the Up button to go back up. At the top of a scan, the Up button
  scans the folder above. A switch above the chart shows the same folder as a
  treemap.
  The list beside it shows the same items. Names follow the ring where
  level text would not fit.
- **Cleanup:** build folders, app, browser and editor caches, package caches,
  Flatpak data left by removed apps, old system caches and temporary files,
  downloads unchanged for 90 days, and the Trash, grouped with tick boxes.
  Nothing is ticked for you. Cleanups that need a system tool (unused
  Flatpak runtimes, container images, old journal logs, apt and snap leftovers)
  are shown as commands to copy, never run.
- **Largest files, Old files** (unchanged for a year) and search by name. Each
  page has a chart (file types, age) and filters by type, size and age, which are
  kept between runs.
- **Duplicates:** files with the same bytes, checked by hash and then compared
  in full. In each group the oldest copy is kept and the rest are marked for
  review; a copy is removed only while another one still exists.
- **Thumbnails** of the selected file, and a full preview through
  [Previewer](https://github.com/prestonbrown/cosmic-ext-previewer) if it is
  installed.
- **What grew:** each complete scan is compared with the previous scan of the
  same folder. Folder names and sizes of the last ten scans are kept in
  `~/.local/state/deepspace/history`.
- **Whole disk:** scanning a disk's top folder also shows its free space and
  the space in use that the scan could not see.
- **Administrator rights**, through pkexec, for scanning folders your account
  can't open and for deleting items only permissions stood in the way of.

| ![Cleanup suggestions](docs/images/cleanup.png) | ![Largest files by type](docs/images/largest.png) |
|---|---|
| ![Duplicate files](docs/images/duplicates.png) | ![The treemap](docs/images/treemap.png) |

## Removing files

Marked items are listed in a review dialog first; untick anything to keep it.

- **Move to Trash** is the default.
- **Delete permanently** asks a second time and is never remembered.

![The review dialog](docs/images/review.png)

- Each item is checked again just before removal: if it is no longer the same
  file or folder (device, inode and kind), it is left alone.
- Removal never follows a symlink and never crosses into another disk.
- System folders, the top of other users' home folders, mount points and your
  own home folder are never removed, even with administrator rights.
- Items that failed only because your account lacked permission can then be
  deleted with the administrator password, after their own confirmation.
  These are deleted permanently. The helper that does it runs every check
  again itself.

## Install

On Ubuntu 24.04, Debian 13 or another system that uses .deb packages, download
`cosmic-ext-deepspace_0.1.0_amd64.deb` from the [releases page](https://github.com/prestonbrown/cosmic-ext-deepspace/releases)
and install it:

```sh
sudo apt install ./cosmic-ext-deepspace_0.1.0_amd64.deb
```

It recommends `bubblewrap` (external thumbnailers run only inside it) and `pkexec` (administrator scan and delete),
and suggests `cosmic-ext-previewer` for previews. Remove it with `sudo apt remove cosmic-ext-deepspace`.

## Building

Needs Rust and the libcosmic build dependencies (on Pop!_OS:
`libxkbcommon-dev`, `libwayland-dev`, `pkg-config`).

    just                 # release build
    just test            # tests; they never reach your desktop session
    just check           # format, clippy and tests
    just validate        # desktop file and AppStream metainfo

Run from the build tree:

    target/release/cosmic-ext-deepspace [FOLDER]

`sudo just install` installs to `/usr`; `just rootdir=DIR install` installs into a staging folder for packaging.

| Installed | Where |
|---|---|
| App | `/usr/bin/cosmic-ext-deepspace` |
| Helpers run through pkexec | `/usr/libexec/cosmic-ext-deepspace/dspace-scan`, `dspace-remove` |
| Polkit actions, so the password dialog says what it is for | `/usr/share/polkit-1/actions/` |
| Desktop file, metainfo, icons, man page | `/usr/share/...` |

To build the .deb on Ubuntu 24.04 in a container and check it on Ubuntu 24.04 and Debian 13: `tools/check-deb-local.sh`.
On a build machine, `tools/build-deb.sh` leaves the package in `dist/`. Licenses of everything linked are in
`THIRD-PARTY-LICENSES.md`.

## dspace-scan

The scanner also works on its own:

    dspace-scan ~/Projects            # a size tree in the terminal
    dspace-scan --json ~/Projects     # one JSON event per line
    dspace-scan --tree /              # the binary tree the app reads

## Layout

| Path | What |
|---|---|
| `crates/scanner` | Scan engine, finders, cleanup rules, history, guarded removal, `dspace-scan`, `dspace-remove` |
| `crates/deepspace` | The COSMIC app |
| `docs/DESIGN.md` | Design and budgets |
| `res/` | Desktop file, metainfo, icons, man page, polkit policy |
| `debian/`, `tools/`, `scripts/` | Packaging, release checks, third-party license list |

## License

The source is GPL-3.0-or-later. The built program links two GPL-3.0-only crates from libcosmic, so the binary is
distributed under GPL-3.0. COSMIC is a trademark of System76, Inc.; this is an independent project.
