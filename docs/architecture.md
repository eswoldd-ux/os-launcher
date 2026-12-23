# os-launcher — arkitektur

> Kort oppsummert: en lettvekts, kryssplattform OS-launcher (~5–15 MB, Rust + Tauri) som
> sjekker maskinvaren, anbefaler operativsystemer som passer PC-en og behovet, laster dem ned
> fra offisielle kilder med SHA256-verifisering og klargjør installasjon (USB / VM / dual-boot).
> På sikt legges et modulært, policy-styrt AI-lag oppå en minimal, herdet Linux-base.

## Del 1 — Launcher & Installer (v0.1 → v0.2)

```
os-launcher/
├─ catalog/              os-catalog.json + schema.json (godkjente domener, SHA256, krav)
├─ launcher/ (src-tauri) Rust + Tauri v2 backend: preflight, katalog, anbefalinger
├─ ui/                   Plain HTML/CSS/JS frontend (ingen rammeverk, lite fotavtrykk)
├─ scripts/              healthcheck.py + Alpine Dockerfile
├─ .github/workflows/    CI: schema-validering, healthcheck, tester + release-build på v*-tagger
└─ docs/                 denne fila + policy-modell
```

### Målbilde for v0.1 (denne milepælen)
- `catalog/os-catalog.json`: startkatalog (Debian, Ubuntu, Fedora, Arch, Alpine) med
  maskinvarekrav, bruksområder, offisielle ISO-URL-er, `sha256`, `sha256_url` og speil.
- `scripts/healthcheck.py`: strukturell validering + HTTP HEAD + sammenligning mot
  offisiell `SHA256SUMS` (Fedora-format støttes også). Kjørbar i `python:3.12-alpine`
  eller GitHub Actions, og åpner/oppdaterer et issue ved feil (`catalog-health`).
- Tauri-skjelett med **fungerende pre-flight**: internett, ledig disk, RAM, CPU-arkitektur
  og -kjerner, GPU, UEFI/BIOS og Secure Boot → trafikklys-sjekkliste + anbefalte distroer
  (poengscore per distro ut fra maskinvare + valgt bruksområde).

### v0.2 (neste milepæl)
- Direkte nedlasting med **pause/gjenopptaking** (HTTP Range), progresjon, resume etter restart.
- **SHA256-verifisering** av nedlastet ISO (sammenlignes med katalogens `sha256`).
- **Bootbar USB** (Windows: diskpart/PowerShell; Linux: `dd`/`cp`; macOS: `diskutil`),
  med sikkerhetsvakt (aldri systemdisk, bekreft enhetstørrelse).
- **VM-test** (opprette QEMU/KVM/Hyper-V/UTM-disk og peke på ISO) før man risikerer disk.
- **Dual-boot-klargjøring** (guide + plassreservering; ikke automatisk partisjonering i v0.2).
- Windows: peke på brukerens egen lovlige ISO eller lokal NAS (ingen videredistribusjon).

## Del 2 — Modulært «AI-OS»-lag (langsiktig)

Vi bygger **ikke** en ny kjerne. Launcheren ruller ut et kontrollag oppå en slank, sikker
Linux-base:

| Lag | Rolle | Eksempel |
|---|---|---|
| 1. Grunnlaget (Core) | Minimal, stabil, uforanderlig Linux-base | Debian minimal / Alpine + Podman/Distrobox, read-only root, automatisk oppdatering |
| 2. Regelverket (Policy Engine) | Deterministiske grenser for sikkerhet, brannmur, personvern og nettleser | `nftables`, AppArmor, YAML/JSON-policy, nettleserens `policies.json` |
| 3. Modulene (Profiler) | Isolerte «roller» som lastes inn ved behov og rulles tilbake etterpå | «Vanlig PC», «Gaming», «Arbeid/Dev» som containere/overlay-moduler |
| 4. AI-laget (Orkestrator) | Tolker brukerens ønske og skrur på **godkjente** moduler innenfor regelverket | Lokal LLM med begrensede verktøy (tool calling / MCP) |

### Prinsipper
- **Policy før AI:** AI-laget kan bare velge blant moduler som Policy Engine allerede har
  godkjent; det kan aldri utvide sine egne rettigheter.
- **Alt er reversibelt:** profiler og moduler er lagdelte og kan rulles tilbake.
- **Lokal-first:** lokal LLM (Ollama/LiteLLM) og MCP-verktøy; ingen skytilkobling uten
  eksplisitt policy.
- **Minimal base:** ingen utvidelse av kjernen — privilegier og tjenester holder seg
  innenfor det policyen tillater.

## Drift, sikkerhet og vedlikehold

1. **Åpen, men låst kildekode (MIT):** alle kan lese og verifisere koden. `main` er
   beskyttet med Branch Protection — endringer går via branch + Pull Request.
2. **Automatisk helsesjekk:** daglig jobb (`catalog-healthcheck` i GitHub Actions / Alpine
   Docker) sjekker `os-catalog.json` med HTTP HEAD og sammenligner `sha256` mot offisielle
   speil. Feil → issue med `catalog-health`-etikett.
3. **AI-assistert vedlikehold med human-in-the-loop:** en agent (Hermes) overvåker issues,
   verifiserer døde lenker/forslag og åpner PR på egen branch. Automatiske tester sjekker
   syntaks + godkjente domener (allowlist i `scripts/healthcheck.py`). Ingenting merges
   uten menneskelig gjennomgang — det hindrer både døde lenker og prompt injection fra
   offentlige issues.
