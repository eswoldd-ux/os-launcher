//! Bootable netboot USB writer.
//!
//! Writes one of the small (~2 MiB) os-launcher netboot USB images — built by
//! `scripts/build-netboot-images.sh` from the generic iPXE v2.0.0 bootloaders
//! plus our `netboot/os-launcher.ipxe` menu — to a removable USB stick. The
//! stick itself contains no OS payload: at boot the target PC downloads the
//! chosen installer over the internet (wired Ethernet; iPXE has no Wi-Fi).
//!
//! Safety: only removable media is ever offered or written, the write is
//! refused unless the caller passes an explicit confirmation, and the image is
//! embedded at compile time so nothing is fetched from the network here.

use serde::Serialize;

// ---------------- embedded images ----------------

/// Legacy BIOS + UEFI image (Secure Boot must be off; unsigned iPXE).
pub const NETBOOT_IMAGE: &[u8] = include_bytes!("../resources/netboot/os-launcher-netboot.img");
/// UEFI image using the iPXE project's signed binaries (Secure Boot on/off).
pub const NETBOOT_SB_IMAGE: &[u8] = include_bytes!("../resources/netboot/os-launcher-netboot-sb.img");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageVariant {
    /// BIOS + UEFI, Secure Boot off.
    Standard,
    /// UEFI only, works with Secure Boot on or off.
    SecureBoot,
}

impl ImageVariant {
    pub fn from_id(id: &str) -> Result<ImageVariant, String> {
        match id {
            "standard" | "" => Ok(ImageVariant::Standard),
            "secureboot" | "sb" => Ok(ImageVariant::SecureBoot),
            other => Err(format!("unknown image variant '{other}'")),
        }
    }

    pub fn id(&self) -> &'static str {
        match self {
            ImageVariant::Standard => "standard",
            ImageVariant::SecureBoot => "secureboot",
        }
    }

    pub fn bytes(&self) -> &'static [u8] {
        match self {
            ImageVariant::Standard => NETBOOT_IMAGE,
            ImageVariant::SecureBoot => NETBOOT_SB_IMAGE,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            ImageVariant::Standard => "Standard (BIOS + UEFI)",
            ImageVariant::SecureBoot => "Secure Boot (UEFI)",
        }
    }
}

// ---------------- drive model ----------------

#[derive(Debug, Clone, Serialize)]
pub struct UsbDrive {
    /// Stable identifier == raw device path (e.g. `/dev/sdb`, `\\.\PhysicalDrive1`).
    pub id: String,
    /// Human-readable label (USB bridge/model when known).
    pub name: String,
    /// Raw device path to write to.
    pub device: String,
    pub size_bytes: u64,
    /// Always true for drives returned by `list_usb_drives` (safety filter).
    pub removable: bool,
    /// True if a partition of this drive is currently mounted.
    pub mounted: bool,
    /// Mount points of the drive's partitions (informational).
    pub mount_points: Vec<String>,
}

// ---------------- platform: enumerate removable drives ----------------

/// List removable USB / card-reader drives that are safe candidates for writing.
///
/// The system disk is never removable, so it is excluded by construction; we
/// additionally refuse anything that is not flagged removable by the OS.
#[tauri::command]
pub fn list_usb_drives() -> Result<Vec<UsbDrive>, String> {
    #[cfg(target_os = "linux")]
    {
        list_linux()
    }
    #[cfg(target_os = "windows")]
    {
        list_windows()
    }
    #[cfg(target_os = "macos")]
    {
        Err("Creating a bootable USB is not supported on macOS in this version.".to_string())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Err("Creating a bootable USB is not supported on this platform.".to_string())
    }
}

