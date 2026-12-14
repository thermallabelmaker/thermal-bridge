# ThermalBridge

A ~1 MB open-source agent that lets [thermallabelmaker.com](https://thermallabelmaker.com) print labels **silently and at exact size**, and route 2×1 and 4×6 jobs to different printers automatically. Label data goes from your browser tab to your printer on the same computer. Nothing is sent to any server.

## What it does
- Listens on `127.0.0.1:17420` only (never on your network).
- Accepts requests only from `https://thermallabelmaker.com` and the official Chrome extension, and only after you click **Allow** once in a native dialog that shows a 6-digit code.
- Prints ZPL / TSPL as RAW, and PDFs with exact media size and no scaling (macOS/Linux via CUPS; Windows via winspool RAW).
- Network printers over raw TCP 9100 (Zebra, TSC, warehouse printers), LAN addresses only.

## Install
Download the build for your OS from Releases and run it once. It adds itself to your login items; `thermal-bridge --uninstall` removes that.

```
thermal-bridge [--port 17420] [--no-autostart] [--uninstall] [--config <file>]
```

Config (paired browsers as SHA-256 hashes, routing rules, network printers) lives in:
- macOS `~/Library/Application Support/ThermalBridge/config.json`
- Windows `%APPDATA%\ThermalBridge\config.json`
- Linux `~/.config/ThermalBridge/config.json`

## API
| Method | Path | Auth |
|---|---|---|
| GET | `/v1/status` | Origin |
| POST | `/v1/pair`, `/v1/pair/wait` | Origin + native confirmation |
| GET | `/v1/printers` | Origin + `X-Bridge-Token` |
| GET/PUT | `/v1/routes`, `/v1/tcp-printers` | Origin + token |
| POST | `/v1/print` | Origin + token |

Security tests live in `tests/api.rs` (foreign Origin, DNS-rebinding Host, missing token, nonce-protected confirm page, virtual TCP 9100 printer).

## Build
```
cargo test
cargo build --release
```
Set `TLM_EXTENSION_ID` at build time to trust the published Chrome extension.

## Limits (v1)
- Direct PDF printing on Windows isn't supported yet; use ZPL or TSPL there.
- No menu-bar icon yet; it runs in the background.

MIT licensed.
