# os-launcher

Lightweight cross-platform OS launcher: hardware checks, hardware-aware OS recommendations,
and verified downloads directly from official mirrors.

- **Stack:** Rust + Tauri v2 (single portable binary, ~5–15 MB), plain HTML/CSS/JS UI.
- **License:** MIT.

## What works today (v0.1)
- `catalog/os-catalog.json` — starter catalog (Debian 13, Ubuntu 24.04 LTS, Fedora 43, Arch, Alpine)
  with hardware requirements, use cases and official ISO URLs + SHA256.
- `scripts/healthcheck.py` — catalog validation + live HTTP HEAD + SHA256SUMS comparison
  (also in `scripts/healthcheck.Dockerfile` for Alpine and `.github/workflows/healthcheck.yml`).
- Tauri skeleton with a working **pre-flight check**: internet, free disk, RAM, CPU
  architecture/cores, GPU, UEFI/BIOS, Secure Boot → checks list + ranked OS recommendations.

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
- **v0.2:** downloads with pause/resume, SHA256 verification, bootable USB writer, VM test,
  dual-boot prep.
- **Later:** modular AI-OS layer (Core, Policy Engine, Profiles, AI orchestrator) — see
  [docs/architecture.md](docs/architecture.md).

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
scripts/            healthcheck.py + Dockerfile
src-tauri/          Rust backend (preflight, catalog, recommend)
ui/                 frontend (index.html, style.css, app.js)
.github/workflows/  CI (catalog-healthcheck, ci) + release build (release.yml)
docs/               architecture.md
```
