// os-launcher UI — plain ES module, no framework.
// Talks to the Rust backend via Tauri's invoke().
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const fmtGb = (n) => (Math.round(n * 10) / 10).toFixed(1) + " GB";
const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));

// Keep in sync with the backend's ImageVariant::note().
const VARIANT_NOTES = {
  standard: "Boots on Legacy BIOS and UEFI. The target PC needs Secure Boot disabled (the bootloader is unsigned).",
  secureboot: "UEFI only. Uses the iPXE project's signed bootloaders, so it works with Secure Boot enabled or disabled.",
};

function renderSummary(hw) {
  const bestDisk = (hw.disks || []).reduce((a, b) => (b.free_gb > (a?.free_gb ?? -1) ? b : a), null);
  const cards = [
    ["OS / architecture", `${hw.os.name} ${hw.os.version}`, `${hw.os.arch} · ${hw.os.family}`],
    ["CPU", hw.cpu.model, `${hw.cpu.physical_cores} physical / ${hw.cpu.logical_cores} logical cores`],
    ["RAM", fmtGb(hw.memory.total_gb), `${fmtGb(hw.memory.available_gb)} available`],
    ["Best free disk", bestDisk ? fmtGb(bestDisk.free_gb) : "—", bestDisk ? `${bestDisk.mount} (${fmtGb(bestDisk.total_gb)} total)` : "no disk detected"],
    ["GPU", hw.gpus[0] || "Unknown GPU", hw.gpus.slice(1).join(", ")],
    ["Firmware", hw.firmware.mode.toUpperCase(), `Secure Boot: ${hw.firmware.secure_boot}`],
    ["Internet", hw.internet.online ? "Online" : "Offline", hw.internet.latency_ms != null ? `${hw.internet.latency_ms} ms` : hw.internet.detail],
  ];
  $("summary").innerHTML = cards
    .map(([k, v, d]) => `<div class="card"><div class="k">${esc(k)}</div><div class="v">${esc(v)}</div><div class="d">${esc(d)}</div></div>`)
    .join("");
}

function renderChecks(checks) {
  const sym = { ok: "✓", warn: "!", fail: "✗" };
  $("checks").innerHTML = checks
    .map((c) => `<li class="${esc(c.status)}"><span class="dot">${sym[c.status] || "?"}</span><span class="label">${esc(c.label)}</span><span class="detail">${esc(c.detail)}</span></li>`)
    .join("");
}

function renderRecommendations(list, useCase) {
  const hint = $("rec-hint");
  const compat = list.filter((r) => r.compatible);
  hint.textContent = `${compat.length} of ${list.length} distros fit this PC${useCase ? ` and the "${useCase}" use case` : ""}. Top pick first.`;
  $("recommendations").innerHTML = list
    .map((r, i) => {
      const o = r.os;
      const iso = o.iso;
      const chips = o.use_cases.map((u) => `<span class="chip">${esc(u)}</span>`).join("");
      const warnings = r.warnings.length ? `<div class="os-warnings">⚠ ${r.warnings.map(esc).join(" · ")}</div>` : "";
      const reasons = r.reasons.length ? `<div class="os-reasons">${r.reasons.map(esc).join(" · ")}</div>` : "";
      let meta;
      if (iso) {
        const size = iso.size_bytes ? fmtGb(iso.size_bytes / 1073741824) : "?";
        const older = (o.versions || []).filter((v) => v.iso).length;
        meta = `ISO: ${esc(iso.filename)} (${size})<br/>SHA256: ${esc(iso.sha256.slice(0, 16))}…${older ? ` · ${older} older version${older > 1 ? "s" : ""}` : ""}`;
      } else {
        meta = "Official download page only — no direct ISO in catalog.";
      }
      return `
        <div class="os-card ${r.compatible ? "" : "dim"}">
          <div class="os-head">
            <span class="os-name">${i === 0 && r.compatible ? "★ " : ""}${esc(o.name)}</span>
            <span class="os-score">score ${r.score.toFixed(1)}</span>
          </div>
          <div class="os-desc">${esc(o.description)}</div>
          <div class="chips">${chips}</div>
          ${reasons}
          ${warnings}
          <div class="os-meta">${meta}</div>
        </div>`;
    })
    .join("");
}

