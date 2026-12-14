//! Native "Allow this site to print?" confirmation for pairing.
//! Returns None when no native dialog is available; the caller then opens
//! the local confirm page in the default browser instead.

use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(85);

fn message(origin: &str, code: &str) -> String {
    format!("{origin} wants to print through ThermalBridge.\n\nPairing code: {code}\n\nOnly allow if this code matches the one shown in your browser.")
}

pub async fn ask(origin: String, code: String) -> Option<bool> {
    let fut = tokio::task::spawn_blocking(move || native(&origin, &code));
    match tokio::time::timeout(TIMEOUT, fut).await {
        Ok(Ok(r)) => r,
        _ => Some(false),
    }
}

#[cfg(target_os = "macos")]
fn native(origin: &str, code: &str) -> Option<bool> {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!(
        "display dialog \"{}\" with title \"ThermalBridge\" buttons {{\"Deny\", \"Allow\"}} default button \"Deny\" cancel button \"Deny\" with icon caution giving up after 80",
        esc(&message(origin, code))
    );
    let out = std::process::Command::new("osascript").arg("-e").arg(script).output().ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    // In headless/non-interactive sessions osascript fails without showing a dialog → fall back to browser confirm page.
    if !out.status.success() && !stderr.contains("-128") && stdout.trim().is_empty() {
        return None;
    }
    Some(stdout.contains("button returned:Allow"))
}

#[cfg(windows)]
fn native(origin: &str, code: &str) -> Option<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (text, title) = (w(&message(origin, code)), w("ThermalBridge"));
    let r = unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND) };
    Some(r == IDYES)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn native(origin: &str, code: &str) -> Option<bool> {
    use std::process::Command;
    let msg = message(origin, code);
    if let Ok(s) = Command::new("zenity").args(["--question", "--title=ThermalBridge", "--ok-label=Allow", "--cancel-label=Deny", "--timeout=80"]).arg(format!("--text={msg}")).status() {
        return Some(s.success());
    }
    if let Ok(s) = Command::new("kdialog").args(["--title", "ThermalBridge", "--yesno"]).arg(&msg).status() {
        return Some(s.success());
    }
    None
}

pub fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(windows)]
    let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}
