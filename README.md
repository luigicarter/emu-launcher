# emu launcher

A single standalone launcher (`emu-launcher.exe`) for Xbox Series PC compatibility layers on Windows 10/11 x64. No game files are included: you need your own copy of the game.

Supports five first-class tabs:
- **larp** (NVIDIA, AMD, Intel Arc)
- **Vodka Continued** ([ClemEsBot1/vodka-continued](https://git.gtahub.st/ClemEsBot1/vodka-continued)) and existing original VODKA installations
- **Darner** (`TrustNo1/Darner` — high-speed single-exe build for NVIDIA GeForce RTX and AMD Radeon)
- **larp-amd** (`iceboerg00/larp-amd` — tuned for AMD Radeon RX 6000 / RX 7000 / RX 9000, with NVIDIA and Intel support)
- **MiniXS** (`Androtim/MiniXS` — low-VRAM single-exe runtime tuned for 8–16 GB AMD Radeon and NVIDIA GeForce RTX GPUs, pre-release `-rc` channel)

## Get it

Download `emu-launcher.exe` from the [Releases page](https://github.com/luigicarter/emu-launcher/releases) and put it anywhere. It keeps its files in `Documents\emu-launcher`.

## Play

1. **Game folder**: pick the folder with your game files (`MicrosoftGame.Config` / `game_scarlett_master.exe`) — shared across every tab.
2. **Game exe**: detected automatically inside the game folder (root, `Files\`, or nested `MicrosoftGame.Config`), or pick it manually; each port keeps its own folder in `Documents\emu-launcher` and receives `*_GAME_DIR` + the exact executable path dynamically, so you never have to copy port binaries into the game folder.
3. **Standardized `Launch | Setup | Settings` tabs**: all five emulator panes (`larp`, `VODKA`, `Darner`, `larp-amd`, `MiniXS`) share the exact same 3-sub-tab layout:
   - **Launch**: hero readiness status (with one-click **Open Setup** when install/runtimes/update is needed), **Game & Saves** controls, full GPU-aware **Graphics** card (Display mode, FPS cap including per-port `120` / `240` caps, Upscaler, Upscaler quality, Frame generation, and Reflex on NVIDIA), **Memory** card (Series X/S console profile, Textures, Quiet logs), and pinned **LAUNCH** bar.
   - **Setup** (shown as **Setup (update)** when a newer build is waiting): About & repository link, SHA-256 verified Install/Update (`digest`, `.sha256` sidecar, `SHA256SUMS.txt`, or release-note checksum), and **Runtimes & setup** (`get-runtimes.ps1`, `get-d3d12`, `get-dlss`, `get-fsr`, or administrator `nv-profile`).
   - **Settings**: full searchable editor for that port's own isolated `settings.ini`, synced live with the Graphics & Memory controls on Launch.

## Unified Shared Saves & Per-Port Settings

- **One live save folder (`AppData\Local\larp\data\<TITLEID>\saves`)**: every port shares the exact same live saves seamlessly via Windows NTFS directory junctions (`saves` and `storage` linked from `<port_home>\data\<TITLEID>\` to `AppData\Local\larp\data\<TITLEID>\`, with automatic fallback if junctions are unavailable).
- **Isolated per-port `settings.ini`**: each port keeps its own `<port_home>\data\<TITLEID>\settings.ini` and `controls.ini` so differing settings never collide or overwrite another port's configuration.
- **VODKA "8 GB card" switch**: at the top of VODKA's **Memory** card, one switch sets what VODKA is tested with on an 8 GB RTX 3070: the Series S profile (shared with the other tabs) with frame generation and Neural Rendering off in VODKA's `settings.ini`. It writes those values once (F10 can still change them), shows as on whenever they are set, and turning it off puts back what it changed. On a card with 8 GB of video memory or less, a note suggests it while it is off.
- **Vodka Continued** is a community fork of skuza’s VODKA. **VODKA > Setup** checks for stable Windows releases on [GTA Hub](https://git.gtahub.st/ClemEsBot1/vodka-continued/releases). You can still launch the original. Before choosing **Switch to Vodka Continued**, close the game and its settings app and back up your VODKA folder, settings and saves. Switching installs into the existing folder and keeps your data, mods and runtimes. For a manual update, save `vodka-continued-win64.zip` and `SHA256SUMS.txt` from the same release together, then select **Install from zip…**. Both install paths verify the ZIP’s SHA-256.
- **In-pane Graphics & Settings sync**: every port pane (`larp`, `VODKA`, `Darner`, `larp-amd`, `MiniXS`) exposes both GPU-aware **Graphics / Memory** controls on **Launch** and a full **Settings** sub-tab with search, changed-option counts, and Reset to defaults for that port's own `settings.ini`.
- **Automatic backups & standalone save import**: switching runners backs up your shared saves to `Documents\emu-launcher\backups` (newest ten kept). **Back up now** and **Open backups** live on every Launch tab, and if newer saves exist in a standalone port folder (`Darner`, `jaxe`, `ReVIctory`, `GimzzyLarp`, `vodka-rdna`), an **Import newest save** banner appears automatically.
- **Updates & self-update**: releases are fetched directly from upstream GitHub and `git.larpcity.xyz` / `git.gtahub.st` mirrors with SHA-256 verification before atomic installation.

## Build the launcher from source

```powershell
cargo build --release -p emu-launcher
```

The program is `target\release\emu-launcher.exe`.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
