//! Native print paths. Everything here is blocking and runs on `spawn_blocking`.

use crate::config::TcpPrinter;
use serde::Serialize;
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Printer {
    pub name: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    Zpl,
    Tspl,
    Pdf,
}

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "zpl" => Some(Self::Zpl),
            "tspl" => Some(Self::Tspl),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }
}

pub struct Job<'a> {
    pub data: &'a [u8],
    pub format: Format,
    pub width_in: f64,
    pub height_in: f64,
    pub copies: u32,
    pub name: &'a str,
}

/// OS print system. Swappable so tests run without CUPS.
pub trait Backend: Send + Sync {
    fn list(&self) -> Result<Vec<Printer>, String>;
    /// Returns the OS job id.
    fn send(&self, printer: &str, job: &Job) -> Result<String, String>;
}

pub struct SystemBackend;

// ---------- macOS / Linux: CUPS command-line tools ----------
#[cfg(unix)]
impl Backend for SystemBackend {
    fn list(&self) -> Result<Vec<Printer>, String> {
        use std::process::Command;
        let default = Command::new("lpstat")
            .env("LC_ALL", "C")
            .arg("-d")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| s.split(':').nth(1).map(|d| d.trim().to_string()))
            .filter(|d| !d.is_empty() && !d.contains(' '));
        let out = Command::new("lpstat")
            .env("LC_ALL", "C")
            .arg("-p")
            .output()
            .map_err(|e| format!("CUPS not available: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut list = Vec::new();
        for line in text.lines() {
            // "printer Zebra_ZD421 is idle.  enabled since ..." / "printer X disabled since ..."
            let Some(rest) = line.strip_prefix("printer ") else { continue };
            let mut parts = rest.splitn(2, ' ');
            let name = parts.next().unwrap_or_default().to_string();
            let tail = parts.next().unwrap_or_default();
            let status = if tail.contains("disabled") {
                "paused"
            } else if tail.contains("printing") {
                "printing"
            } else {
                "ready"
            };
            list.push(Printer { is_default: default.as_deref() == Some(&name), name, kind: "cups", status: Some(status.into()) });
        }
        Ok(list)
    }

    fn send(&self, printer: &str, job: &Job) -> Result<String, String> {
        use std::process::{Command, Stdio};
        let copies = job.copies.max(1);
        match job.format {
            Format::Zpl | Format::Tspl => {
                // Many CUPS raw queues ignore `-n <copies>`, so write `copies` times directly.
                let mut last_id = String::from("queued");
                for _ in 0..copies {
                    let mut cmd = Command::new("lp");
                    cmd.env("LC_ALL", "C")
                        .arg("-d")
                        .arg(printer)
                        .arg("-t")
                        .arg(job.name)
                        .arg("-o")
                        .arg("raw");
                    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("lp failed: {e}"))?;
                    child.stdin.take().ok_or("lp stdin")?.write_all(job.data).map_err(|e| e.to_string())?;
                    let out = child.wait_with_output().map_err(|e| e.to_string())?;
                    if !out.status.success() {
                        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
                    }
                    let s = String::from_utf8_lossy(&out.stdout);
                    last_id = s.split_whitespace().nth(3).unwrap_or("queued").to_string();
                }
                Ok(last_id)
            }
            Format::Pdf => {
                let mut cmd = Command::new("lp");
                cmd.env("LC_ALL", "C")
                    .arg("-d")
                    .arg(printer)
                    .arg("-n")
                    .arg(copies.to_string())
                    .arg("-t")
                    .arg(job.name)
                    .arg("-o")
                    .arg(format!("media=Custom.{}x{}in", trim(job.width_in), trim(job.height_in)))
                    .arg("-o")
                    .arg("fit-to-page=false")
                    .arg("-o")
                    .arg("print-scaling=none")
                    .arg("-o")
                    .arg("document-format=application/pdf");
                let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("lp failed: {e}"))?;
                child.stdin.take().ok_or("lp stdin")?.write_all(job.data).map_err(|e| e.to_string())?;
                let out = child.wait_with_output().map_err(|e| e.to_string())?;
                if !out.status.success() {
                    return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
                }
                let s = String::from_utf8_lossy(&out.stdout);
                Ok(s.split_whitespace().nth(3).unwrap_or("queued").to_string())
            }
        }
    }
}