#[cfg(target_os = "linux")]
fn list_linux() -> Result<Vec<UsbDrive>, String> {
    let mut drives = Vec::new();
    let block = std::path::Path::new("/sys/block");
    let entries = std::fs::read_dir(block).map_err(|e| format!("cannot read /sys/block: {e}"))?;

    // Mount points keyed by whole-disk name, gathered from /proc/mounts.
    let mut mounts: std::collections::HashMap<String, Vec<String>> = Default::default();
    if let Ok(mounts_text) = std::fs::read_to_string("/proc/mounts") {
        for line in mounts_text.lines() {
            let mut cols = line.split_whitespace();
            if let (Some(dev), Some(mnt)) = (cols.next(), cols.nth(1)) {
                // dev looks like /dev/sdb1 or /dev/nvme0n1p2
                let name = dev.rsplit('/').next().unwrap_or_default();
                // strip a trailing partition number / pN
                let whole = strip_partition(name);
                mounts.entry(whole).or_default().push(mnt.to_string());
            }
        }
    }

    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let base = block.join(&name);

        // Skip partitions (they have a `partition` file containing 1).
        if std::fs::read_to_string(base.join("partition")).ok().as_deref() == Some("1") {
            continue;
        }
        // Only removable media (USB sticks, card readers). System disks are not removable.
        let removable = std::fs::read_to_string(base.join("removable"))
            .ok()
            .map(|s| s.trim() == "1")
            .unwrap_or(false);
        if !removable {
            continue;
        }
        let size_bytes = std::fs::read_to_string(base.join("size"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
            * 512;
        let model = std::fs::read_to_string(base.join("device/model"))
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let name_label = if model.is_empty() { name.clone() } else { model };
        let mount_points = mounts.get(&name).cloned().unwrap_or_default();

        drives.push(UsbDrive {
            id: format!("/dev/{name}"),
            name: name_label,
            device: format!("/dev/{name}"),
            size_bytes,
            removable: true,
            mounted: !mount_points.is_empty(),
            mount_points,
        });
    }
    drives.sort_by(|a, b| a.device.cmp(&b.device));
    Ok(drives)
}

/// `sdb1` -> `sdb`, `vdb12` -> `vdb`, `nvme0n1p2` -> `nvme0n1`, `mmcblk0p1` -> `mmcblk0`.
#[cfg(target_os = "linux")]
fn strip_partition(name: &str) -> String {
    let b = name.as_bytes();
    // Drop the trailing run of digits (partition number).
    let mut end = b.len();
    while end > 0 && b[end - 1].is_ascii_digit() {
        end -= 1;
    }
    if end == b.len() {
        return name.to_string(); // no trailing digits -> already a whole disk
    }
    let mut cut = end;
    // nvme/mmcblk partitions use a "pN" suffix; drop the "p" too.
    if cut > 0 && b[cut - 1] == b'p' {
        cut -= 1;
    }
    name[..cut].to_string()
}

#[cfg(target_os = "windows")]
fn list_windows() -> Result<Vec<UsbDrive>, String> {
    // Ask PowerShell for USB-attached disk drives as JSON.
    let ps = r#"
      Get-CimInstance Win32_DiskDrive |
        Where-Object { $_.InterfaceType -eq 'USB' } |
        ForEach-Object {
          [PSCustomObject]@{
            Index = [int]$_.Index
            DeviceId = $_.DeviceID
            Model = ($_.Model -as [string]).Trim()
            Size = [uint64]$_.Size
          }
        } | ConvertTo-Json -Compress
    "#;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .output()
        .map_err(|e| format!("cannot run powershell: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "powershell failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() || text == "null" {
        return Ok(Vec::new());
    }
    // ConvertTo-Json returns a single object when there is exactly one drive.
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("cannot parse disk list: {e}"))?;
    let items = match value {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(_) => vec![value],
        _ => return Ok(Vec::new()),
    };
    let mut drives = Vec::new();
    for it in items {
        let index = it.get("Index").and_then(|v| v.as_i64()).unwrap_or(-1);
        if index < 0 {
            continue;
        }
        let model = it.get("Model").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let size = it.get("Size").and_then(|v| v.as_u64()).unwrap_or(0);
        let device = format!(r"\\.\PhysicalDrive{index}");
        drives.push(UsbDrive {
            id: device.clone(),
            name: if model.is_empty() { format!("USB disk {index}") } else { model },
            device,
            size_bytes: size,
            removable: true,
            mounted: false,
            mount_points: Vec::new(),
        });
    }
    drives.sort_by(|a, b| a.device.cmp(&b.device));
    Ok(drives)
}

// ---------------- platform: raw write ----------------

#[derive(Debug, Clone, Serialize)]
pub struct WriteReport {
    pub device: String,
    pub variant: String,
    pub bytes_written: u64,
    pub detail: String,
}

/// Write the selected netboot image to `device`.
///
/// `confirm` must be true (the UI sets it after an explicit user warning).
/// The device must be one reported by `list_usb_drives` (removable media).
#[tauri::command]
pub fn create_bootable_usb(device: String, variant: String, confirm: bool) -> Result<WriteReport, String> {
    if !confirm {
        return Err("Refusing to write: confirmation was not given. This erases the whole USB stick.".into());
    }
    let variant = ImageVariant::from_id(&variant)?;
    let image = variant.bytes();
    if image.is_empty() {
        return Err("embedded netboot image is empty — rebuild with scripts/build-netboot-images.sh".into());
    }

    // Re-validate that the target is removable media before touching it.
    let drives = list_usb_drives()?;
    let drive = drives
        .iter()
        .find(|d| d.device == device)
        .ok_or_else(|| format!("'{device}' is not a removable drive — refusing to write to it"))?;
    if !drive.removable {
        return Err(format!("'{device}' is not removable — refusing to write"));
    }
    if drive.size_bytes != 0 && image.len() as u64 > drive.size_bytes {
        return Err(format!(
            "image ({} bytes) is larger than the target stick ({} bytes)",
            image.len(),
            drive.size_bytes
        ));
    }

    #[cfg(target_os = "linux")]
    let written = write_linux(&device, image)?;
    #[cfg(target_os = "windows")]
    let written = write_windows(&device, image)?;
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let written: u64 = return Err("writing is not supported on this platform".into());

    Ok(WriteReport {
        device,
        variant: variant.id().to_string(),
        bytes_written: written,
        detail: format!(
            "Wrote {} ({}). Insert the stick into the target PC and boot from it (wired Ethernet required).",
            variant.label(),
            human_bytes(written)
        ),
    })
}

fn human_bytes(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1} MB", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1} KB", n as f64 / 1_000.0)
    } else {
        format!("{n} B")
    }
}

