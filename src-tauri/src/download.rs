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

/// Resolve a catalog ISO by OS id and optional curated version id (None/"" = primary/latest).
fn resolve_iso(os_id: &str, version: Option<&str>) -> Result<(String, String, String, u64), String> {
    let cat = crate::get_catalog()?;
    let os = cat.os.iter().find(|o| o.id == os_id).ok_or_else(|| format!("unknown OS '{os_id}'"))?;
    let ver = version.unwrap_or("").trim();
    let (iso, page) = if ver.is_empty() || ver == "latest" {
        (os.iso.as_ref(), os.download_page.as_str())
    } else {
        let v = os
            .versions
            .iter()
            .find(|v| v.id == ver)
            .ok_or_else(|| format!("unknown version '{ver}' for {os_id}"))?;
        (v.iso.as_ref(), v.download_page.as_str())
    };
    match iso {
        Some(i) => Ok((i.url.clone(), i.filename.clone(), i.sha256.clone(), i.size_bytes)),
        None => Err(if page.is_empty() {
            format!("{os_id} has no direct ISO download")
        } else {
            format!("{os_id} has no direct ISO download — use the official page: {page}")
        }),
    }
}

#[tauri::command]
pub fn start_download(
    app: AppHandle,
    downloads: State<Downloads>,
    os_id: String,
    version: Option<String>,
    dest_dir: String,
) -> Result<String, String> {
    let (url, filename, sha256, size_hint) = resolve_iso(&os_id, version.as_deref())?;
    let dest_root = if dest_dir.trim().is_empty() { downloads_dir() } else { PathBuf::from(dest_dir.trim()) };
    std::fs::create_dir_all(&dest_root).map_err(|e| format!("cannot create {}: {e}", dest_root.display()))?;

    let id = format!(
        "{os_id}-{}-{}",
        version.as_deref().filter(|v| !v.is_empty()).unwrap_or("latest"),
        UNIX_EPOCH.elapsed().map(|d| d.as_millis()).unwrap_or(0)
    );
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
    run_download_with(
        |downloaded, total, speed, status, detail| emit(app, id, filename, downloaded, total, speed, status, detail),
        cancel, url, filename, sha256, size_hint, dest_root,
    )
}

