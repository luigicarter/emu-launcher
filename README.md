# emu launcher

A launcher for translation layers. Right now it supports larp only.

- Standalone: one `.exe`, no installer, no console window. It talks to the
  network only to ask GitHub for larp's releases and its own, and to download
  what you ask for.
- Windows only (Windows 10/11, x64).
- Everything it keeps lives in `Documents\emu-launcher`: `settings.toml`,
  `logs\`, and larp's default home, `Documents\emu-launcher\larp`.

No game files are included. You need your own copy of the game.

## Download

Get `emu-launcher.exe` from the Releases page of
https://github.com/luigicarter/emu-launcher and put it anywhere you own, such as
`Documents\emu-launcher` or the desktop. It keeps everything in
`Documents\emu-launcher`, wherever the exe is.

## Updates

The launcher looks for a newer release of itself once at every start (in the
background; the window never waits). When there is one, an **Update to v...**
button appears at the right of the top bar. Click it: the new exe is downloaded
next to the running one, its SHA-256 is checked against the digest GitHub lists,
the old exe is renamed to `emu-launcher.old.exe` (deleted at the next start) and
the launcher restarts into the new version. Your settings and logs stay as they
are. The exe's folder has to be writable by you; if it is not (for example
`C:\Program Files`), move the exe into a folder you own.

The small `v<version>` menu in the top bar has *Check for updates*, *Release
notes* (the Releases page) and *Open the emu-launcher folder*.

`emu-launcher.exe --update` does the same without a window and without a
restart: it writes `Documents\emu-launcher\logs\launcher\update-<time>.log`
(and prints it to the console it was started from) and exits with 0 (updated,
already up to date, or no releases yet) or 1 (failed). From PowerShell run it as
`Start-Process -Wait -PassThru .\emu-launcher.exe --update` to wait for it and
read its exit code (the exe is a window program, so PowerShell does not wait
for it otherwise).

## The larp tab

The window is plain egui in dark mode. A top bar has one tab per supported
layer (only "larp" today) and, on the right, the GPU the launcher found. larp's
page has three sub-tabs.

**Launch**

- *Game*: the game folder, the game exe (found in the folder, or picked) and
  larp.exe, each with a Browse button.
- *Graphics*: display mode, FPS cap, upscaler and its quality, frame
  generation, and Reflex on NVIDIA cards. The rows follow the make of your GPU
  (for example DLSS and 3x/4x frame generation only appear on NVIDIA).
- *Memory*: larp's console profile, a lower-VRAM textures preset, and quiet
  logs.
- *Checks*: what stands between you and the Launch button: the game exe and its
  files, larp.exe, and the files larp needs beside it (see below).
- *Log*: the output of a launch.
- At the bottom of the window, always visible: the status line, a "close the
  launcher once the game is up" checkbox (it frees the launcher's video memory)
  and the LAUNCH button.

**Setup**

- *larp for this PC* is the one-click part. It shows your GPU, the build the
  launcher picks for it (the AMD build for AMD cards, the standard "nvidia"
  build for everything else; a drop-down can force either one), the install
  folder, what is installed and the newest release. One button does the work:
  *Install larp v1.x.y (121 MB)*, *Update to v1.x.y*, *Switch to the AMD build*
  or a disabled *Up to date*. It downloads the FULL zip from larp's official
  GitHub releases (https://github.com/gamingwithhomie/larp/releases), checks its
  SHA-256 against the digest GitHub lists (a mismatch deletes the download and
  stops), and unpacks it into the install folder. FSR and DLSS come with the
  package and are wired into the launch for you.
- An update replaces `bin\` and the package files but never `cache\`, `data\`,
  `logs\` or `game-dir.txt`, and keeps your `options.ini` and `controls.ini`. It
  refuses while larp is running. On a first install, larp's earlier data
  (`%LOCALAPPDATA%\larp\data`) is copied (not moved) into the new `data\`.
- The launcher checks for a new release once when it starts, if the last check
  is over six hours old (the checkbox turns that off). When an update is
  waiting, the Setup tab is marked.
- `emu-launcher --setup-larp` does the same without a window: it installs,
  updates or switches larp for this PC with your saved settings, writes
  `logs\larp\setup-<time>.log` and exits with 0 (done or already up to date)
  or 1 (failed).
- *Build from source (advanced)*, collapsed by default, is the earlier flow for
  people who build larp themselves: larp's source folder (a git clone with a
  `.larp-root` file), its branch, the installed tag and commit, and whether it
  has local changes. *Check now* runs a read-only `git fetch --tags origin`;
  *Update & build* runs `git pull --ff-only` and then
  `cargo build --release --locked -p larp` in that folder. It needs git, cargo
  and the DirectX shader compiler (dxc) installed, never pushes, merges or
  resets, and refuses while larp is running or the clone has local changes or
  local commits.

**Settings** has two inner tabs.

- *Game settings*: every option of larp's own `settings.ini` (the file its
  in-game F10 menu edits): a "Tested" section and a collapsed "Untested" one,
  each option with its values, description and when it takes effect, a filter
  box, and a Reset to defaults button (it asks first and keeps a backup).
  Changes are saved at once; while larp is running the page is read-only. The
  Graphics and Memory rows write the same file, so the two pages always agree.
- *Flags*: larp's `LARP_*` environment switches, passed to larp when you
  launch, so you can apply your own fixes and test things. Changes are saved
  in `settings.toml` at once and apply at the next launch.
  - The list is larp's own documentation (`docs/environment-variables.md`):
    from your source clone if you have one, else the copy the launcher saved
    in larp's home (`.emu-launcher-flags.md`, fetched for the installed release
    when you install or update, or the first time you open the tab), else a
    list bundled in the launcher (larp v1.1.2-amd). The page says which one it
    is showing.
  - *Set by the launcher* comes first: the switches the launcher works out for
    you, each with the value it will pass. The AMD face fix
    `LARP_HOST_MAX_WAVE=32` and the paths of the FSR, DLSS, cache, data and
    shader folders can be overridden or switched off here. The display mode
    (`LARP_DISPLAY_MODE`) and the log level (`LARP_LOG`) are shown as pointers
    to Display and Quiet logs on the Launch tab. The documentation's sections
    follow, each row with its default and description, a choice box or a text
    box, and a Reset button once you change it.
  - *Default* passes nothing for a documented switch (larp's own default
    applies) and the launcher's automatic value for its own. *Off*, on the
    launcher's own switches, stops the launcher passing it, even if your own
    environment sets it. A value you set replaces whatever the launcher or your
    environment would pass.
  - A setting is edited in one place only. A switch that larp's `settings.ini`
    names as the override of one of its options (`LARP_EXPOSURE`,
    `LARP_TEXTURE_DETAIL`, `LARP_FRAME_RATE` and so on: setting it would lock
    that option, so Game settings and F10 could not change it) is not a row
    here: the page shows "Set in Game settings → <option>" with an Open button
    that jumps to that option. Add a flag refuses those names and says where to
    change them, and a value stored for one (from an older build or a
    hand-edited `settings.toml`) is never passed; it is listed under *Your own
    flags* with a warning and a Remove button.
  - *Your own flags* holds switches that are not in the list: type a
    `LARP_NAME` and a value, and remove it later.
  - *Reset flags to defaults* (it asks first) clears everything you set here,
    stale entries included; the launcher's automatic flags stay.
  - The first lines of each launch log name the flags you set (`flags you set:
    none` when there are none), and the Launch tab notes how many are set.

## First start

On the first start the launcher creates `Documents\emu-launcher\`, its `logs`
folder, and a default `settings.toml` (an existing `settings.toml` is never
overwritten). Launch and update logs go to `logs\larp\`; the newest ten launch
logs are kept.

## Where larp goes

By default larp lives in `Documents\emu-launcher\larp`, which is where the
Setup tab's *Install* puts it (the install folder can be changed there; the
choice is saved in `settings.toml` as `larp_home`). The launcher looks for
`bin\larp.exe` first (the layout of larp's release package), then
`target
elease\larp.exe` (a source clone built in place). Or point it at your
own `larp.exe` with the Browse button on the Launch tab.

For a package install the launch also sets, for larp: `LARP_CACHE_DIR`
(`<home>\cache`), `LARP_DATA_DIR` (`<home>\data`), `LARP_DLSS_PATH` (the
package's `bin\dlss`) and `LARP_FSR_PATH` (its `binsr`), unless you have set
them yourself. A package install is recognised by the `BUILD.txt` of the
package or the `.emu-launcher-install.toml` marker the launcher writes.

The package brings, beside `bin\larp.exe`:

- `D3D12\`: `D3D12Core.dll` and `d3d12SDKLayers.dll` of the D3D12 Agility SDK
  (larp asks for this folder itself; without it the game cannot create its
  device).
- `fsr\`: AMD's FidelityFX DLLs (upscaling and frame generation) and `dlss\`:
  NVIDIA's DLSS DLLs.
- `SDL3.dll`: for DualSense and DualShock 4 pads.
- The replacement shaders (a `shader-replace` folder).

A larp.exe you pick yourself, or one from a source build, needs the same files
beside it (the Checks list tells you what is missing).

The game exe has to sit with its game files: larp mounts the exe's folder as
the game drive, so `MicrosoftGame.Config` must be in the same folder.

## Build from source

```
cargo build --release -p emu-launcher
```

The program is `target\release\emu-launcher.exe`. The Rust toolchain is pinned
in `rust-toolchain.toml`.

## Releasing

For the maintainer. A release is made only by pushing a version tag:

1. Bump `version` under `[workspace.package]` in `Cargo.toml` (and let
   `Cargo.lock` follow), and commit.
2. `git tag v<version>` (for example `git tag v0.2.0`).
3. `git push origin main v<version>`.

The workflow in `.github/workflows/release.yml` checks that the tag is
`v` plus the Cargo.toml version, runs `cargo test --workspace --locked`, builds
`cargo build --release --locked -p emu-launcher` and publishes the release with
`emu-launcher.exe` attached (GitHub adds its SHA-256 digest, which the launcher
requires). Running launchers offer the update at their next start.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
