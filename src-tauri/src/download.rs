//! ISO download engine — streaming download with progress, resume and SHA-256 verify.
//!
//! Downloads run on a background thread and push `download-progress` events to the
//! UI. A partial file is kept as `<name>.part` so an interrupted download can be
//! resumed with an HTTP `Range` request. SHA-256 is computed over the whole file
//! after it completes (so resume works without persisting hasher state).

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, State};

const CHUNK: usize = 512 * 1024;
const EVENT: &str = "download-progress";

#[derive(Clone, Serialize)]
pub struct DownloadProgress {
    pub id: String,
    pub filename: String,
    pub downloaded: u64,
    pub total: u64,
    pub speed_bps: f64,
    /// "downloading" | "verifying" | "done" | "cancelled" | "error"
    pub status: String,
    pub detail: String,
}

/// Shared registry of active downloads (id -> cancel flag).
#[derive(Default)]
pub struct Downloads {
    pub map: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
}

fn emit(app: &AppHandle, id: &str, filename: &str, downloaded: u64, total: u64, speed: f64, status: &str, detail: impl Into<String>) {
    let _ = app.emit(EVENT, DownloadProgress {
        id: id.to_string(),
        filename: filename.to_string(),
        downloaded,
        total,
        speed_bps: speed,
        status: status.to_string(),
        detail: detail.into(),
    });
}

fn human(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 { v /= 1024.0; i += 1; }
    format!("{v:.1} {}", U[i])
}

fn downloads_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DOWNLOAD_DIR") {
        let p = PathBuf::from(xdg);
        if p.is_dir() { return p; }
    }
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default();
    let p = Path::new(&home).join("Downloads");
    if p.is_dir() { p } else { PathBuf::from(&home) }
}

/// Resolve a catalog ISO by OS id.
fn resolve_iso(os_id: &str) -> Result<(String, String, String, u64), String> {
    let cat = crate::get_catalog()?;
    let os = cat.os.iter().find(|o| o.id == os_id).ok_or_else(|| format!("unknown OS '{os_id}'"))?;
    Ok((os.iso.url.clone(), os.iso.filename.clone(), os.iso.sha256.clone(), os.iso.size_bytes))
}

#[tauri::command]
pub fn start_download(app: AppHandle, downloads: State<Downloads>, os_id: String, dest_dir: String) -> Result<String, String> {
    let (url, filename, sha256, size_hint) = resolve_iso(&os_id)?;
    let dest_root = if dest_dir.trim().is_empty() { downloads_dir() } else { PathBuf::from(dest_dir.trim()) };
    std::fs::create_dir_all(&dest_root).map_err(|e| format!("cannot create {}: {e}", dest_root.display()))?;

    let id = format!("{os_id}-{}", UNIX_EPOCH.elapsed().map(|d| d.as_millis()).unwrap_or(0));
    let cancel = Arc::new(AtomicBool::new(false));
    downloads.map.lock().unwrap().insert(id.clone(), cancel.clone());

    let app2 = app.clone();
    let id2 = id.clone();
    let map2 = downloads.map.clone();
    std::thread::spawn(move || {
        let res = run_download(&app2, &id2, &cancel, &url, &filename, &sha256, size_hint, &dest_root);
        map2.lock().unwrap().remove(&id2);
        if let Err(e) = res {
            emit(&app2, &id2, &filename, 0, 0, 0.0, "error", e.as_str());
        }
    });
    Ok(id)
}

#[tauri::command]
pub fn cancel_download(downloads: State<Downloads>, id: String) -> Result<(), String> {
    if let Some(c) = downloads.map.lock().unwrap().get(&id) {
        c.store(true, Ordering::SeqCst);
    }
    Ok(())
}

