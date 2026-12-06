# emu launcher

A launcher for translation layers. It supports larp only for now. One
standalone `.exe`, Windows 10/11 x64 only. No game files are included: you need
your own copy of the game.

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
3. **Setup** tab → **Install larp**: one click. It picks the AMD or NVIDIA build
   for your card.
4. Press **LAUNCH**. The first launch compiles shaders once, which takes a few
   minutes.

## Good to know

- **Saves** live in one folder for every translation layer and larp build,
  `AppData\Local\larp\data`, so switching keeps your progress. When you switch to
  another runner, the launcher backs your saves up first, to
  `Documents\emu-launcher\backups` (the newest ten are kept). **Back up now** is
  on the Launch tab.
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
  one click updates them.
- Building larp from source is optional (**Setup** → **Build from source**). A
  source build borrows D3D12, FSR and DLSS from the installed larp.

## Build the launcher from source

```
cargo build --release -p emu-launcher
```

The program is `target\release\emu-launcher.exe`.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
