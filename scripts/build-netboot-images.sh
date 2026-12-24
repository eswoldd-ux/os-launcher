#!/usr/bin/env bash
# Build the bootable os-launcher netboot USB images.
#
# Why this is not a simple "patch autoexec.ipxe" job:
#   The stock netboot.xyz USB image (netboot.xyz.img) embeds its own menu
#   script inside netboot.xyz.lkrn / netboot.xyz.efi (iPXE is built with
#   EMBED=netboot.xyz), so a patched /autoexec.ipxe is ignored on that image.
#   The generic iPXE project bootloaders carry NO embedded script and instead
#   load /autoexec.ipxe from the media (BIOS: syslinux initrd, UEFI:
#   efi_autoexec). We therefore take the netboot.xyz image only as a
#   partitioned + syslinux template and swap in the generic iPXE binaries.
#
# Images produced:
#   os-launcher-netboot.img      Legacy BIOS + UEFI (Secure Boot off), custom menu
#   os-launcher-netboot-sb.img   UEFI (Secure Boot on/off), custom menu
#   SHA256SUMS.txt
#
# Requirements: bash, curl, sha256sum, mtools (mcopy, mdir, mdel). Linux only.
# Usage: scripts/build-netboot-images.sh <output-dir>
set -euo pipefail

NBX_VERSION="3.0.3"
NBX_BASE="https://github.com/netbootxyz/netboot.xyz/releases/download/${NBX_VERSION}"
IPXE_VERSION="v2.0.0"
IPXE_USB_URL="https://github.com/ipxe/ipxe/releases/download/${IPXE_VERSION}/ipxe.usb"
# Pinned SHA256 of the iPXE v2.0.0 ipxe.usb release asset.
IPXE_USB_SHA256="deaa45f496bbdafd6c9ce7c0c4e8382f07bbcd18a7a11c6f2e718d089f4d2b17"
# The netboot.xyz USB images are a MBR + one FAT12 partition starting at
# sector 32 (byte offset 16384). The iPXE ipxe.usb is a superfloppy (FAT at 0).
NBX_FAT_OFFSET=16384
IPXE_USB_FAT_OFFSET=0

OUT="${1:?usage: $0 <output-dir>}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IPXE_SCRIPT="${ROOT}/netboot/os-launcher.ipxe"
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

for tool in curl sha256sum mcopy mdir mdel; do
  command -v "${tool}" >/dev/null || { echo "${tool} is required" >&2; exit 1; }
done

mkdir -p "${OUT}" "${WORK}/out"

fetch_verified() { # <url> <dest> <expected-sha256| ->
  local url="$1" dest="$2" expected="${3:-}"
  curl -fsSL -o "${dest}" "${url}"
  if [ -n "${expected}" ]; then
    echo "${expected}  ${dest}" | sha256sum -c - >/dev/null
    echo "verified $(basename "${dest}") (${expected:0:16}...)"
  fi
}

# --- netboot.xyz template images (checksums ship with the pinned release) ---
curl -fsSL -o "${WORK}/nbx-checksums.txt" "${NBX_BASE}/netboot.xyz-sha256-checksums.txt"
fetch_nbx() {
  local name="$1" expected
  expected="$(awk -v n="$name" '$2=="*"n || $2==n {print $1}' "${WORK}/nbx-checksums.txt" | head -n1)"
  [ -n "${expected}" ] || { echo "no pinned checksum for ${name}" >&2; exit 1; }
  curl -fsSL -o "${WORK}/${name}" "${NBX_BASE}/${name}"
  echo "${expected}  ${WORK}/${name}" | sha256sum -c - >/dev/null
  echo "verified ${name} (${expected:0:16}...)"
}
fetch_nbx netboot.xyz.img
fetch_nbx netboot.xyz-sb.img

# --- generic iPXE binaries (no embedded menu script) ---
fetch_verified "${IPXE_USB_URL}" "${WORK}/ipxe.usb" "${IPXE_USB_SHA256}"
mcopy -o -i "${WORK}/ipxe.usb@@${IPXE_USB_FAT_OFFSET}" ::/ipxe.lkrn "${WORK}/ipxe.lkrn"
mcopy -o -i "${WORK}/ipxe.usb@@${IPXE_USB_FAT_OFFSET}" ::/EFI/BOOT/BOOTX64.EFI "${WORK}/ipxe.efi"
echo "generic iPXE: ipxe.lkrn=$(stat -c%s "${WORK}/ipxe.lkrn")B ipxe.efi=$(stat -c%s "${WORK}/ipxe.efi")B"

# --- syslinux config for the classic image (boots the generic ipxe.lkrn) ---
cat > "${WORK}/syslinux.cfg" <<'EOF'
SAY os-launcher netboot
TIMEOUT 30
DEFAULT ipxe.lkrn
LABEL ipxe.lkrn
 KERNEL ipxe.lkrn
 APPEND initrd=autoexec.ipxe
EOF

# --- classic image: netboot.xyz partition/syslinux template + generic iPXE ---
IMG="${WORK}/out/os-launcher-netboot.img"
cp "${WORK}/netboot.xyz.img" "${IMG}"
# Drop netboot.xyz's embedded-script kernel and its EFI binary, then install the
# generic iPXE equivalents plus our menu.
mdel -i "${IMG}@@${NBX_FAT_OFFSET}" ::/netboot.xyz.lkrn
mcopy -o -i "${IMG}@@${NBX_FAT_OFFSET}" "${WORK}/ipxe.lkrn" ::/ipxe.lkrn
mcopy -o -i "${IMG}@@${NBX_FAT_OFFSET}" "${WORK}/ipxe.efi" ::/EFI/BOOT/BOOTX64.EFI
mcopy -o -i "${IMG}@@${NBX_FAT_OFFSET}" "${IPXE_SCRIPT}" ::/autoexec.ipxe
mcopy -o -i "${IMG}@@${NBX_FAT_OFFSET}" "${WORK}/syslinux.cfg" ::/syslinux.cfg
echo "built ${OUT}/os-launcher-netboot.img"

# --- Secure Boot image: netboot.xyz-sb already uses generic signed iPXE, so
#     only the menu script needs replacing. UEFI only; works with SB on/off. ---
SBIMG="${WORK}/out/os-launcher-netboot-sb.img"
cp "${WORK}/netboot.xyz-sb.img" "${SBIMG}"
mcopy -o -i "${SBIMG}@@${NBX_FAT_OFFSET}" "${IPXE_SCRIPT}" ::/autoexec.ipxe
echo "built ${OUT}/os-launcher-netboot-sb.img"

# --- checksums ---
(
  cd "${WORK}/out"
  sha256sum os-launcher-netboot.img os-launcher-netboot-sb.img > SHA256SUMS.txt
  cp os-launcher-netboot.img os-launcher-netboot-sb.img SHA256SUMS.txt "${OUT}/"
  echo "---"
  cat SHA256SUMS.txt
)