/// Core download loop, decoupled from Tauri events so it can be unit-tested with a local HTTP server.
fn run_download_with<F>(
    mut emit_evt: F,
    cancel: &AtomicBool,
    url: &str,
    filename: &str,
    sha256: &str,
    size_hint: u64,
    dest_root: &Path,
) -> Result<(), String>
where
    F: FnMut(u64, u64, f64, &str, &str),
{
    let dest = dest_root.join(filename);
    let part = PathBuf::from(format!("{}.part", dest.display()));

    // Already complete?
    if dest.is_file() {
        if sha256.is_empty() || sha256_file(&dest)? == sha256 {
            emit_evt(dest.metadata().map(|m| m.len()).unwrap_or(0), 0, 0.0, "done", "Already downloaded.");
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

    let start_msg = if effective_offset > 0 { format!("Resuming from {}", human(effective_offset)) } else { "Starting…".to_string() };
    emit_evt(downloaded, total, 0.0, "downloading", &start_msg);

    loop {
        if cancel.load(Ordering::SeqCst) {
            emit_evt(downloaded, total, 0.0, "cancelled", "Cancelled — partial file kept for resume.");
            return Ok(());
        }
        let n = reader.read(&mut buf).map_err(|e| format!("read failed: {e}"))?;
        if n == 0 { break; }
        file.write_all(&buf[..n]).map_err(|e| format!("write failed: {e}"))?;
        downloaded += n as u64;
        if last_emit.elapsed().as_millis() > 250 {
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            let speed = (downloaded - effective_offset) as f64 / elapsed;
            let msg = format!("{} / {} · {}/s", human(downloaded), if total > 0 { human(total) } else { "?".into() }, human(speed as u64));
            emit_evt(downloaded, total, speed, "downloading", &msg);
            last_emit = Instant::now();
        }
    }
    file.flush().ok();
    drop(file);

    // Verify.
    if sha256.is_empty() {
        emit_evt(downloaded, total, 0.0, "verifying", "No SHA256 in catalog — skipping verification.");
    } else {
        emit_evt(downloaded, total, 0.0, "verifying", "Verifying SHA256…");
        let actual = sha256_file(&part)?;
        if !actual.eq_ignore_ascii_case(sha256) {
            let _ = std::fs::remove_file(&part);
            return Err(format!("SHA256 mismatch: expected {sha256}, got {actual}. Partial file removed."));
        }
    }

    std::fs::rename(&part, &dest).map_err(|e| format!("cannot finalize: {e}"))?;
    let done_msg = format!("Done: {} ({})", dest.display(), human(downloaded));
    emit_evt(downloaded, total, 0.0, "done", &done_msg);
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

    fn sha256_bytes(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        hex(&h.finalize())
    }

    /// Tiny single-purpose HTTP server with Range support; records each request line + parsed range.
    fn test_server(body: &'static [u8]) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::BufRead;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break; };
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 { continue; }
                let mut range: Option<usize> = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 { break; }
                    let l = line.trim().to_string();
                    if l.is_empty() { break; }
                    let lower = l.to_ascii_lowercase();
                    if let Some(rest) = lower.strip_prefix("range: bytes=") {
                        range = rest.split('-').next().and_then(|s| s.trim().parse::<usize>().ok());
                    }
                }
                seen2.lock().unwrap().push(format!("{} range={range:?}", req_line.trim()));
                let (status, start) = match range {
                    Some(s) if s < body.len() => ("206 Partial Content", s),
                    _ => ("200 OK", 0),
                };
                let slice = &body[start..];
                let mut headers = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n",
                    slice.len()
                );
                if status.starts_with("206") {
                    headers.push_str(&format!("Content-Range: bytes {start}-{}/{}\r\n", body.len() - 1, body.len()));
                }
                headers.push_str("\r\n");
                let _ = stream.write_all(headers.as_bytes());
                let _ = stream.write_all(slice);
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}/test.iso"), seen)
    }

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
    fn resolve_primary_and_curated_version() {
        let (url, filename, _, size) = resolve_iso("alpine-3.25", None).unwrap();
        assert!(url.contains("latest-stable") && filename == "alpine-extended-3.25.1-x86_64.iso" && size > 0);
        let (url, filename, sha, _) = resolve_iso("alpine-3.25", Some("3.24.1")).unwrap();
        assert!(url.contains("v3.24") && filename == "alpine-extended-3.24.1-x86_64.iso" && sha.len() == 64);
        let (_, filename, _, _) = resolve_iso("ubuntu-26.04", Some("26.04")).unwrap();
        assert_eq!(filename, "ubuntu-26.04-desktop-amd64.iso");
        assert!(resolve_iso("alpine-3.25", Some("9.9")).is_err());
        let err = resolve_iso("windows-11", None).unwrap_err();
        assert!(err.contains("official page"), "unexpected error: {err}");
    }

    #[test]
    fn resumes_partial_file_and_verifies_sha256() {
        let body: &'static [u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let (url, seen) = test_server(body);
        let dir = std::env::temp_dir().join(format!("osl_dl_resume_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let filename = "resume-test.iso";
        std::fs::write(dir.join(format!("{filename}.part")), &body[..10]).unwrap();
        let sha = sha256_bytes(body);
        let events: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let events2 = events.clone();
        let cancel = AtomicBool::new(false);
        run_download_with(
            |_dl, _total, _speed, status, detail| events2.lock().unwrap().push((status.to_string(), detail.to_string())),
            &cancel, &url, filename, &sha, body.len() as u64, &dir,
        ).unwrap();
        assert_eq!(std::fs::read(dir.join(filename)).unwrap(), body);
        assert!(!dir.join(format!("{filename}.part")).exists());
        let s = seen.lock().unwrap();
        assert!(s.iter().any(|l| l.contains("range=Some(10)")), "expected Range resume from 10, saw {s:?}");
        drop(s);
        let ev = events.lock().unwrap();
        assert!(ev.iter().any(|(st, _)| st == "verifying"));
        assert_eq!(ev.last().unwrap().0, "done");
        drop(ev);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checksum_mismatch_removes_partial_file() {
        let body: &'static [u8] = b"small iso payload";
        let (url, _seen) = test_server(body);
        let dir = std::env::temp_dir().join(format!("osl_dl_bad_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let filename = "bad.iso";
        let bad = "0".repeat(64);
        let cancel = AtomicBool::new(false);
        let err = run_download_with(|_, _, _, _, _| {}, &cancel, &url, filename, &bad, body.len() as u64, &dir).unwrap_err();
        assert!(err.contains("SHA256 mismatch"), "unexpected error: {err}");
        assert!(!dir.join(filename).exists());
        assert!(!dir.join(format!("{filename}.part")).exists());
        let _ = std::fs::remove_dir_all(&dir);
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
