use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Size-based routing rule, mirrors `RoutingRule` in apps/web/lib/bridge.ts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoutingRule {
    pub id: String,
    pub label: String,
    pub match_width_in: f64,
    pub match_height_in: f64,
    pub tolerance_in: f64,
    pub target_printer_name: String,
    pub protocol: String,
    pub dpi: u32,
    #[serde(default)]
    pub bwr_dots: f64,
    #[serde(default)]
    pub offset_dots: Offset,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Offset {
    pub x: i32,
    pub y: i32,
}

/// A raw-socket (JetDirect / port 9100) printer on the LAN.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TcpPrinter {
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
}
fn default_port() -> u16 {
    9100
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedClient {
    /// SHA-256 of the token, hex. The token itself is never stored.
    pub token_hash: String,
    pub origin: String,
    pub client: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub clients: Vec<PairedClient>,
    #[serde(default)]
    pub rules: Vec<RoutingRule>,
    #[serde(default)]
    pub tcp_printers: Vec<TcpPrinter>,
    /// Extra allowed origins (e.g. a staging site). Edit the file by hand; never set over HTTP.
    #[serde(default)]
    pub extra_origins: Vec<String>,
}

pub fn default_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("ThermalBridge").join("config.json"))
}

pub fn load(path: &Path) -> Config {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Atomic write (tmp + rename), owner-only permissions on Unix.
pub fn save(path: &Path, cfg: &Config) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(cfg)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, path)
}

impl RoutingRule {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() || self.id.len() > 64 {
            return Err("rule id must be 1-64 chars".into());
        }
        if !(0.2..=20.0).contains(&self.match_width_in) || !(0.2..=20.0).contains(&self.match_height_in) {
            return Err(format!("rule {}: size out of range", self.id));
        }
        if !(0.0..=2.0).contains(&self.tolerance_in) {
            return Err(format!("rule {}: tolerance out of range", self.id));
        }
        if !["zpl", "tspl", "pdf_raw"].contains(&self.protocol.as_str()) {
            return Err(format!("rule {}: unknown protocol", self.id));
        }
        if ![203, 300, 600].contains(&self.dpi) {
            return Err(format!("rule {}: dpi must be 203, 300 or 600", self.id));
        }
        Ok(())
    }
}

/// Same matching as the web client: exact orientation first, then rotated.
pub fn match_rule(rules: &[RoutingRule], w: f64, h: f64) -> Option<&RoutingRule> {
    // A rule with no printer picked yet is inactive.
    let fits = |r: &RoutingRule, a: f64, b: f64| !r.target_printer_name.is_empty() && (r.match_width_in - a).abs() <= r.tolerance_in && (r.match_height_in - b).abs() <= r.tolerance_in;
    rules.iter().find(|r| fits(r, w, h)).or_else(|| rules.iter().find(|r| fits(r, h, w)))
}
