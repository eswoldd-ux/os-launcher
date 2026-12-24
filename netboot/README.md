# os-launcher netboot USB images

`netboot/os-launcher.ipxe` is the boot menu stored as `/autoexec.ipxe` on the
USB images. `scripts/build-netboot-images.sh` assembles the images from pinned
upstream assets and the app embeds them at compile time (`include_bytes!`).

| File | Boot modes | Secure Boot | Bootloader binaries |
|---|---|---|---|
| `src-tauri/resources/netboot/os-launcher-netboot.img` | Legacy BIOS + UEFI | must be **off** | generic iPXE v2.0.0 (unsigned) |
| `src-tauri/resources/netboot/os-launcher-netboot-sb.img` | UEFI only | on **or** off | iPXE project signed binaries |

Both images are ~2 MiB and contain **no OS payload** — at boot the menu
downloads the chosen installer's kernel/initrd (then packages) over the
internet. The target PC needs **wired Ethernet**; iPXE has no Wi-Fi.

## How the menu is loaded (and why not just "patch autoexec.ipxe")

The stock `netboot.xyz.img` embeds its own menu script *inside*
`netboot.xyz.lkrn` / `netboot.xyz.efi` (iPXE is compiled with `EMBED=`), so a
patched `/autoexec.ipxe` is ignored on that image. The **generic** iPXE
bootloaders carry no embedded script and instead load `/autoexec.ipxe` from the
media:

- **Legacy BIOS:** syslinux loads `ipxe.lkrn` with `APPEND initrd=autoexec.ipxe`.
- **UEFI:** `EFI/BOOT/BOOTX64.EFI` picks up `/autoexec.ipxe` via iPXE's
  `efi_autoexec`.

So the build script uses the netboot.xyz image only as a *partitioned + syslinux
template* and swaps in the generic iPXE binaries for the classic image. The
Secure Boot image already ships the generic signed iPXE binaries, so only its
`/autoexec.ipxe` is replaced.

The menu is served over **HTTP** (`http://boot.netboot.xyz/3.0.3/...`): the
generic iPXE build has no TLS, and boot.netboot.xyz serves identical content
over HTTP with no redirect. Distro packages come from the mirrors over HTTP too.

Verified in QEMU (BIOS + OVMF/UEFI) on Debian 13: the os-launcher menu appears,
`boot.cfg` loads, and chaining a distro (e.g. Debian) reaches its installer
menu.

## Rebuilding

On a Linux machine with `curl`, `sha256sum` and `mtools` (`mcopy`, `mdir`, `mdel`):

```bash
scripts/build-netboot-images.sh /tmp/netboot-out
cp /tmp/netboot-out/os-launcher-netboot*.img src-tauri/resources/netboot/
cp /tmp/netboot-out/SHA256SUMS.txt        src-tauri/resources/netboot/
```

Pinned upstream assets (checksum-verified by the script):

- netboot.xyz **3.0.3** — `netboot.xyz.img`, `netboot.xyz-sb.img` (template + SB binaries)
- iPXE **v2.0.0** — `ipxe.usb` (generic `ipxe.lkrn` + `BOOTX64.EFI`)

## Credits / license

Bootloaders: [iPXE](https://ipxe.org) (GPLv2) and the
[netboot.xyz](https://netboot.xyz) 3.0.3 release assets. Menu distro scripts are
fetched at runtime from netboot.xyz's public menus at `boot.netboot.xyz`. The
`os-launcher.ipxe` menu script is part of os-launcher (MIT).