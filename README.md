# ThermalBridge

A ~1 MB open-source local printing agent for [ThermalLabelMaker](https://thermallabelmaker.com/) that prints thermal labels **silently and at exact dot size**, and automatically routes 2×1 FNSKU / SKU jobs and 4×6 shipping labels to separate printers. Label data stays on your machine — straight from your browser tab to your printer with zero cloud uploads.

- **Web Workbench**: [thermallabelmaker.com](https://thermallabelmaker.com/)
- **Downloads & Setup Guide**: [thermallabelmaker.com/bridge](https://thermallabelmaker.com/bridge)
- **Chrome Extension**: [Install from Chrome Web Store](https://chromewebstore.google.com/detail/thermallabelmaker-%E2%80%94-30-up/afcgegnihogpkfelchcjlcdhocipille) · [Overview](https://thermallabelmaker.com/extension)
- **4×6 FBA Box & UPS Label Splitter**: [thermallabelmaker.com/tools/fba-box-shipping-label-splitter](https://thermallabelmaker.com/tools/fba-box-shipping-label-splitter)
- **Why not WebUSB on macOS?**: [WebUSB `claimInterface` CUPS Fix Guide](https://thermallabelmaker.com/guides/webusb-macos-claiminterface-cups-fix)

## Why ThermalBridge?
Browser print dialogs silently reset paper sizes to Letter/A4, apply Fit-to-Page scaling, and require clicking Print on every batch. On macOS and Windows, WebUSB also fails with `claimInterface` errors because CUPS / WinSpool already owns your USB printer (see our [macOS WebUSB & CUPS technical write-up](https://thermallabelmaker.com/guides/webusb-macos-claiminterface-cups-fix)).

ThermalBridge prints natively through your existing OS print queue (`CUPS -o raw` on macOS/Linux, WinSpool RAW on Windows) or direct private LAN TCP 9100 — no driver deletion and no Zadig hacks.

## What it does
- Listens on `127.0.0.1:17420` only (never exposed on your LAN or internet).
- Accepts requests strictly from `https://thermallabelmaker.com` and the official [ThermalLabelMaker Chrome extension](https://thermallabelmaker.com/extension), and only after you approve a 6-digit pairing code in a native dialog.
- Prints raw **ZPL** (Zebra, Sato, Honeywell) and **TSPL** (Rollo, MUNBYN, TSC, iDPRT, Xprinter), plus exact-size unscaled **PDFs** on macOS/Linux via CUPS.
- Supports dual-printer auto-routing: send 2×1 FNSKU labels to your barcode printer and 4×6 labels from the [FBA Box & UPS Label Splitter](https://thermallabelmaker.com/tools/fba-box-shipping-label-splitter) to your shipping printer in parallel.
- Supports networked Zebra / warehouse printers over raw TCP 9100 (private LAN addresses only).

## Install
Download the prebuilt release for macOS, Windows, or Linux from [GitHub Releases](https://github.com/thermallabelmaker/thermal-bridge/releases/latest) or the [ThermalBridge download page](https://thermallabelmaker.com/bridge) and run it once. It adds itself to your login items; `thermal-bridge --uninstall` removes it cleanly.

```sh
thermal-bridge [--port 17420] [--no-autostart] [--uninstall] [--config <file>]
```

Config (paired browsers stored as SHA-256 hashes, size-based routing rules, and LAN TCP printers) lives in:
- **macOS**: `~/Library/Application Support/ThermalBridge/config.json`
- **Windows**: `%APPDATA%\ThermalBridge\config.json`
- **Linux**: `~/.config/ThermalBridge/config.json`

## Local API
| Method | Path | Auth |
|---|---|---|
| `GET` | `/v1/status` | Origin |
| `POST` | `/v1/pair`, `/v1/pair/wait` | Origin + native confirmation |
| `GET` | `/v1/printers` | Origin + `X-Bridge-Token` |
| `GET` / `PUT` | `/v1/routes`, `/v1/tcp-printers` | Origin + token |
| `POST` | `/v1/print` | Origin + token |

Security tests live in `tests/api.rs` (foreign Origin rejection, DNS-rebinding Host protection, missing token checks, nonce-protected confirmation flow, virtual TCP 9100 printer).

## Build from source
```sh
cargo test
cargo build --release
```
Set `TLM_EXTENSION_ID` at build time to trust the published Chrome extension (`afcgegnihogpkfelchcjlcdhocipille`).

## Limits (v1)
- Direct PDF printing on Windows isn't supported yet; use ZPL or TSPL there.
- Runs as a lightweight background agent.

## License
MIT — built for [ThermalLabelMaker](https://thermallabelmaker.com/).
