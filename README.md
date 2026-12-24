# os-launcher

Lightweight cross-platform OS launcher: hardware checks, hardware-aware OS recommendations,
and verified downloads directly from official mirrors.

- **Stack:** Rust + Tauri v2 (single portable binary, ~5–15 MB), plain HTML/CSS/JS UI.
- **License:** MIT.

## What works today (v0.4)
- `catalog/os-catalog.json` — curated catalog of 14 OS entries with hardware requirements,
  use cases and official ISO URLs + SHA256. Direct downloads with curated older versions:
  Debian 13 (+ 13.7.0) / 12, Ubuntu 26.04 (+ 26.04) / 24.04 (+ 24.04.4) / 22.04,
  Fedora 43, Arch (+ 2026.11.01, 2026.10.01), Alpine 3.25 (+ 3.24.1, 3.23.1, 3.22.1),
  Kali 2026.4 (+ 2026.3), Parrot Security 7.5 (+ 7.4). Link-only official pages:
  ChromeOS Flex (recovery image, not an ISO), Windows 11, Windows 10 and Windows Server
  2025 Evaluation (Microsoft has no stable direct ISO URL/SHA256).
- **Pre-flight check**: internet, free disk, RAM, CPU architecture/cores, GPU, UEFI/BIOS,
  Secure Boot → checks list + ranked OS recommendations.
- **ISO downloads** — streaming download from the official source with progress, cancel,
  HTTP Range resume (`.part` file kept on cancel/error) and SHA-256 verification.
  Pick the OS and version (latest or curated older) and save folder in the app.
- **Bootable netboot USB** — turn a ~2 MiB USB stick into a menu that boots a PC and
  downloads an installer over the internet (wired Ethernet). BIOS + UEFI image and a
  Secure Boot (UEFI) image; see [netboot/README.md](netboot/README.md).
- `scripts/healthcheck.py` — catalog validation (including curated versions + link-only
  entries) + live HTTP HEAD + SHA256SUMS comparison for every direct ISO
  (also in `scripts/healthcheck.Dockerfile` for Alpine and `.github/workflows/healthcheck.yml`).

## Download & releases

Pre-built installers are published on the [Releases](https://github.com/eswoldd-ux/os-launcher/releases) page:

| Platform | Packages |
|---|---|
| Windows (x64) | `.msi` + NSIS `.exe` installer (unsigned — SmartScreen may warn) |
| Linux (x86_64) | `.deb`, `.rpm`, `.AppImage` |
| macOS (universal) | `.dmg` for Apple Silicon + Intel (unsigned) |

Releases are built automatically from `v*` tags by `.github/workflows/release.yml`
(Tauri build matrix: Ubuntu 22.04, Windows, macOS universal).

## Roadmap
- **v0.2:** ✅ bootable netboot USB writer.
- **v0.3:** ✅ ISO download engine (streaming, pause/resume, SHA-256 verify) + Kali/Parrot catalog.
- **v0.4:** ✅ curated older versions + expanded catalog (Debian 12, Ubuntu 26.04/22.04,
  ChromeOS Flex, Windows 10/11/Server link-only entries).
- **Next:** VM test, dual-boot prep, modular AI-OS layer (Core, Policy Engine, Profiles,
  AI orchestrator) — see [docs/architecture.md](docs/architecture.md).

## Development

```bash
# catalog health check (no dependencies beyond Python 3)
python3 scripts/healthcheck.py

# Docker (Alpine)
docker build -f scripts/healthcheck.Dockerfile -t os-launcher-healthcheck .
docker run --rm os-launcher-healthcheck

# Tauri app (requires Rust + platform webview deps: https://tauri.app/start/prerequisites/)
cd src-tauri
cargo tauri dev      # or: cargo tauri build
```

## Layout

```
catalog/            os-catalog.json + schema.json
netboot/            os-launcher.ipxe menu + README (bootable USB images)
scripts/            healthcheck.py + Dockerfile + build-netboot-images.sh
src-tauri/          Rust backend (preflight, catalog, recommend, usb, download)
ui/                 frontend (index.html, style.css, app.js)
.github/workflows/  CI (catalog-healthcheck, ci) + release build (release.yml)
docs/               architecture.md
```
