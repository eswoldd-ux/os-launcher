//! os-launcher — Tauri backend.
//!
//! Exposes these commands to the UI:
//!   * `preflight()` — automatic hardware + environment check
//!     (internet, free disk, RAM, CPU architecture/cores, GPU, UEFI/BIOS, Secure Boot)
//!   * `get_catalog()` — the bundled `catalog/os-catalog.json`
//!   * `recommend(hw)` — scores catalog entries against the hardware profile
//!   * `list_usb_drives()` / `create_bootable_usb()` — write the small netboot
//!     USB image (see the `usb` module) to a removable stick

mod download;
mod usb;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

// ---------------- data model ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightReport {
    pub os: OsInfo,
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub disks: Vec<DiskInfo>,
    pub gpus: Vec<String>,
    pub firmware: FirmwareInfo,
    pub internet: InternetInfo,
    pub checks: Vec<Check>,
    pub summary: Summary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsInfo {
    pub name: String,
    pub version: String,
    pub arch: String,
    pub family: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuInfo {
    pub model: String,
    pub physical_cores: usize,
    pub logical_cores: usize,
    pub arch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryInfo {
    pub total_gb: f64,
    pub available_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskInfo {
    pub name: String,
    pub mount: String,
    pub total_gb: f64,
    pub free_gb: f64,
    pub removable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareInfo {
    pub mode: String,          // "uefi" | "bios" | "unknown"
    pub secure_boot: String,   // "enabled" | "disabled" | "unknown"
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InternetInfo {
    pub online: bool,
    pub latency_ms: Option<u64>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub label: String,
    pub status: String, // "ok" | "warn" | "fail"
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub ok: bool,
    pub warnings: usize,
    pub failures: usize,
}

// ---------------- preflight ----------------

fn check_internet() -> InternetInfo {
    let start = std::time::Instant::now();
    // HEAD requests to two well-known HTTPS hosts; short timeouts so the UI never hangs.
    for url in ["https://cdimage.debian.org/", "https://github.com/"] {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(4))
            .timeout(Duration::from_secs(6))
            .build();
        if let Ok(resp) = agent.head(url).call() {
            let code = resp.status();
            if (200..400).contains(&code) {
                return InternetInfo {
                    online: true,
                    latency_ms: Some(start.elapsed().as_millis() as u64),
                    detail: format!("Connected to {url} (HTTP {code})"),
                };
            }
        }
    }
    InternetInfo {
        online: false,
        latency_ms: None,
        detail: "No outbound HTTPS connection to the OS mirrors. Downloads will not work until you are online.".into(),
    }
}

fn read_trimmed(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn detect_firmware() -> FirmwareInfo {
    #[cfg(target_os = "windows")]
    {
        // UEFI: C:\Windows\Boot\EFI exists (boot files for UEFI) — more reliable than GetFirmwareEnvironmentVariable.
        let uefi = PathBuf::from(r"C:\Windows\Boot\EFI").exists() || PathBuf::from(r"C:\EFI").exists();
        // Secure Boot state from the registry: HKLM\SYSTEM\CurrentControlSet\Control\SecureBoot\State\UEFISecureBootEnabled (1=enabled)
        let sb = std::process::Command::new("reg")
            .args(["query", r"HKLM\SYSTEM\CurrentControlSet\Control\SecureBoot\State", "/v", "UEFISecureBootEnabled"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.contains("0x1"))
            .unwrap_or(false);
        return FirmwareInfo {
            mode: if uefi { "uefi".into() } else { "bios".into() },
            secure_boot: if sb { "enabled".into() } else { "disabled".into() },
            detail: if uefi {
                "UEFI boot detected. Secure Boot ".to_string() + if sb { "is enabled." } else { "is disabled (some distros need it off or a signed shim)." }
            } else {
                "Legacy BIOS boot detected — use distros that still support BIOS (most do, but UEFI-only images will not boot).".into()
            },
        };
    }
    #[cfg(target_os = "linux")]
    {
        let efi = PathBuf::from("/sys/firmware/efi").exists();
        // EFI var file: /sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c (1 byte value at offset 4)
        let mut sb = false;
        if let Ok(bytes) = std::fs::read("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c") {
            sb = bytes.get(4).copied().unwrap_or(0) == 1;
        } else if let Some(s) = read_trimmed("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c") {
            sb = s.ends_with('1');
        }
        return FirmwareInfo {
            mode: if efi { "uefi".into() } else { "bios".into() },
            secure_boot: if sb { "enabled".into() } else { "disabled".into() },
            detail: if efi { "UEFI boot detected." } else { "Legacy BIOS boot detected." }.to_string(),
        };
    }
    #[cfg(target_os = "macos")]
    {
        // All Intel/Apple Silicon Macs use UEFI (Apple's firmware always boots UEFI).
        return FirmwareInfo {
            mode: "uefi".into(),
            secure_boot: "unknown".into(),
            detail: "UEFI boot (macOS). Secure Boot state is Apple-controlled.".into(),
        };
    }
    #[allow(unreachable_code)]
    FirmwareInfo { mode: "unknown".into(), secure_boot: "unknown".into(), detail: "Unknown platform".into() }
}

fn collect_disks() -> Vec<DiskInfo> {
    use sysinfo::Disks;
    let disks = Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .map(|d| DiskInfo {
            name: d.name().to_string_lossy().to_string(),
            mount: d.mount_point().to_string_lossy().to_string(),
            total_gb: d.total_space() as f64 / 1_073_741_824.0,
            free_gb: d.available_space() as f64 / 1_073_741_824.0,
            removable: d.is_removable(),
        })
        .collect()
}

fn collect_gpus(_sys: &sysinfo::System) -> Vec<String> {
    let mut gpus: Vec<String> = Vec::new();
    let comps = sysinfo::Components::new_with_refreshed_list();
    for c in comps.list() {
        let label = c.label().to_lowercase();
        if label.contains("gpu") || label.contains("graphics") || label.contains("vcore") {
            if !gpus.iter().any(|g| g == c.label()) {
                gpus.push(c.label().to_string());
            }
        }
    }
    // Linux: lspci is the most reliable source
    #[cfg(target_os = "linux")]
    if let Ok(out) = std::process::Command::new("lspci").arg("-mm").output() {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            let l = line.to_lowercase();
            if l.contains("vga compatible") || l.contains("3d controller") || l.contains("display controller") {
                gpus.push(line.trim().to_string());
            }
        }
    }
    // Windows: wmic/powershell fallback
    #[cfg(target_os = "windows")]
    if gpus.is_empty() {
        if let Ok(out) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "(Get-CimInstance Win32_VideoController).Name"])
            .output()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let l = line.trim();
                if !l.is_empty() && !gpus.iter().any(|g| g == l) {
                    gpus.push(l.to_string());
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if gpus.is_empty() {
        if let Ok(out) = std::process::Command::new("system_profiler").arg("SPDisplaysDataType").output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if line.to_lowercase().contains("chipset model") {
                    gpus.push(line.trim().to_string());
                }
            }
        }
    }
    if gpus.is_empty() {
        gpus.push("Unknown GPU".into());
    }
    gpus
}

fn arch_name() -> String {
    // Normalise Rust targets into the catalog's architecture names.
    match std::env::consts::ARCH {
        "x86_64" => "x86_64".into(),
        "aarch64" => "arm64".into(),
        "riscv64" => "riscv64".into(),
        other => other.to_string(),
    }
}

fn run_preflight() -> PreflightReport {
    let mut sys = sysinfo::System::new_all();
    sys.refresh_all();

    let os = OsInfo {
        name: sysinfo::System::name().unwrap_or_else(|| "Unknown OS".into()),
        version: sysinfo::System::os_version().unwrap_or_default(),
        arch: arch_name(),
        family: std::env::consts::FAMILY.to_string(),
    };

    let cpu = CpuInfo {
        model: sys.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_else(|| "Unknown CPU".into()),
        physical_cores: sys.physical_core_count().unwrap_or(1),
        logical_cores: sys.cpus().len().max(1),
        arch: arch_name(),
    };

    let memory = MemoryInfo {
        total_gb: sys.total_memory() as f64 / 1_073_741_824.0,
        available_gb: sys.available_memory() as f64 / 1_073_741_824.0,
    };

    let disks = collect_disks();
    let gpus = collect_gpus(&sys);
    let _ = &sys; // keep sys alive for gpu detection on all platforms
    let firmware = detect_firmware();
    let internet = check_internet();

    // ---- build checks (used by the UI to show a traffic-light list) ----
    let mut checks: Vec<Check> = Vec::new();

    checks.push(Check {
        id: "internet".into(),
        label: "Internet".into(),
        status: if internet.online { "ok".into() } else { "fail".into() },
        detail: internet.detail.clone(),
    });

    let best_disk = disks.iter().max_by(|a, b| a.free_gb.partial_cmp(&b.free_gb).unwrap_or(std::cmp::Ordering::Equal));
    if let Some(d) = best_disk {
        checks.push(Check {
            id: "disk".into(),
            label: "Free disk space".into(),
            status: if d.free_gb >= 25.0 { "ok".into() } else if d.free_gb >= 8.0 { "warn".into() } else { "fail".into() },
            detail: format!(
                "{} GB free on {} ({:.1} GB total). A desktop ISO needs 10–25 GB for the download plus extraction.",
                d.free_gb.round(), d.mount, d.total_gb
            ),
        });
    }

    checks.push(Check {
        id: "ram".into(),
        label: "RAM".into(),
        status: if memory.total_gb >= 4.0 { "ok".into() } else if memory.total_gb >= 2.0 { "warn".into() } else { "fail".into() },
        detail: format!("{:.1} GB total ({:.1} GB available). Lightweight distros need 1–2 GB, desktops 4–8 GB.", memory.total_gb, memory.available_gb),
    });

    checks.push(Check {
        id: "cpu".into(),
        label: "CPU architecture".into(),
        status: if matches!(cpu.arch.as_str(), "x86_64" | "arm64") { "ok".into() } else { "warn".into() },
        detail: format!("{} — {} physical / {} logical cores.", cpu.model, cpu.physical_cores, cpu.logical_cores),
    });

    checks.push(Check {
        id: "gpu".into(),
        label: "GPU".into(),
        status: "ok".into(),
        detail: gpus.join(", "),
    });

    checks.push(Check {
        id: "firmware".into(),
        label: "Firmware (UEFI/BIOS)".into(),
        status: if firmware.mode == "uefi" { "ok".into() } else { "warn".into() },
        detail: firmware.detail.clone(),
    });

    checks.push(Check {
        id: "secure_boot".into(),
        label: "Secure Boot".into(),
        status: match firmware.secure_boot.as_str() { "enabled" => "ok", "disabled" => "warn", _ => "warn" }.into(),
        detail: match firmware.secure_boot.as_str() {
            "enabled" => "Enabled — most modern distros boot with a signed shim; some need Secure Boot disabled temporarily.".into(),
            "disabled" => "Disabled — fine for most distros; Ubuntu/Fedora also work with it on.".into(),
            _ => "Could not determine Secure Boot state.".into(),
        },
    });

    let failures = checks.iter().filter(|c| c.status == "fail").count();
    let warnings = checks.iter().filter(|c| c.status == "warn").count();
    let summary = Summary { ok: failures == 0, warnings, failures };

    PreflightReport { os, cpu, memory, disks, gpus, firmware, internet, checks, summary }
}

/// Async command so hardware/network checks never block the UI thread.
#[tauri::command]
async fn preflight() -> PreflightReport {
    run_preflight()
}

// ---------------- catalog + recommendations ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub version: u32,
    #[serde(default)]
    pub updated_at: String,
    pub os: Vec<CatalogOs>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogOs {
    pub id: String,
    pub name: String,
    pub family: String,
    pub description: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub license: String,
    pub architectures: Vec<String>,
    pub requirements: Requirements,
    pub use_cases: Vec<String>,
    #[serde(default)]
    pub weight: f64,
    /// Primary (latest) ISO. Absent for link-only entries (Windows, ChromeOS Flex).
    #[serde(default)]
    pub iso: Option<Iso>,
    /// Official download page for link-only entries.
    #[serde(default)]
    pub download_page: String,
    #[serde(default)]
    pub notes: String,
    /// Curated older versions with their own ISO (or download page).
    #[serde(default)]
    pub versions: Vec<CatalogVersion>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogVersion {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub release_date: String,
    #[serde(default)]
    pub iso: Option<Iso>,
    #[serde(default)]
    pub download_page: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Requirements {
    pub min_ram_gb: f64,
    #[serde(default)]
    pub recommended_ram_gb: Option<f64>,
    pub min_disk_gb: f64,
    #[serde(default)]
    pub min_cpu_cores: Option<u32>,
    #[serde(default)]
    pub uefi: Option<String>,
    #[serde(default)]
    pub secure_boot: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Iso {
    pub url: String,
    pub filename: String,
    #[serde(default)]
    pub size_bytes: u64,
    pub sha256: String,
    pub sha256_url: String,
    #[serde(default)]
    pub mirrors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recommendation {
    pub os: CatalogOs,
    pub score: f64,
    pub reasons: Vec<String>,
    pub warnings: Vec<String>,
    pub compatible: bool,
}

fn catalog_text() -> &'static str {
    include_str!("../../catalog/os-catalog.json")
}

#[tauri::command]
fn get_catalog() -> Result<Catalog, String> {
    serde_json::from_str(catalog_text()).map_err(|e| format!("invalid bundled catalog: {e}"))
}

/// Score catalog entries against the hardware + optional use case ("general", "gaming", ...).
fn score_os(os: &CatalogOs, hw: &PreflightReport, use_case: &str) -> Recommendation {
    let mut score = 0.0;
    let mut reasons: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut compatible = true;

    // architecture
    if !os.architectures.iter().any(|a| a == &hw.os.arch) {
        compatible = false;
        warnings.push(format!("Not built for your CPU architecture ({}).", hw.os.arch));
    } else {
        score += 1.0;
    }

    // RAM
    if hw.memory.total_gb < os.requirements.min_ram_gb {
        compatible = false;
        warnings.push(format!(
            "Needs at least {} GB RAM — you have {:.1} GB.",
            os.requirements.min_ram_gb, hw.memory.total_gb
        ));
    } else {
        let rec = os.requirements.recommended_ram_gb.unwrap_or(os.requirements.min_ram_gb * 2.0);
        if hw.memory.total_gb >= rec {
            score += 1.0;
            reasons.push(format!("RAM: {:.1} GB ✓", hw.memory.total_gb));
        } else {
            score += 0.5;
            warnings.push(format!(
                "Works with {:.1} GB RAM, but {} GB is recommended for a smooth desktop.",
                hw.memory.total_gb, rec
            ));
        }
    }

    // disk
    let best_free = hw.disks.iter().map(|d| d.free_gb).fold(0.0, f64::max);
    if best_free < os.requirements.min_disk_gb {
        compatible = false;
        warnings.push(format!("Needs {} GB free — largest free space is {:.1} GB.", os.requirements.min_disk_gb, best_free));
    } else {
        score += 1.0;
    }

    // CPU cores
    if let Some(min_cores) = os.requirements.min_cpu_cores {
        if (hw.cpu.logical_cores as u32) < min_cores {
            compatible = false;
            warnings.push(format!("Needs at least {} CPU cores.", min_cores));
        } else {
            score += 0.5;
        }
    }

    // UEFI
    match os.requirements.uefi.as_deref() {
        Some("recommended") if hw.firmware.mode != "uefi" => {
            warnings.push("Boots best with UEFI; you are on legacy BIOS.".into());
        }
        _ => {}
    }

    // usefulness for the chosen use case
    if !use_case.is_empty() {
        if os.use_cases.iter().any(|u| u == use_case) {
            score += 2.0;
            reasons.push(format!("Good fit for: {}", use_case));
        } else {
            score -= 0.5;
        }
    } else if os.use_cases.iter().any(|u| u == "general") {
        score += 1.0;
    }
    if use_case == "old-pc" || use_case == "lightweight" {
        if hw.memory.total_gb < 4.0 && os.requirements.min_ram_gb <= 2.0 {
            score += 1.0;
            reasons.push("Lightweight — fits a low-RAM machine".into());
        }
    }
    score += os.weight;

    // Incompatible distros must always rank below compatible ones (a hard requirement
    // like RAM/disk/arch is not something a popularity weight can compensate for).
    let score = if compatible { score } else { score - 100.0 };

    Recommendation { os: os.clone(), score, reasons, warnings, compatible }
}

/// Reuses the pre-flight report from the UI when provided (avoids a second scan).
#[tauri::command]
async fn recommend(use_case: String, hw: Option<PreflightReport>) -> Result<Vec<Recommendation>, String> {
    let hw = hw.unwrap_or_else(run_preflight);
    let catalog = get_catalog()?;
    let mut list: Vec<Recommendation> = catalog.os.iter().map(|o| score_os(o, &hw, &use_case)).collect();
    list.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    Ok(list)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(download::Downloads::default())
        .invoke_handler(tauri::generate_handler![
            preflight,
            get_catalog,
            recommend,
            usb::list_usb_drives,
            usb::create_bootable_usb,
            download::start_download,
            download::cancel_download
        ])
        .run(tauri::generate_context!())
        .expect("error while running os-launcher");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_hw(arch: &str, ram: f64, disk: f64) -> PreflightReport {
        PreflightReport {
            os: OsInfo { name: "Test".into(), version: "1".into(), arch: arch.into(), family: "unix".into() },
            cpu: CpuInfo { model: "Test CPU".into(), physical_cores: 2, logical_cores: 4, arch: arch.into() },
            memory: MemoryInfo { total_gb: ram, available_gb: ram / 2.0 },
            disks: vec![DiskInfo { name: "d".into(), mount: "/".into(), total_gb: disk, free_gb: disk, removable: false }],
            gpus: vec!["Test GPU".into()],
            firmware: FirmwareInfo { mode: "uefi".into(), secure_boot: "enabled".into(), detail: String::new() },
            internet: InternetInfo { online: true, latency_ms: Some(10), detail: String::new() },
            checks: vec![],
            summary: Summary { ok: true, warnings: 0, failures: 0 },
        }
    }

    #[test]
    fn catalog_schema_is_embedded_and_parses() {
        let cat = get_catalog().expect("bundled catalog must parse");
        assert!(cat.os.len() >= 5);
        let mut direct = 0usize;
        for o in &cat.os {
            if let Some(iso) = &o.iso {
                direct += 1;
                assert_eq!(iso.sha256.len(), 64, "{} sha256", o.id);
                assert!(iso.url.starts_with("https://"), "{} url", o.id);
            } else {
                assert!(o.download_page.starts_with("https://"), "{} needs an official download page", o.id);
            }
            for v in &o.versions {
                if let Some(iso) = &v.iso {
                    direct += 1;
                    assert_eq!(iso.sha256.len(), 64, "{}@{} sha256", o.id, v.id);
                    assert!(iso.url.starts_with("https://"), "{}@{} url", o.id, v.id);
                }
            }
        }
        assert!(direct >= 15, "expected primary + curated version ISOs, got {direct}");
        let alpine = cat.os.iter().find(|o| o.id == "alpine-3.25").unwrap();
        assert_eq!(alpine.versions.len(), 3);
        let win = cat.os.iter().find(|o| o.id == "windows-11").unwrap();
        assert!(win.iso.is_none() && !win.download_page.is_empty());
    }

    #[test]
    fn low_ram_machine_gets_lightweight_recommendations() {
        let hw = fake_hw("x86_64", 2.0, 40.0);
        let cat = get_catalog().unwrap();
        let recs: Vec<_> = cat.os.iter().map(|o| score_os(o, &hw, "")).collect();
        let alpine = recs.iter().find(|r| r.os.id == "alpine-3.25").unwrap();
        let ubuntu = recs.iter().find(|r| r.os.id == "ubuntu-24.04").unwrap();
        assert!(alpine.compatible, "alpine fits 2GB RAM");
        assert!(!ubuntu.compatible, "ubuntu needs 4GB RAM");
        assert!(alpine.score > ubuntu.score);
    }

    #[test]
    fn wrong_architecture_is_incompatible() {
        let hw = fake_hw("arm64", 16.0, 500.0);
        let cat = get_catalog().unwrap();
        let arch: Vec<_> = cat.os.iter().map(|o| score_os(o, &hw, "")).collect();
        let a = arch.iter().find(|r| r.os.id == "arch-2026.12").unwrap();
        assert!(!a.compatible, "arch is x86_64 only");
    }

    #[test]
    fn use_case_boosts_fitting_distro() {
        let hw = fake_hw("x86_64", 16.0, 500.0);
        let cat = get_catalog().unwrap();
        let ubuntu = cat.os.iter().find(|o| o.id == "ubuntu-24.04").unwrap();
        let dev = score_os(ubuntu, &hw, "developer");
        let server = score_os(ubuntu, &hw, "server");
        assert!(dev.score > server.score, "ubuntu is a dev fit, not a server fit");
    }
}