async function runScan() {
  const useCase = $("use-case").value;
  try {
    const hw = await invoke("preflight");
    renderSummary(hw);
    renderChecks(hw.checks);
    const recs = await invoke("recommend", { useCase, hw });
    renderRecommendations(recs, useCase);
  } catch (err) {
    $("summary").innerHTML = `<div class="card"><div class="k">Error</div><div class="v">Scan failed</div><div class="d">${esc(err)}</div></div>`;
  }
}

// ---------------- bootable netboot USB ----------------

function showUsbStatus(kind, msg) {
  const el = $("usb-status");
  el.hidden = false;
  el.className = "usb-status " + kind;
  el.textContent = msg;
}

function updateUsbCreateEnabled() {
  $("usb-create").disabled = !$("usb-drive").value;
}

function updateUsbVariantNote() {
  $("usb-variant-note").textContent = VARIANT_NOTES[$("usb-variant").value] || "";
}

async function refreshUsbDrives() {
  const sel = $("usb-drive");
  let drives = [];
  try {
    drives = await invoke("list_usb_drives");
  } catch (err) {
    drives = [];
    showUsbStatus("error", String(err));
  }
  const prev = sel.value;
  sel.innerHTML = "";
  if (!drives.length) {
    sel.innerHTML = '<option value="">— no removable drive detected —</option>';
  } else {
    for (const d of drives) {
      const gb = (d.size_bytes / 1073741824).toFixed(1);
      const opt = document.createElement("option");
      opt.value = d.device;
      opt.textContent = `${d.name} · ${gb} GB · ${d.device}${d.mounted ? " (mounted)" : ""}`;
      sel.appendChild(opt);
    }
    if ([...sel.options].some((o) => o.value === prev)) sel.value = prev;
  }
  updateUsbCreateEnabled();
}

async function createUsb() {
  const device = $("usb-drive").value;
  const variant = $("usb-variant").value;
  if (!device) return;
  const ok = window.confirm(
    `This ERASES the entire USB stick ${device} and writes the os-launcher netboot image.\n\n` +
    "The stick stays tiny; the target PC downloads the OS installer over wired Ethernet at boot.\n\nContinue?"
  );
  if (!ok) return;
  const btn = $("usb-create");
  btn.disabled = true;
  showUsbStatus("info", `Writing image to ${device} — this usually takes a few seconds…`);
  try {
    const report = await invoke("create_bootable_usb", { device, variant, confirm: true });
    showUsbStatus("ok", "✓ " + report.detail);
  } catch (err) {
    showUsbStatus("error", "✗ " + String(err));
  } finally {
    updateUsbCreateEnabled();
  }
}

// ---------------- ISO download ----------------

let dlId = null;
let catalogOs = [];

function dlSelectedOs() {
  return catalogOs.find((o) => o.id === $("dl-os").value) || null;
}

function dlHasDirect(os) {
  return !!os && (!!os.iso || (os.versions || []).some((v) => v.iso));
}

function updateDownloadControls() {
  const os = dlSelectedOs();
  $("dl-start").disabled = !dlHasDirect(os) || dlId !== null;
}

function updateDownloadVersions() {
  const os = dlSelectedOs();
  const verSel = $("dl-version");
  const ext = $("dl-external");
  verSel.innerHTML = "";
  ext.hidden = true;
  if (!os) {
    $("dl-start").disabled = true;
    return;
  }
  const versions = os.versions || [];
  if (os.iso) {
    const opt = document.createElement("option");
    opt.value = "";
    const gb = os.iso.size_bytes ? (os.iso.size_bytes / 1073741824).toFixed(1) + " GB" : "?";
    opt.textContent = `Latest — ${os.iso.filename} (${gb})`;
    verSel.appendChild(opt);
  }
  for (const v of versions) {
    if (!v.iso) continue;
    const opt = document.createElement("option");
    opt.value = v.id;
    const gb = v.iso.size_bytes ? (v.iso.size_bytes / 1073741824).toFixed(1) + " GB" : "?";
    opt.textContent = `${v.label} (${gb})`;
    verSel.appendChild(opt);
  }
  if (!dlHasDirect(os)) {
    $("dl-external-notes").textContent = os.notes || "No direct ISO — use the official download page.";
    $("dl-external-url").value = os.download_page || os.homepage || "";
    ext.hidden = false;
  }
  verSel.disabled = !dlHasDirect(os) || verSel.options.length < 2;
  updateDownloadControls();
}

