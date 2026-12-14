//! Start ThermalBridge at login. Installed automatically on first run;
//! `thermal-bridge --uninstall` removes it.

pub fn install() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    imp::install(&exe)
}

pub fn uninstall() -> Result<String, String> {
    imp::uninstall()
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::PathBuf;
    const LABEL: &str = "com.thermallabelmaker.bridge";
    fn plist() -> Result<PathBuf, String> {
        Ok(dirs::home_dir().ok_or("no home dir")?.join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    }
    pub fn install(exe: &std::path::Path) -> Result<String, String> {
        let p = plist()?;
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        let exe = exe.display().to_string().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let body = format!(r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{exe}</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
<key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#);
        std::fs::write(&p, body).map_err(|e| e.to_string())?;
        Ok(format!("Will start at login ({})", p.display()))
    }
    pub fn uninstall() -> Result<String, String> {
        let p = plist()?;
        let _ = std::process::Command::new("launchctl").arg("unload").arg(&p).status();
        let _ = std::fs::remove_file(&p);
        Ok("Removed from login items".into())
    }
}

#[cfg(windows)]
mod imp {
    use std::os::windows::process::CommandExt;
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    pub fn install(exe: &std::path::Path) -> Result<String, String> {
        let ok = std::process::Command::new("reg")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["add", KEY, "/v", "ThermalBridge", "/t", "REG_SZ", "/f", "/d"])
            .arg(format!("\"{}\"", exe.display()))
            .status()
            .map_err(|e| e.to_string())?
            .success();
        if ok { Ok("Will start when you sign in to Windows".into()) } else { Err("reg add failed".into()) }
    }
    pub fn uninstall() -> Result<String, String> {
        let _ = std::process::Command::new("reg")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["delete", KEY, "/v", "ThermalBridge", "/f"])
            .status();
        Ok("Removed from startup".into())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::path::PathBuf;
    fn desktop() -> Result<PathBuf, String> {
        Ok(dirs::config_dir().ok_or("no config dir")?.join("autostart/thermal-bridge.desktop"))
    }
    pub fn install(exe: &std::path::Path) -> Result<String, String> {
        let p = desktop()?;
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&p, format!("[Desktop Entry]\nType=Application\nName=ThermalBridge\nExec=\"{}\"\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n", exe.display())).map_err(|e| e.to_string())?;
        Ok(format!("Will start at login ({})", p.display()))
    }
    pub fn uninstall() -> Result<String, String> {
        let _ = std::fs::remove_file(desktop()?);
        Ok("Removed from autostart".into())
    }
}
