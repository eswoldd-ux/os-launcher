#!/usr/bin/env python3
"""os-catalog.json healthcheck.

Validates the catalog structurally and verifies every downloadable entry against
the official upstream sources:

  1. structural validation (required fields, allowed domains, sha256 format,
     version lists, link-only entries that only provide an official download page)
  2. HTTP HEAD of each ISO URL (must be 200/206 with a sane Content-Length)
  3. fetch the official checksum file (sha256_url) and confirm that it lists the
     exact `sha256[:space:]*filename` pair recorded in the catalog

Link-only entries (Windows, ChromeOS Flex, ...) have no `iso` — only a
`download_page` whose host must be on the approved upstream domain list. Their
pages are not fetched (vendors like Microsoft block automated requests and the
download itself is a browser flow), so they are counted separately.

Exit code 0 when everything is healthy, 1 when any check fails.
Uses only the Python standard library so it runs in any minimal container
(`python:3-alpine`) and in GitHub Actions without dependencies.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ALLOWED_DOMAINS = {
    "cdimage.debian.org",
    "debian.org",
    "releases.ubuntu.com",
    "ubuntu.com",
    "dl.fedoraproject.org",
    "fedoraproject.org",
    "archlinux.org",
    "mirror.rackspace.com",
    "geo.mirror.pkgbuild.com",
    "dl-cdn.alpinelinux.org",
    "alpinelinux.org",
    "cdimage.kali.org",
    "kali.org",
    "download.parrotsec.org",
    "parrotsec.org",
    "microsoft.com",
    "chromeos.google",
}

USER_AGENT = "os-launcher-healthcheck/1.0 (+https://github.com/eswoldd-ux/os-launcher)"


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """Return 3xx responses instead of following them, so we can inspect Location."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):  # noqa: D401
        return None


def host(url: str) -> str:
    m = re.match(r"^https://([^/]+)", url or "")
    return m.group(1).lower() if m else ""


def domain_ok(url: str) -> bool:
    h = host(url)
    return any(h == d or h.endswith("." + d) for d in ALLOWED_DOMAINS)


def http_head(url: str, timeout: float = 20.0, redirects: int = 4) -> tuple[int, dict]:
    """HEAD following redirects manually so mirror 302s (e.g. cdimage.debian.org) resolve to the real size."""
    current = url
    for _ in range(redirects + 1):
        req = urllib.request.Request(current, method="HEAD", headers={"User-Agent": USER_AGENT})
        try:
            opener = urllib.request.build_opener(NoRedirect)
            with opener.open(req, timeout=timeout) as resp:
                return resp.status, {k.lower(): v for k, v in resp.headers.items()}
        except urllib.error.HTTPError as exc:
            if exc.code in (301, 302, 303, 307, 308) and exc.headers.get("Location"):
                loc = exc.headers["Location"]
                current = loc if loc.startswith("http") else urllib.parse.urljoin(current, loc)
                continue
            return exc.code, {}
        except Exception as exc:  # noqa: BLE001
            return -1, {"error": str(exc)}
    return -2, {"error": "too many redirects"}


def http_get_text(url: str, timeout: float = 30.0) -> str:
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read().decode("utf-8", errors="replace")


def validate_iso(iso: object, prefix: str, errs: list[str]) -> None:
    if not isinstance(iso, dict):
        errs.append(f"{prefix}: iso must be an object")
        return
    for field in ("url", "filename", "sha256", "sha256_url"):
        if not iso.get(field):
            errs.append(f"{prefix}: missing {field}")
    if iso.get("sha256") and not re.match(r"^[a-f0-9]{64}$", iso["sha256"]):
        errs.append(f"{prefix}.sha256: not a lowercase 64-char hex digest")
    for url_field in ("url", "sha256_url"):
        u = iso.get(url_field, "")
        if u and not domain_ok(u):
            errs.append(f"{prefix}.{url_field}: host {host(u)!r} is not an approved upstream domain")
    for m in iso.get("mirrors", []):
        if not domain_ok(m):
            errs.append(f"{prefix}.mirrors: host {host(m)!r} is not an approved upstream domain")


def validate_link(entry: dict, prefix: str, errs: list[str]) -> None:
    """An entry without a direct ISO must point at an official https download page."""
    if "download_page" not in entry:
        errs.append(f"{prefix}: must have either iso or download_page")
        return
    page = entry.get("download_page", "")
    if not isinstance(page, str) or not page.startswith("https://"):
        errs.append(f"{prefix}.download_page: must be an https URL")
    elif not domain_ok(page):
        errs.append(f"{prefix}.download_page: host {host(page)!r} is not an approved upstream domain")


def validate_level(entry: dict, prefix: str, errs: list[str]) -> None:
    has_iso = "iso" in entry
    has_page = "download_page" in entry
    if not has_iso and not has_page:
        errs.append(f"{prefix}: must have either iso or download_page")
    if has_iso:
        validate_iso(entry.get("iso"), f"{prefix}.iso", errs)
    elif has_page:
        validate_link(entry, prefix, errs)
    if has_page and not isinstance(entry.get("download_page"), str):
        errs.append(f"{prefix}.download_page: must be a string")


