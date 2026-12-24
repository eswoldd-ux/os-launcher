#!/usr/bin/env python3
"""os-catalog.json healthcheck.

Validates the catalog structurally and verifies every entry against the official
upstream sources:

  1. schema/structural validation (required fields, allowed domains, sha256 format)
  2. HTTP HEAD of each ISO URL (must be 200/206 with a sane Content-Length)
  3. fetch the official checksum file (sha256_url) and confirm that it lists the
     exact `sha256[:space:]*filename` pair recorded in the catalog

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
        for field in ("name", "family", "description", "architectures", "requirements", "use_cases", "iso"):
            if field not in entry:
                errs.append(f"{p}: missing {field}")
        iso = entry.get("iso") or {}
        for field in ("url", "filename", "sha256", "sha256_url"):
            if not iso.get(field):
                errs.append(f"{p}.iso: missing {field}")
        if iso.get("sha256") and not re.match(r"^[a-f0-9]{64}$", iso["sha256"]):
            errs.append(f"{p}.iso.sha256: not a lowercase 64-char hex digest")
        for url_field in ("url", "sha256_url"):
            u = iso.get(url_field, "")
            if u and not domain_ok(u):
                errs.append(f"{p}.iso.{url_field}: host {host(u)!r} is not an approved upstream domain")
        for m in iso.get("mirrors", []):
            if not domain_ok(m):
                errs.append(f"{p}.iso.mirrors: host {host(m)!r} is not an approved upstream domain")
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


def check_entry(entry: dict, timeout: float) -> list[str]:
    errs: list[str] = []
    oid = entry.get("id", "?")
    iso = entry.get("iso") or {}
    url = iso.get("url", "")
    status, headers = http_head(url, timeout)
    if status not in (200, 206):
        errs.append(f"{oid}: ISO HEAD {url} returned {status} {headers.get('error','')}".strip())
    else:
        cl = headers.get("content-length")
        if cl and iso.get("size_bytes"):
            try:
                if abs(int(cl) - int(iso["size_bytes"])) > int(iso["size_bytes"]) * 0.02:
                    errs.append(f"{oid}: Content-Length {cl} differs from catalog size_bytes {iso['size_bytes']}")
            except ValueError:
                pass
    try:
        text = http_get_text(iso.get("sha256_url", ""), timeout)
    except Exception as exc:  # noqa: BLE001
        errs.append(f"{oid}: checksum file fetch failed: {exc}")
        return errs
    if not checksum_file_contains(text, iso.get("sha256", ""), iso.get("filename", "")):
        errs.append(
            f"{oid}: checksum mismatch — catalog sha256 {iso.get('sha256', '')[:16]}… "
            f"not found for {iso.get('filename')} in {iso.get('sha256_url')}"
        )
    return errs


def main() -> int:
    ap = argparse.ArgumentParser(description="Validate and health-check os-catalog.json")
    ap.add_argument("--catalog", default=str(Path(__file__).resolve().parent.parent / "catalog" / "os-catalog.json"))
    ap.add_argument("--timeout", type=float, default=20.0)
    ap.add_argument("--skip-network", action="store_true", help="structural validation only")
    ap.add_argument("--json", action="store_true", help="machine-readable output")
    args = ap.parse_args()

    catalog = json.loads(Path(args.catalog).read_text(encoding="utf-8"))
    errors = validate_structure(catalog)
    if not args.skip_network:
        for entry in catalog.get("os", []):
            errors.extend(check_entry(entry, args.timeout))

    result = {
        "ok": not errors,
        "entries": len(catalog.get("os", [])),
        "errors": errors,
    }
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(f"os-catalog healthcheck: {result['entries']} entries, {len(errors)} error(s)")
        for e in errors:
            print(f"  FAIL: {e}")
        if not errors:
            print("  OK: all URL checks and checksums match the official upstream sources.")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