#[cfg(unix)]
fn trim(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

// ---------- Windows: winspool RAW ----------
#[cfg(windows)]
impl Backend for SystemBackend {
    fn list(&self) -> Result<Vec<Printer>, String> {
        win::list()
    }
    fn send(&self, printer: &str, job: &Job) -> Result<String, String> {
        if job.format == Format::Pdf {
            return Err("Direct PDF printing isn't available on Windows yet. Set this printer's protocol to ZPL or TSPL in Bridge settings.".into());
        }
        // Loop WritePrinter directly instead of allocating data.len() * copies (prevents OOM on large batches).
        win::send_raw(printer, job.name, job.data, job.copies.max(1))
    }
}

#[cfg(windows)]
mod win {
    use super::Printer;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Graphics::Printing::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    unsafe fn from_wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }

    pub fn list() -> Result<Vec<Printer>, String> {
        unsafe {
            let mut dlen = 0u32;
            GetDefaultPrinterW(std::ptr::null_mut(), &mut dlen);
            let mut dbuf = vec![0u16; dlen.max(1) as usize];
            let default = if GetDefaultPrinterW(dbuf.as_mut_ptr(), &mut dlen) != 0 { from_wide(dbuf.as_ptr()) } else { String::new() };

            let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
            let (mut needed, mut count) = (0u32, 0u32);
            EnumPrintersW(flags, std::ptr::null(), 2, std::ptr::null_mut(), 0, &mut needed, &mut count);
            if needed == 0 {
                return Ok(vec![]);
            }
            // Use Vec<u64> for 8-byte alignment required by PRINTER_INFO_2W.
            let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
            if EnumPrintersW(flags, std::ptr::null(), 2, buf.as_mut_ptr() as *mut u8, needed, &mut needed, &mut count) == 0 {
                return Err("EnumPrinters failed".into());
            }
            let max_entries = (buf.len() * std::mem::size_of::<u64>()) / std::mem::size_of::<PRINTER_INFO_2W>();
            let safe_count = (count as usize).min(max_entries);
            let infos = std::slice::from_raw_parts(buf.as_ptr() as *const PRINTER_INFO_2W, safe_count);
            Ok(infos
                .iter()
                .map(|i| {
                    let name = from_wide(i.pPrinterName);
                    let status = if i.Status & PRINTER_STATUS_PAPER_JAM != 0 {
                        "paper_jam"
                    } else if i.Status & PRINTER_STATUS_PAPER_OUT != 0 {
                        "paper_out"
                    } else if i.Status & PRINTER_STATUS_DOOR_OPEN != 0 {
                        "door_open"
                    } else if i.Status & PRINTER_STATUS_ERROR != 0 {
                        "error"
                    } else if i.Status & PRINTER_STATUS_PAUSED != 0 {
                        "paused"
                    } else if i.Status & PRINTER_STATUS_OFFLINE != 0 {
                        "offline"
                    } else {
                        "ready"
                    };
                    Printer { is_default: name == default, name, kind: "winspool", status: Some(status.into()) }
                })
                .collect())
        }
    }

    pub fn send_raw(printer: &str, doc: &str, data: &[u8], copies: u32) -> Result<String, String> {
        unsafe {
            let mut h: HANDLE = std::ptr::null_mut();
            let pname = wide(printer);
            if OpenPrinterW(pname.as_ptr(), &mut h, std::ptr::null()) == 0 {
                return Err(format!("Can't open printer {printer}"));
            }
            let dname = wide(doc);
            let dtype = wide("RAW");
            let info = DOC_INFO_1W { pDocName: dname.as_ptr() as _, pOutputFile: std::ptr::null_mut(), pDatatype: dtype.as_ptr() as _ };
            let job = StartDocPrinterW(h, 1, &info as *const _ as _);
            if job == 0 {
                ClosePrinter(h);
                return Err("StartDocPrinter failed".into());
            }
            let mut failed = false;
            for _ in 0..copies.max(1) {
                StartPagePrinter(h);
                let mut written = 0u32;
                let ok = WritePrinter(h, data.as_ptr() as _, data.len() as u32, &mut written);
                EndPagePrinter(h);
                if ok == 0 || written as usize != data.len() {
                    failed = true;
                    break;
                }
            }
            EndDocPrinter(h);
            ClosePrinter(h);
            if failed {
                return Err("WritePrinter failed".into());
            }
            Ok(job.to_string())
        }
    }
}

// ---------- LAN printers: raw TCP 9100 ----------
pub fn is_allowed_lan_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        // Strictly RFC1918 private LAN only — blocks loopback (127.0.0.0/8), link-local/IMDS (169.254.0.0/16), and public IPs.
        std::net::IpAddr::V4(v4) => v4.is_private(),
        // IPv6 Unique Local Addresses (fc00::/7) only — blocks ::1 and link-local fe80::/10.
        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

pub fn valid_tcp_port(port: u16) -> bool {
    (9100..=9109).contains(&port)
}

pub fn tcp_send(p: &TcpPrinter, job: &Job) -> Result<String, String> {
    if job.format == Format::Pdf {
        return Err(format!("{} is a network printer: use ZPL or TSPL, not PDF.", p.name));
    }
    if !valid_tcp_port(p.port) {
        return Err(format!("{}: network printer port must be in 9100-9109.", p.name));
    }
    let addrs: Vec<_> = (p.host.as_str(), p.port)
        .to_socket_addrs()
        .map_err(|e| format!("{}: {e}", p.name))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("{}: host not found", p.name));
    }
    // Re-validate resolved IPs at connect time to defeat DNS rebinding / SSRF.
    let addr = addrs
        .into_iter()
        .find(|a| is_allowed_lan_ip(a.ip()))
        .ok_or_else(|| format!("{}: resolved address is not a private RFC1918 LAN IP", p.name))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(4)).map_err(|e| format!("{} ({addr}) unreachable: {e}", p.name))?;
    s.set_write_timeout(Some(Duration::from_secs(20))).ok();
    for _ in 0..job.copies.max(1) {
        s.write_all(job.data).map_err(|e| format!("{}: {e}", p.name))?;
    }
    s.flush().map_err(|e| e.to_string())?;
    Ok(format!("tcp-{}", job.data.len()))
}

/// Only literal RFC1918 LAN addresses or plain LAN hostnames (e.g. `zebra.local`).
pub fn valid_tcp_host(host: &str) -> bool {
    use std::net::IpAddr;
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return false;
    }
    match host.parse::<IpAddr>() {
        Ok(ip) => is_allowed_lan_ip(ip),
        Err(_) => host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') && !host.starts_with('-') && !host.ends_with('-'),
    }
}
