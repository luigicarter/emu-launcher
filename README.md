# emu launcher

A single standalone launcher (`emu-launcher.exe`) for Xbox Series PC compatibility layers on Windows 10/11 x64. No game files are included: you need your own copy of the game.

Supports five first-class tabs:
- **larp** (NVIDIA, AMD, Intel Arc)
- **VODKA** (`skuza/vodka` — NVIDIA GeForce RTX primary, with experimental AMD Radeon RDNA 2+ support in `v0.7.0+`)
- **Darner** (`TrustNo1/Darner` — high-speed single-exe build for NVIDIA GeForce RTX and AMD Radeon)
- **larp-amd** (`iceboerg00/larp-amd` — tuned for AMD Radeon RX 6000 / RX 7000 / RX 9000, with NVIDIA and Intel support)
- **MiniXS** (`Androtim/MiniXS` — low-VRAM single-exe runtime tuned for 8–16 GB AMD Radeon and NVIDIA GeForce RTX GPUs, pre-release `-rc` channel)

## Get it

Download `emu-launcher.exe` from the [Releases page](https://github.com/luigicarter/emu-launcher/releases) and put it anywhere. It keeps its files in `Documents\emu-launcher`.

## Play

1. **Game folder**: pick the folder with your game files (`game_scarlett_master.exe` and `MicrosoftGame.Config`) — shared across every tab.
2. **Game exe**: detected automatically inside the game folder, or pick it manually.
3. **Install / Setup**: install the emulator you want on its tab in one click. Every download is verified strictly against SHA-256 before unpacking or swapping (`digest`, `.sha256` sidecar, `SHA256SUMS.txt`, or release-note checksum).
4. **Runtimes & Launch**: run any required runtime setup (`get-runtimes.ps1`, `get-d3d12`, `get-dlss`, `get-fsr`, or administrator `nv-profile`), pick **Launch options** (display mode, Series X/S console profile, quiet logs) and press **LAUNCH**.

## Unified Shared Saves & Per-Port Settings

- **One live save folder (`AppData\Local\larp\data\<TITLEID>\saves`)**: every port shares the exact same live saves seamlessly via Windows NTFS directory junctions (`saves` and `storage` linked from `<port_home>\data\<TITLEID>\` to `AppData\Local\larp\data\<TITLEID>\`, with automatic fallback if junctions are unavailable).
- **Isolated per-port `settings.ini`**: each port keeps its own `<port_home>\data\<TITLEID>\settings.ini` and `controls.ini` so differing settings never collide or overwrite another port's configuration.
- **In-pane Launch options + Settings editor**: every port pane (`VODKA`, `Darner`, `larp-amd`, `MiniXS`) exposes both its **Launch** controls and a dedicated **Settings** sub-tab with search, changed-option counts, and Reset to defaults for that port's own `settings.ini`.
- **Automatic backups & standalone save import**: switching runners backs up your shared saves to `Documents\emu-launcher\backups` (newest ten kept). **Back up now** and **Open backups** live on every Launch tab, and if newer saves exist in a standalone port folder (`Darner`, `jaxe`, `ReVIctory`, `GimzzyLarp`, `vodka-rdna`), an **Import newest save** banner appears automatically.
- **Updates & self-update**: releases are fetched directly from upstream GitHub and `git.larpcity.xyz` / `git.gtahub.st` mirrors with SHA-256 verification before atomic installation.

## Build the launcher from source

```powershell
cargo build --release -p emu-launcher
```

The program is `target\release\emu-launcher.exe`.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