async function loadDownloadList() {
  const sel = $("dl-os");
  try {
    const cat = await invoke("get_catalog");
    catalogOs = cat.os;
    sel.innerHTML = "";
    for (const o of cat.os) {
      const opt = document.createElement("option");
      opt.value = o.id;
      let suffix = "official page only";
      if (o.iso) {
        const gb = o.iso.size_bytes ? (o.iso.size_bytes / 1073741824).toFixed(1) + " GB" : "?";
        const older = (o.versions || []).filter((v) => v.iso).length;
        suffix = gb + (older ? ` · ${older} older` : "");
      }
      opt.textContent = `${o.name} · ${suffix}`;
      sel.appendChild(opt);
    }
    updateDownloadVersions();
  } catch (err) {
    sel.innerHTML = '<option value="">catalog error</option>';
    $("dl-start").disabled = true;
  }
}

function renderProgress(p) {
  $("dl-progress").hidden = false;
  if (p.total > 0) {
    $("dl-bar-fill").style.width = Math.min(100, (p.downloaded / p.total) * 100).toFixed(1) + "%";
  }
  const speed = p.speed_bps > 0 ? ` · ${(p.speed_bps / 1048576).toFixed(1)} MB/s` : "";
  const status = $("dl-status");
  status.textContent = `${p.detail}${speed}`;
  status.className = "dl-status " + p.status;
  $("dl-cancel").disabled = p.status !== "downloading";
  if (p.status === "done" || p.status === "error" || p.status === "cancelled") {
    dlId = null;
    updateDownloadControls();
  }
}

async function startDownload() {
  const osId = $("dl-os").value;
  const version = $("dl-version").value || null;
  if (!osId) return;
  $("dl-start").disabled = true;
  $("dl-progress").hidden = false;
  $("dl-bar-fill").style.width = "0%";
  const status = $("dl-status");
  status.textContent = "Starting…";
  status.className = "dl-status";
  try {
    dlId = await invoke("start_download", { osId, version, destDir: $("dl-dest").value });
  } catch (err) {
    dlId = null;
    status.textContent = "✗ " + err;
    status.className = "dl-status error";
    updateDownloadControls();
  }
}

async function cancelDownload() {
  if (dlId) { try { await invoke("cancel_download", { id: dlId }); } catch (e) { /* ignore */ } }
}

$("rescan").addEventListener("click", runScan);
$("use-case").addEventListener("change", runScan);
$("usb-refresh").addEventListener("click", refreshUsbDrives);
$("usb-drive").addEventListener("change", updateUsbCreateEnabled);
$("usb-variant").addEventListener("change", updateUsbVariantNote);
$("usb-create").addEventListener("click", createUsb);
$("dl-start").addEventListener("click", startDownload);
$("dl-cancel").addEventListener("click", cancelDownload);
$("dl-os").addEventListener("change", updateDownloadVersions);
$("dl-copy").addEventListener("click", async () => {
  const input = $("dl-external-url");
  let copied = false;
  try {
    await navigator.clipboard.writeText(input.value);
    copied = true;
  } catch (e) {
    input.select();
    copied = document.execCommand("copy");
  }
  const btn = $("dl-copy");
  btn.textContent = copied ? "Copied ✓" : "Select + copy";
  setTimeout(() => { btn.textContent = "Copy link"; }, 1600);
});
listen("download-progress", (e) => renderProgress(e.payload));
window.addEventListener("DOMContentLoaded", () => {
  runScan();
  updateUsbVariantNote();
  refreshUsbDrives();
  loadDownloadList();
});
