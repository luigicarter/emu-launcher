# emu launcher

A launcher for translation layers. It supports larp, and VODKA on NVIDIA
cards. One standalone `.exe`, Windows 10/11 x64 only. No game files are
included: you need your own copy of the game.

## Get it

Download `emu-launcher.exe` from the
[Releases page](https://github.com/luigicarter/emu-launcher/releases) and put it
anywhere. It keeps its files in `Documents\emu-launcher`.

## Play

1. **Launch** tab → **Game folder**: pick the folder with your game files (the
   one with `game_scarlett_master.exe` and `MicrosoftGame.Config`).
2. **Game exe**: found in that folder automatically, or pick
   `game_scarlett_master.exe` yourself. It must stay inside the game files
   folder.
3. **Setup** tab → **Install larp**: one click. It picks the AMD, Intel Arc or
   standard (NVIDIA and others) build for your card. **Offer pre-releases** adds
   the release candidates (test builds) of the chosen build; a build with no
   stable release yet (Intel Arc for now) uses its test builds either way.
4. Press **LAUNCH**. The first launch compiles shaders once, which takes a few
   minutes.

## Good to know

- **Saves** live in one folder for every translation layer and larp build,
  `AppData\Local\larp\data`, so switching keeps your progress. When you switch to
  another runner, the launcher backs your saves up first, to
  `Documents\emu-launcher\backups` (the newest ten are kept). **Back up now** is
  on the Launch tab.
- **Optimized textures** (Launch tab → Memory) lowers larp's texture detail one
  level and nothing else: larp's streaming budget stays automatic, because a
  budget set too low leaves textures blurry or missing.
- **Settings** → **Game settings** is larp's in-game settings; **Settings** →
  **Flags** is larp's `LARP_*` switches, for fixes and testing, with a Reset
  button.
- On an **NVIDIA** card, the first launch asks once for a one-time driver setup
  (it raises NVIDIA's shader heap for larp to avoid crashes). Windows asks for
  administrator permission for that one step only. **Setup** → **NVIDIA driver
  profile** does it any time.
- **Setup** asks where to put larp. If you already have larp somewhere, point
  the launcher at it (**I already have larp…**) and it updates that copy in
  place. Your saves live in AppData, so moving the larp folder is safe, and its
  shader cache moves with it.
- **Updates**: the launcher and larp each tell you when a new version is out;
  one click updates them. larp's releases are read from both git.larpcity.xyz
  (larp's own server, where a release appears first) and GitHub, and a download
  is checked against its SHA-256 before it is installed.
- Building larp from source is optional (**Setup** → **Build from source**). A
  source build borrows D3D12, FSR and DLSS from the installed larp.

## VODKA

[VODKA](https://github.com/skuza-oss/vodka) is skuza's separate fork of larp for
NVIDIA cards. It has a tab of its own.

- **NVIDIA GeForce RTX only.** On an AMD or Intel card the VODKA tab is greyed
  out, with the reason on hover (AMD cards crash in its shader compiler; use
  larp's AMD build there). It is also greyed out while the card is still being
  detected.
- **Install / Update** reads VODKA's releases from GitHub, or from the
  git.gtahub.st mirror when GitHub fails. The download is checked against the
  release's SHA-256 (GitHub's digest, else the release's `SHA256SUMS.txt`) and
  nothing unverified is installed. It goes to `Documents\emu-launcher\vodka`;
  an update replaces only VODKA's own files and keeps its runtimes, cache and
  anything you added.
- **Runtimes** (Direct3D 12 and the upscalers) are fetched by VODKA's own
  `scripts\get-runtimes.ps1`, which checks pinned hashes. The launcher starts it
  for you after an install; **Download runtimes** runs it again, and its log is
  one click away.
- VODKA has **its own shader cache**, apart from larp's. **Saves are shared**
  with larp and backed up automatically when you switch between the two, like
  switching larp builds. The game folder is the same one.
- **Open VODKA's settings** starts VODKA's own app for graphics, controls and PC
  Setup.

## Build the launcher from source

```
cargo build --release -p emu-launcher
```

The program is `target\release\emu-launcher.exe`.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