fn run_download(app: &AppHandle, id: &str, cancel: &AtomicBool, url: &str, filename: &str, sha256: &str, size_hint: u64, dest_root: &Path) -> Result<(), String> {
    let dest = dest_root.join(filename);
    let part = PathBuf::from(format!("{}.part", dest.display()));

    // Already complete?
    if dest.is_file() {
        if sha256.is_empty() || sha256_file(&dest)? == sha256 {
            emit(app, id, filename, dest.metadata().map(|m| m.len()).unwrap_or(0), 0, 0.0, "done", "Allerede nedlastet.");
            return Ok(());
        }
    }

    let offset = part.metadata().map(|m| m.len()).unwrap_or(0);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(60))
        .build();
    let mut req = agent.get(url);
    if offset > 0 {
        req = req.set("Range", &format!("bytes={offset}-"));
    }
    let resp = req.call().map_err(|e| format!("download failed: {e}"))?;
    let status = resp.status();

    // Determine total size + whether we can resume.
    let (total, effective_offset) = if status == 206 {
        let total = resp.header("Content-Range")
            .and_then(|cr| cr.rsplit('/').next().and_then(|t| t.parse::<u64>().ok()))
            .unwrap_or(size_hint);
        (total, offset)
    } else {
        // Server ignored Range (or fresh download): start from scratch.
        if offset > 0 {
            let _ = std::fs::remove_file(&part);
        }
        let total = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(size_hint);
        (total, 0)
    };

    let mut reader = resp.into_reader();
    let mut file = std::fs::OpenOptions::new()
        .create(true).write(true).append(effective_offset > 0)
        .truncate(effective_offset == 0)
        .open(&part)
        .map_err(|e| format!("cannot open {}: {e}", part.display()))?;

    let mut buf = vec![0u8; CHUNK];
    let mut downloaded = effective_offset;
    let started = Instant::now();
    let mut last_emit = Instant::now();

    emit(app, id, filename, downloaded, total, 0.0, "downloading",
        if effective_offset > 0 { format!("Gjenopptar fra {}", human(effective_offset)) } else { "Starter…".into() });

    loop {
        if cancel.load(Ordering::SeqCst) {
            emit(app, id, filename, downloaded, total, 0.0, "cancelled", "Avbrutt — delfil beholdt for gjenopptakelse.");
            return Ok(());
        }
        let n = reader.read(&mut buf).map_err(|e| format!("read failed: {e}"))?;
        if n == 0 { break; }
        file.write_all(&buf[..n]).map_err(|e| format!("write failed: {e}"))?;
        downloaded += n as u64;
        if last_emit.elapsed().as_millis() > 250 {
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            let speed = (downloaded - effective_offset) as f64 / elapsed;
            emit(app, id, filename, downloaded, total, speed, "downloading",
                format!("{} / {} · {}", human(downloaded), if total > 0 { human(total) } else { "?".into() }, format!("{}/s", human(speed as u64))));
            last_emit = Instant::now();
        }
    }
    file.flush().ok();
    drop(file);

    // Verify.
    if sha256.is_empty() {
        emit(app, id, filename, downloaded, total, 0.0, "verifying", "Ingen SHA256 i katalogen — hopper over verifisering.");
    } else {
        emit(app, id, filename, downloaded, total, 0.0, "verifying", "Verifiserer SHA256…");
        let actual = sha256_file(&part)?;
        if !actual.eq_ignore_ascii_case(sha256) {
            let _ = std::fs::remove_file(&part);
            return Err(format!("SHA256 mismatch: expected {sha256}, got {actual}. Partial file removed."));
        }
    }

    std::fs::rename(&part, &dest).map_err(|e| format!("cannot finalize: {e}"))?;
    emit(app, id, filename, downloaded, total, 0.0, "done",
        format!("Ferdig: {} ({})", dest.display(), human(downloaded)));
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read failed: {e}"))?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes { s.push_str(&format!("{b:02x}")); }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_encoding() {
        assert_eq!(hex(&[0x00, 0x0f, 0xff, 0xa5]), "000fffa5");
    }

    #[test]
    fn human_units() {
        assert_eq!(human(0), "0.0 B");
        assert_eq!(human(1024), "1.0 KiB");
        assert_eq!(human(1536), "1.5 KiB");
    }

    #[test]
    fn sha256_of_known() {
        // echo -n "" | sha256sum
        let p = std::env::temp_dir().join("osl_empty_test.bin");
        std::fs::write(&p, b"").unwrap();
        assert_eq!(sha256_file(&p).unwrap(), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        let _ = std::fs::remove_file(&p);
    }
}