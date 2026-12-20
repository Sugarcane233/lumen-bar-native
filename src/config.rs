// Persistent configuration: %APPDATA%\LumenBar\config.json with atomic replace + backup.
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

pub const DEFAULT_PINNED: &[&str] = &["weixin", "lumen", "rustyfiles", "deepseek harness"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub pinned: Vec<String>,
    pub show_wifi: bool,
    pub show_volume: bool,
    pub show_battery: bool,
    pub show_date: bool,
    pub show_front_app: bool,
    pub show_more: bool,
    pub show_island: bool,
    pub reserve_space: bool,
    pub autostart: bool,
    pub frost: f32,
    pub tint: f32,
    pub refraction: f32,
    pub saturation: f32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            pinned: DEFAULT_PINNED.iter().map(|s| s.to_string()).collect(),
            show_wifi: true,
            show_volume: true,
            show_battery: true,
            show_date: true,
            show_front_app: true,
            show_more: true,
            show_island: true,
            reserve_space: true,
            autostart: false,
            frost: 24.0,
            tint: 34.0,
            refraction: 88.0,
            saturation: 68.0,
        }
    }
}

impl Config {
    pub fn sanitize(mut self) -> Self {
        let mut seen = std::collections::HashSet::new();
        self.pinned = self
            .pinned
            .into_iter()
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty() && p.len() <= 80 && seen.insert(p.clone()))
            .take(24)
            .collect();
        let clamp = |v: f32, d: f32| if v.is_finite() { v.clamp(0.0, 100.0) } else { d };
        self.frost = clamp(self.frost, 24.0);
        self.tint = clamp(self.tint, 34.0);
        self.refraction = clamp(self.refraction, 88.0);
        self.saturation = clamp(self.saturation, 68.0);
        self
    }

    pub fn look(&self) -> rf_glass::LookParams {
        rf_glass::LookParams {
            frost: self.frost,
            tint: self.tint,
            refraction: self.refraction,
            saturation: self.saturation,
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    base.join("LumenBar")
}

pub fn log_line(msg: impl AsRef<str>) {
    let path = std::env::temp_dir().join("lumen-bar-native.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", msg.as_ref());
    }
}

fn migrate_legacy_pinned() -> Option<Vec<String>> {
    let p = data_dir().join("native-pinned.txt");
    let raw = fs::read_to_string(p).ok()?;
    let v: Vec<String> = raw
        .lines()
        .map(|l| l.trim().to_lowercase())
        .filter(|l| !l.is_empty())
        .collect();
    if v.is_empty() { None } else { Some(v) }
}

pub fn load() -> Config {
    let dir = data_dir();
    let path = dir.join("config.json");
    match fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<Config>(&raw) {
            Ok(mut c) => {
                c = c.sanitize();
                // The original tuned tuple was a milky, low-refraction wash. Move untouched
                // configs to the new clear floating-glass defaults; keep deliberate tweaks.
                if (c.frost, c.tint, c.refraction, c.saturation) == (55.0, 50.0, 55.0, 26.0) {
                    let d = Config::default();
                    c.frost = d.frost;
                    c.tint = d.tint;
                    c.refraction = d.refraction;
                    c.saturation = d.saturation;
                    log_line("config: upgraded legacy glass look to floating-glass defaults");
                }
                c.autostart = autostart_enabled();
                return c;
            }
            Err(err) => log_line(format!("config.json invalid ({err}); trying backup")),
        },
        Err(_) => {}
    }
    let bak = dir.join("config.json.bak");
    if let Ok(raw) = fs::read_to_string(&bak) {
        if let Ok(mut c) = serde_json::from_str::<Config>(&raw) {
            c = c.sanitize();
            c.autostart = autostart_enabled();
            log_line("config restored from backup");
            return c;
        }
    }
    let mut cfg = Config::default();
    if let Some(pinned) = migrate_legacy_pinned() {
        cfg.pinned = pinned;
        log_line("migrated pinned list from native-pinned.txt");
    }
    cfg.autostart = autostart_enabled();
    cfg.sanitize()
}

/// Write <file>.tmp, sync, keep previous file as .bak, then atomically replace.
pub fn save(cfg: &Config) -> Result<(), String> {
    let dir = data_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("config.json");
    let tmp = dir.join("config.json.tmp");
    let body = serde_json::to_vec_pretty(cfg).map_err(|e| e.to_string())?;
    {
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&body).map_err(|e| e.to_string())?;
        let _ = f.sync_all();
    }
    if path.exists() {
        let _ = fs::copy(&path, dir.join("config.json.bak"));
    }
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(())
}

// ── autostart (HKCU Run) ───────────────────────────────────────────────────────
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "LumenBarNative";

pub fn set_autostart(enabled: bool, exe: &str) -> Result<(), String> {
    use winreg::enums::*;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(RUN_KEY).map_err(|e| e.to_string())?;
    if enabled {
        let cmd = format!("\"{}\"", exe);
        key.set_value(RUN_NAME, &cmd).map_err(|e| e.to_string())
    } else {
        match key.delete_value(RUN_NAME) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

pub fn autostart_enabled() -> bool {
    use winreg::enums::*;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    hkcu.open_subkey(RUN_KEY)
        .ok()
        .and_then(|k| k.get_value::<String, _>(RUN_NAME).ok())
        .is_some()
}