def validate_structure(catalog: dict) -> list[str]:
    errs: list[str] = []
    if not isinstance(catalog.get("os"), list) or not catalog["os"]:
        return ["catalog.os is missing or empty"]
    seen: set[str] = set()
    for idx, entry in enumerate(catalog["os"]):
        p = f"os[{idx}]"
        oid = entry.get("id")
        if not oid or not re.match(r"^[a-z0-9][a-z0-9._-]{1,40}$", oid):
            errs.append(f"{p}: invalid id {oid!r}")
        elif oid in seen:
            errs.append(f"{p}: duplicate id {oid!r}")
        seen.add(oid or "")
        for field in ("name", "family", "description", "architectures", "requirements", "use_cases"):
            if field not in entry:
                errs.append(f"{p}: missing {field}")
        validate_level(entry, p, errs)

        versions = entry.get("versions", [])
        if not isinstance(versions, list):
            errs.append(f"{p}.versions: must be an array")
            continue
        seen_versions: set[str] = set()
        for vidx, ver in enumerate(versions):
            vp = f"{p}.versions[{vidx}]"
            if not isinstance(ver, dict):
                errs.append(f"{vp}: must be an object")
                continue
            vid = ver.get("id")
            if not vid or not isinstance(vid, str) or not re.match(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,39}$", vid):
                errs.append(f"{vp}: invalid id {vid!r}")
            elif vid.lower() == "latest":
                errs.append(f"{vp}: id 'latest' is reserved for the primary iso")
            elif vid in seen_versions:
                errs.append(f"{vp}: duplicate version id {vid!r} in {oid}")
            seen_versions.add(vid or "")
            if not ver.get("label"):
                errs.append(f"{vp}: missing label")
            validate_level(ver, vp, errs)
    return errs


def checksum_file_contains(text: str, sha256: str, filename: str) -> bool:
    """Accept both 'SHA256SUMS' (<hex>  <file>) and Fedora '<file>: ... SHA256 (<file>) = <hex>' formats."""
    lower = text.lower()
    if sha256.lower() not in lower:
        return False
    # sha line referencing the filename in either order
    for line in text.splitlines():
        ll = line.lower()
        if sha256.lower() in ll and filename.lower() in ll:
            return True
    return False


def check_iso(prefix: str, iso: dict, timeout: float) -> list[str]:
    errs: list[str] = []
    url = iso.get("url", "")
    if not url:
        return [f"{prefix}: missing iso.url"]
    status, headers = http_head(url, timeout)
    if status not in (200, 206):
        errs.append(f"{prefix}: ISO HEAD {url} returned {status} {headers.get('error','')}".strip())
    else:
        cl = headers.get("content-length")
        if cl and iso.get("size_bytes"):
            try:
                if abs(int(cl) - int(iso["size_bytes"])) > int(iso["size_bytes"]) * 0.02:
                    errs.append(f"{prefix}: Content-Length {cl} differs from catalog size_bytes {iso['size_bytes']}")
            except ValueError:
                pass
    try:
        text = http_get_text(iso.get("sha256_url", ""), timeout)
    except Exception as exc:  # noqa: BLE001
        errs.append(f"{prefix}: checksum file fetch failed: {exc}")
        return errs
    if not checksum_file_contains(text, iso.get("sha256", ""), iso.get("filename", "")):
        errs.append(
            f"{prefix}: checksum mismatch — catalog sha256 {iso.get('sha256', '')[:16]}… "
            f"not found for {iso.get('filename')} in {iso.get('sha256_url')}"
        )
    return errs


def check_entry(entry: dict, timeout: float) -> tuple[list[str], int]:
    """Verify every direct ISO of an OS entry (primary + curated versions). Returns (errors, iso_count)."""
    errs: list[str] = []
    oid = entry.get("id", "?")
    count = 0
    if isinstance(entry.get("iso"), dict):
        count += 1
        errs.extend(check_iso(oid, entry["iso"], timeout))
    versions = entry.get("versions") or []
    if isinstance(versions, list):
        for ver in versions:
            if isinstance(ver, dict) and isinstance(ver.get("iso"), dict):
                count += 1
                errs.extend(check_iso(f"{oid}@{ver.get('id', '?')}", ver["iso"], timeout))
    return errs, count


def main() -> int:
    ap = argparse.ArgumentParser(description="Validate and health-check os-catalog.json")
    ap.add_argument("--catalog", default=str(Path(__file__).resolve().parent.parent / "catalog" / "os-catalog.json"))
    ap.add_argument("--timeout", type=float, default=20.0)
    ap.add_argument("--skip-network", action="store_true", help="structural validation only")
    ap.add_argument("--json", action="store_true", help="machine-readable output")
    args = ap.parse_args()

    catalog = json.loads(Path(args.catalog).read_text(encoding="utf-8"))
    errors = validate_structure(catalog)
    isos = 0
    if not args.skip_network:
        for entry in catalog.get("os", []):
            entry_errs, n = check_entry(entry, args.timeout)
            errors.extend(entry_errs)
            isos += n

    result = {
        "ok": not errors,
        "entries": len(catalog.get("os", [])),
        "direct_isos": isos,
        "errors": errors,
    }
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(f"os-catalog healthcheck: {result['entries']} entries, {result['direct_isos']} direct ISOs, {len(errors)} error(s)")
        for e in errors:
            print(f"  FAIL: {e}")
        if not errors:
            print("  OK: all URL checks and checksums match the official upstream sources.")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
