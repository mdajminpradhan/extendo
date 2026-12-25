//! Versioned JSON config with migrations, validation and corrupt-file fallback.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub general: General,
    pub displays: Vec<DisplayCfg>,
    /// Remembered "Match this device" choices, keyed by the viewer's device key.
    pub devices: BTreeMap<String, DeviceMemory>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct General {
    pub port: u16,
    pub recreate_on_launch: bool,
    pub launch_at_login: bool,
    pub auto_match_known_devices: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DisplayKind {
    Virtual,
    Physical,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct DisplayCfg {
    pub id: String,
    /// Short number used in the viewer's address (http://<ip>:8737/2). Stays the same for good.
    pub slot: u32,
    pub name: String,
    pub kind: DisplayKind,
    /// CGDirectDisplayID for physical displays (not stable across reboots, best effort).
    pub physical_id: u32,
    /// Serial number given to the virtual display so macOS remembers its arrangement.
    pub serial: u32,
    /// Logical ("looks like") size in points.
    pub width: u32,
    pub height: u32,
    pub refresh: u32,
    pub hidpi: bool,
    /// Streaming allowed (start/stop toggle).
    pub enabled: bool,
    pub quality: Quality,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Preset {
    LowNetwork,
    Balanced,
    Smooth,
    Custom,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Degradation {
    /// Keep framerate, drop resolution under pressure.
    MaintainFramerate,
    /// Keep resolution, drop framerate under pressure.
    MaintainResolution,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Quality {
    pub preset: Preset,
    /// Custom: fraction of the display's pixel size (0.25..=1.0).
    pub scale: f32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// 0 = keyframes only on request (PLI/FIR).
    pub keyframe_interval_s: u32,
    pub degradation: Degradation,
    pub adaptive: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct DeviceMemory {
    pub display_id: String,
    pub width: u32,
    pub height: u32,
    pub hidpi: bool,
    pub label: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: VERSION,
            general: General::default(),
            displays: vec![],
            devices: BTreeMap::new(),
        }
    }
}

impl Default for General {
    fn default() -> Self {
        General { port: 8737, recreate_on_launch: true, launch_at_login: false, auto_match_known_devices: true }
    }
}

impl Default for DisplayCfg {
    fn default() -> Self {
        DisplayCfg {
            id: String::new(),
            slot: 0,
            name: "Extendo Display".into(),
            kind: DisplayKind::Virtual,
            physical_id: 0,
            serial: 1,
            width: 1800,
            height: 1200,
            refresh: 60,
            hidpi: true,
            enabled: true,
            quality: Quality::default(),
        }
    }
}

impl Default for Quality {
    fn default() -> Self {
        Quality {
            preset: Preset::Balanced,
            scale: 1.0,
            fps: 30,
            bitrate_kbps: 5000,
            keyframe_interval_s: 0,
            degradation: Degradation::MaintainFramerate,
            adaptive: true,
        }
    }
}

impl Default for DeviceMemory {
    fn default() -> Self {
        DeviceMemory { display_id: String::new(), width: 0, height: 0, hidpi: true, label: String::new() }
    }
}

/// Resolved encoder targets for a quality setting.
pub struct Target {
    /// Long side cap in pixels (None = native pixel size times `scale`).
    pub long_side: Option<u32>,
    pub scale: f32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

impl Quality {
    pub fn target(&self) -> Target {
        match self.preset {
            Preset::LowNetwork => Target { long_side: Some(1280), scale: 1.0, fps: 30, bitrate_kbps: 2000 },
            Preset::Balanced => Target { long_side: Some(1920), scale: 1.0, fps: 30, bitrate_kbps: 5000 },
            Preset::Smooth => Target { long_side: Some(1920), scale: 1.0, fps: 60, bitrate_kbps: 8000 },
            Preset::Custom => {
                Target { long_side: None, scale: self.scale, fps: self.fps, bitrate_kbps: self.bitrate_kbps }
            }
        }
    }
}

impl DisplayCfg {
    pub fn validate(&mut self) {
        self.width = self.width.clamp(640, 3840) & !1;
        self.height = self.height.clamp(480, 2400) & !1;
        if self.refresh != 30 && self.refresh != 60 {
            self.refresh = 60;
        }
        if self.name.trim().is_empty() {
            self.name = "Extendo Display".into();
        }
        self.name = self.name.trim().chars().take(64).collect();
        let q = &mut self.quality;
        q.scale = if q.scale.is_finite() { q.scale.clamp(0.25, 1.0) } else { 1.0 };
        q.fps = q.fps.clamp(15, 60);
        q.bitrate_kbps = q.bitrate_kbps.clamp(1000, 20000);
        q.keyframe_interval_s = q.keyframe_interval_s.min(60);
    }
}

impl Config {
    fn validate(&mut self) -> Result<(), String> {
        if self.general.port < 1024 {
            self.general.port = General::default().port;
        }
        let mut seen = std::collections::HashSet::new();
        let mut slots = std::collections::HashSet::new();
        for d in &mut self.displays {
            if !slots.insert(d.slot) {
                d.slot = 0; // assigned below
            }
            if d.id.is_empty() || !d.id.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err(format!("invalid display id {:?}", d.id));
            }
            if !seen.insert(d.id.clone()) {
                return Err(format!("duplicate display id {}", d.id));
            }
            d.validate();
        }
        for i in 0..self.displays.len() {
            if self.displays[i].slot == 0 {
                self.displays[i].slot = self.next_slot();
            }
        }
        let ids: std::collections::HashSet<_> = self.displays.iter().map(|d| d.id.clone()).collect();
        self.devices.retain(|_, m| ids.contains(&m.display_id));
        Ok(())
    }

    /// Lowest free display number.
    pub fn next_slot(&self) -> u32 {
        (1..).find(|n| self.displays.iter().all(|d| d.slot != *n)).unwrap_or(1)
    }

    /// Find a display by what stands in the viewer's address: its number, its id (older links),
    /// or nothing when there is only one display.
    pub fn resolve(&self, key: &str) -> Option<&DisplayCfg> {
        if key.is_empty() {
            return if self.displays.len() == 1 { self.displays.first() } else { None };
        }
        let by_id = self.displays.iter().find(|d| d.id == key);
        by_id.or_else(|| key.parse().ok().and_then(|n: u32| self.displays.iter().find(|d| d.slot == n)))
    }

    pub fn next_serial(&self) -> u32 {
        self.displays.iter().map(|d| d.serial).max().unwrap_or(0) + 1
    }
}

/// Migrations: each step takes the JSON of version N and returns version N+1.
fn migrate(mut v: Value) -> Result<Value, String> {
    let mut ver = v.get("version").and_then(Value::as_u64).unwrap_or(0) as u32;
    if ver > VERSION {
        return Err(format!("config version {ver} is newer than supported {VERSION}"));
    }
    while ver < VERSION {
        match ver {
            // v0 (unversioned) -> v1: only the version field was added.
            0 => {}
            _ => unreachable!(),
        }
        ver += 1;
        v["version"] = Value::from(ver);
    }
    Ok(v)
}

pub struct Store {
    pub path: PathBuf,
}

pub struct LoadResult {
    pub config: Config,
    pub warning: Option<String>,
}

impl Store {
    pub fn new(dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(dir);
        Store { path: dir.join("config.json") }
    }

    pub fn load(&self) -> LoadResult {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(s) => s,
            Err(_) => return LoadResult { config: Config::default(), warning: None },
        };
        let parsed = serde_json::from_str::<Value>(&raw)
            .map_err(|e| e.to_string())
            .and_then(migrate)
            .and_then(|v| serde_json::from_value::<Config>(v).map_err(|e| e.to_string()))
            .and_then(|mut c| c.validate().map(|_| c));
        match parsed {
            Ok(config) => LoadResult { config, warning: None },
            Err(e) => {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let backup = self.path.with_file_name(format!("config.corrupt-{ts}.json"));
                let _ = std::fs::rename(&self.path, &backup);
                LoadResult {
                    config: Config::default(),
                    warning: Some(format!("Config was invalid ({e}); reset to defaults. Old file: {}", backup.display())),
                }
            }
        }
    }

    /// Atomic write: temp file + rename.
    pub fn save(&self, cfg: &Config) -> std::io::Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(cfg)?)?;
        std::fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_falls_back() {
        let dir = std::env::temp_dir().join(format!("extendo-test-{}", std::process::id()));
        let s = Store::new(&dir);
        std::fs::write(&s.path, "{not json").unwrap();
        let r = s.load();
        assert!(r.warning.is_some());
        assert_eq!(r.config, Config::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn migrates_unversioned_and_clamps() {
        let v = serde_json::json!({"displays":[{"id":"a1","width":99999,"refresh":45,"quality":{"fps":500}}]});
        let mut c: Config = serde_json::from_value(migrate(v).unwrap()).unwrap();
        c.validate().unwrap();
        assert_eq!(c.version, VERSION);
        assert_eq!(c.displays[0].width, 3840);
        assert_eq!(c.displays[0].refresh, 60);
        assert_eq!(c.displays[0].quality.fps, 60);
    }

    #[test]
    fn long_names_in_any_script_are_cut_safely() {
        let mut d = DisplayCfg { name: "मेरा मॉनिटर ".repeat(20), ..Default::default() };
        d.validate();
        assert_eq!(d.name.chars().count(), 64);
    }

    #[test]
    fn slots_are_assigned_kept_and_resolved() {
        let v = serde_json::json!({"displays":[{"id":"aa","slot":2},{"id":"bb"},{"id":"cc","slot":2},{"id":"12345678"}]});
        let mut c: Config = serde_json::from_value(migrate(v).unwrap()).unwrap();
        c.validate().unwrap();
        assert_eq!(c.displays.iter().map(|d| d.slot).collect::<Vec<_>>(), [2, 1, 3, 4]);
        assert_eq!(c.resolve("1").unwrap().id, "bb");
        assert_eq!(c.resolve("aa").unwrap().slot, 2);
        assert_eq!(c.resolve("12345678").unwrap().slot, 4);
        assert!(c.resolve("").is_none() && c.resolve("9").is_none() && c.resolve("../x").is_none());
        c.displays.truncate(1);
        assert_eq!(c.resolve("").unwrap().id, "aa");
    }

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("extendo-rt-{}", std::process::id()));
        let s = Store::new(&dir);
        let mut c = Config::default();
        c.displays.push(DisplayCfg { id: "abc".into(), slot: 1, ..Default::default() });
        s.save(&c).unwrap();
        assert_eq!(s.load().config, c);
        let _ = std::fs::remove_dir_all(dir);
    }
}
