# Deepspace

Deepspace is a disk usage viewer for the COSMIC desktop. It shows what fills a folder or a disk, suggests what
could be removed, and removes only what you pick and review.

![A folder as a ring chart beside its largest items](docs/images/overview.png)

The [manual](docs/MANUAL.md) explains each task, including exactly what each cleanup group removes.

## What it does

- Scans a folder or a whole disk and shows it as a ring chart or a treemap beside a list of the largest items.
- Suggests cleanups: caches, build folders, old downloads, leftovers of removed Flatpak apps and the Trash.
- Lists the largest and the old files, searches by name, and shows what grew since the last scan.
- Finds duplicate files by comparing their bytes. It ticks all but the oldest copy.
- Moves items to the Trash, or deletes them permanently after a second confirmation.
- Scans, and deletes, with the administrator password where your account is not allowed to.

## Install

On Ubuntu 24.04, Debian 13 or another system that uses .deb packages, download the `.deb` from the
[releases page](https://github.com/prestonbrown/cosmic-ext-deepspace/releases) and install it:

```sh
sudo apt install ./cosmic-ext-deepspace_0.1.1_amd64.deb
```

The release page also has `SHA256SUMS`. The package recommends `bubblewrap` (for thumbnails) and `pkexec` (for
administrator scans and deletes), and suggests `cosmic-ext-previewer` (for previews). To remove it, run
`sudo apt remove cosmic-ext-deepspace`.

## Using it

Start Deepspace from the app library, or run `cosmic-ext-deepspace FOLDER`. Click a disk or folder, open
folders in the chart, and mark what you want gone with a tick box or <kbd>Delete</kbd>. **Review…** lists the
marked items before anything happens. <kbd>Ctrl</kbd>+<kbd>?</kbd> shows the keys.

## Where data is stored

| Where | What |
|---|---|
| `~/.local/state/deepspace/recents.json` | The last eight folders you scanned |
| `~/.local/state/deepspace/history/` | Folder names and sizes from the last ten scans of each folder |
| `~/.local/state/deepspace/prefs.json` | Chart and filter choices |
| `~/.cache/thumbnails/` | Thumbnails, shared with other apps |

`XDG_STATE_HOME` and `XDG_CACHE_HOME` are followed, and `DEEPSPACE_STATE_DIR` moves the first three. The app's
log on standard error names the folders it scans and the items it removes.

## What it connects to

Nothing on the network. It uses the session D-Bus to reach the folder chooser, your file manager and
Previewer, and `pkexec` for administrator work.

## Known limits

- Linux only, with .deb packages for amd64.
- Cleanup looks for Downloads in `~/Downloads` only.
- In a window narrower than 980 pixels the list of pages is hidden, and in a small window the list beside the
  chart is cut off.
- Files of other users in shared folders such as `/var/tmp` cannot be removed.

## Building

You need a Rust toolchain that supports edition 2024, `just`, `pkg-config`, `libxkbcommon-dev` and
`libwayland-dev`.

```sh
git clone https://github.com/prestonbrown/cosmic-ext-deepspace
cd cosmic-ext-deepspace
just                                      # release build
target/release/cosmic-ext-deepspace       # run it
just check                                # format, clippy and tests
sudo just install                         # install under /usr
```

`just package` builds a .deb, and `tools/check-deb-local.sh` builds one for Ubuntu 24.04 in a container and
checks it on Ubuntu 24.04 and Debian 13.

## License

GPL-3.0-or-later. The built program links two GPL-3.0-only crates from libcosmic, so the binary is distributed
under GPL-3.0. Licenses of the crates it is built from are in `THIRD-PARTY-LICENSES.md`.

COSMIC is a trademark of System76, Inc. Deepspace is an independent project and is not affiliated with or
endorsed by System76.