#[cfg(target_os = "linux")]
fn write_linux(device: &str, image: &[u8]) -> Result<u64, String> {
    use std::io::Write;
    // Best-effort: unmount any mounted partitions so we do not write under a live fs.
    let _ = std::process::Command::new("sync").status();
    if let Ok(mounts) = std::fs::read_to_string("/proc/mounts") {
        for line in mounts.lines() {
            let mut cols = line.split_whitespace();
            if let Some(dev) = cols.next() {
                let name = dev.rsplit('/').next().unwrap_or_default();
                if device.ends_with(name) {
                    let _ = std::process::Command::new("umount").arg(dev).status();
                }
            }
        }
    }
    let _ = std::process::Command::new("sync").status();

    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(device)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                format!(
                    "permission denied writing {device}: creating a bootable USB needs root on Linux. \
                     Run the writer once with sudo/pkexec, or add a udev rule for the device."
                )
            } else {
                format!("cannot open {device}: {e}")
            }
        })?;
    f.write_all(image).map_err(|e| format!("write to {device} failed: {e}"))?;
    f.flush().ok();
    drop(f);
    let _ = std::process::Command::new("sync").status();
    Ok(image.len() as u64)
}

#[cfg(target_os = "windows")]
fn write_windows(device: &str, image: &[u8]) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16, access: u32, share: u32,
            sa: *mut std::ffi::c_void, disp: u32, flags: u32, template: *mut std::ffi::c_void,
        ) -> *mut std::ffi::c_void;
        fn DeviceIoControl(
            handle: *mut std::ffi::c_void, code: u32,
            in_buf: *mut std::ffi::c_void, in_size: u32,
            out_buf: *mut std::ffi::c_void, out_size: u32,
            returned: *mut u32, overlap: *mut std::ffi::c_void,
        ) -> i32;
        fn WriteFile(
            handle: *mut std::ffi::c_void, buf: *const std::ffi::c_void,
            n: u32, written: *mut u32, overlap: *mut std::ffi::c_void,
        ) -> i32;
        fn FlushFileBuffers(handle: *mut std::ffi::c_void) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const OPEN_EXISTING: u32 = 3;
    const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
    const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
    const INVALID_HANDLE_VALUE: isize = -1;

    let mut wpath: Vec<u16> = std::ffi::OsStr::new(device).encode_wide().collect();
    wpath.push(0);
    let handle = unsafe {
        CreateFileW(
            wpath.as_ptr(), GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null_mut(), OPEN_EXISTING, 0, std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle as isize == INVALID_HANDLE_VALUE {
        return Err(format!(
            "cannot open {device} for writing (error {}). Creating a bootable USB on Windows \
             requires administrator privileges — run os-launcher as administrator.",
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        ));
    }

    // Lock + dismount any mounted volume so the raw write is not cached/blocked.
    unsafe {
        let mut dummy = 0u32;
        DeviceIoControl(handle, FSCTL_LOCK_VOLUME, std::ptr::null_mut(), 0, std::ptr::null_mut(), 0, &mut dummy, std::ptr::null_mut());
        DeviceIoControl(handle, FSCTL_DISMOUNT_VOLUME, std::ptr::null_mut(), 0, std::ptr::null_mut(), 0, &mut dummy, std::ptr::null_mut());
    }

    const CHUNK: usize = 1 << 20; // 1 MiB
    let mut offset = 0usize;
    let mut written_total = 0u64;
    let result = (|| -> Result<(), String> {
        while offset < image.len() {
            let end = (offset + CHUNK).min(image.len());
            let mut written = 0u32;
            let ok = unsafe {
                WriteFile(
                    handle,
                    image[offset..].as_ptr() as *const std::ffi::c_void,
                    (end - offset) as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(format!(
                    "write to {device} failed at offset {offset} (error {})",
                    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
                ));
            }
            written_total += written as u64;
            offset = end;
        }
        unsafe { FlushFileBuffers(handle) };
        Ok(())
    })();

    unsafe { CloseHandle(handle) };
    result?;
    Ok(written_total)
}

// ---------------- tests (pure logic only; no real device writes) ----------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_images_are_present_and_sized() {
        // The netboot USB images are tiny (~2 MiB) FAT images with an MBR.
        for (name, img) in [("standard", NETBOOT_IMAGE), ("secureboot", NETBOOT_SB_IMAGE)] {
            assert!(img.len() > 1_000_000, "{name} image too small: {}", img.len());
            assert!(img.len() < 16_000_000, "{name} image unexpectedly large");
            // FAT boot sector signature at LBA0 offset 510.
            assert_eq!(&img[510..512], &[0x55, 0xAA], "{name} missing boot signature");
            // Our menu must be inside (the autoexec starts with the ipxe shebang).
            let text = String::from_utf8_lossy(img);
            assert!(text.contains("os-launcher netboot"), "{name} missing os-launcher menu");
        }
    }

    #[test]
    fn variant_mapping() {
        assert_eq!(ImageVariant::from_id("standard").unwrap(), ImageVariant::Standard);
        assert_eq!(ImageVariant::from_id("").unwrap(), ImageVariant::Standard);
        assert_eq!(ImageVariant::from_id("secureboot").unwrap(), ImageVariant::SecureBoot);
        assert_eq!(ImageVariant::from_id("sb").unwrap(), ImageVariant::SecureBoot);
        assert!(ImageVariant::from_id("bogus").is_err());
        assert_eq!(ImageVariant::Standard.bytes().len(), NETBOOT_IMAGE.len());
        assert_eq!(ImageVariant::SecureBoot.bytes().len(), NETBOOT_SB_IMAGE.len());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn strip_partition_works() {
        assert_eq!(strip_partition("sdb1"), "sdb");
        assert_eq!(strip_partition("vdb12"), "vdb");
        assert_eq!(strip_partition("nvme0n1p2"), "nvme0n1");
        assert_eq!(strip_partition("mmcblk0p1"), "mmcblk0");
        assert_eq!(strip_partition("sda"), "sda");
    }

    #[test]
    fn confirm_is_required() {
        // confirm=false must be rejected before any device access.
        let err = create_bootable_usb("/dev/does-not-exist".into(), "standard".into(), false).unwrap_err();
        assert!(err.to_lowercase().contains("confirmation"), "unexpected error: {err}");
    }

    #[test]
    fn unknown_variant_is_rejected() {
        let err = create_bootable_usb("/dev/does-not-exist".into(), "bogus".into(), true).unwrap_err();
        assert!(err.to_lowercase().contains("variant"), "unexpected error: {err}");
    }
}