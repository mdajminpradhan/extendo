//! Shared application state and display management.
use crate::config::{Config, DeviceMemory, DisplayCfg, DisplayKind, General, Quality, Store};
use crate::native;
use crate::streamer::{self, Ctrl, StreamerHandle};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tracing::{error, info, warn};

pub struct DisplayRt {
    /// Current CGDirectDisplayID (changes every time a virtual display is created).
    pub cg_id: Option<u32>,
    /// Pixel size the virtual display was created with; larger modes need a recreate.
    pub max_px: (u32, u32),
    pub streamer: StreamerHandle,
}

#[derive(Serialize, Clone)]
pub struct ErrorEntry {
    pub ts: u64,
    pub msg: String,
}

pub struct App {
    pub store: Store,
    pub cfg: Mutex<Config>,
    pub displays: Mutex<HashMap<String, DisplayRt>>,
    pub port: AtomicU16,
    pub ips: Mutex<Vec<Ipv4Addr>>,
    pub hostname: Mutex<String>,
    pub errors: Mutex<VecDeque<ErrorEntry>>,
    pub peer_seq: AtomicU64,
    pub qr_cache: Mutex<HashMap<String, String>>,
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn random_id() -> String {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    format!("{:08x}", h.finish() as u32)
}

impl App {
    pub fn new(store: Store) -> Arc<App> {
        let loaded = store.load();
        let app = Arc::new(App {
            store,
            cfg: Mutex::new(loaded.config),
            displays: Mutex::new(HashMap::new()),
            port: AtomicU16::new(0),
            ips: Mutex::new(crate::net::lan_ips()),
            hostname: Mutex::new(native::local_hostname()),
            errors: Mutex::new(VecDeque::new()),
            peer_seq: AtomicU64::new(1),
            qr_cache: Mutex::new(HashMap::new()),
        });
        if let Some(w) = loaded.warning {
            app.report_error(w);
        }
        app
    }

    pub fn report_error(&self, msg: impl Into<String>) {
        let msg = msg.into();
        error!(%msg, "surfaced error");
        let mut e = lock(&self.errors);
        e.push_back(ErrorEntry { ts: now_secs(), msg });
        while e.len() > 20 {
            e.pop_front();
        }
    }

    pub fn save(&self) {
        let cfg = lock(&self.cfg).clone();
        if let Err(e) = self.store.save(&cfg) {
            self.report_error(format!("Could not save config: {e}"));
        }
    }

    pub fn display_cfg(&self, id: &str) -> Option<DisplayCfg> {
        lock(&self.cfg).displays.iter().find(|d| d.id == id).cloned()
    }

    pub fn general(&self) -> General {
        lock(&self.cfg).general.clone()
    }

    pub fn cg_id(&self, id: &str) -> Option<u32> {
        lock(&self.displays).get(id).and_then(|d| d.cg_id)
    }

    pub fn streamer(&self, id: &str) -> Option<StreamerHandle> {
        lock(&self.displays).get(id).map(|d| d.streamer.clone())
    }

    /// Pixel size of what will be captured.
    pub fn pixel_size(&self, cfg: &DisplayCfg) -> (u32, u32) {
        match cfg.kind {
            DisplayKind::Virtual => {
                let s = if cfg.hidpi { 2 } else { 1 };
                (cfg.width * s, cfg.height * s)
            }
            DisplayKind::Physical => native::list_displays()
                .into_iter()
                .find(|d| d.id == cfg.physical_id)
                .map(|d| (d.pixel_width, d.pixel_height))
                .unwrap_or((cfg.width, cfg.height)),
        }
    }

    /// Create the macOS virtual display for a config entry (or resolve the physical one).
    fn materialize(&self, cfg: &DisplayCfg) -> Option<u32> {
        match cfg.kind {
            DisplayKind::Virtual => {
                let id = native::vd_create(&cfg.name, cfg.serial, cfg.width, cfg.height, cfg.refresh, cfg.hidpi);
                if id.is_none() {
                    self.report_error(format!("Could not create virtual display \"{}\"", cfg.name));
                } else {
                    info!(name = %cfg.name, cg = ?id, w = cfg.width, h = cfg.height, "virtual display created");
                }
                id
            }
            DisplayKind::Physical => {
                native::list_displays().iter().any(|d| d.id == cfg.physical_id).then_some(cfg.physical_id)
            }
        }
    }

    fn register(self: &Arc<Self>, cfg: &DisplayCfg, create: bool) {
        let cg_id = if create { self.materialize(cfg) } else { None };
        let s = if cfg.hidpi { 2 } else { 1 };
        let streamer = streamer::spawn(self.clone(), cfg.id.clone());
        lock(&self.displays)
            .insert(cfg.id.clone(), DisplayRt { cg_id, max_px: (cfg.width * s, cfg.height * s), streamer });
    }

    /// Called once at startup.
    pub fn restore(self: &Arc<Self>) {
        let (cfgs, recreate) = {
            let c = lock(&self.cfg);
            (c.displays.clone(), c.general.recreate_on_launch)
        };
        if !native::vd_available() {
            self.report_error("Private CGVirtualDisplay API is unavailable on this macOS; only real displays can be streamed.");
        }
        for d in &cfgs {
            self.register(d, recreate || d.kind == DisplayKind::Physical);
        }
    }

    pub fn create_virtual(self: &Arc<Self>, name: String, width: u32, height: u32, refresh: u32, hidpi: bool) -> Result<String, String> {
        let mut d = {
            let c = lock(&self.cfg);
            DisplayCfg { id: random_id(), name, serial: c.next_serial(), width, height, refresh, hidpi, ..Default::default() }
        };
        d.validate();
        if !native::vd_available() {
            return Err("Virtual displays are not available on this macOS".into());
        }
        self.register(&d, true);
        if self.cg_id(&d.id).is_none() {
            if let Some(rt) = lock(&self.displays).remove(&d.id) {
                let _ = rt.streamer.tx.send(Ctrl::Shutdown);
            }
            return Err("macOS refused to create the virtual display".into());
        }
        let id = d.id.clone();
        lock(&self.cfg).displays.push(d);
        self.save();
        Ok(id)
    }

    pub fn add_physical(self: &Arc<Self>, cg: u32) -> Result<String, String> {
        let od = native::list_displays().into_iter().find(|d| d.id == cg).ok_or("display not found")?;
        if od.is_virtual {
            return Err("that is an Extendo virtual display".into());
        }
        if lock(&self.cfg).displays.iter().any(|d| d.kind == DisplayKind::Physical && d.physical_id == cg) {
            return Err("already added".into());
        }
        let d = DisplayCfg {
            id: random_id(),
            name: if od.builtin { "Built-in Display".into() } else { format!("Display {cg}") },
            kind: DisplayKind::Physical,
            physical_id: cg,
            width: od.width,
            height: od.height,
            refresh: if od.refresh >= 45.0 { 60 } else { 30 },
            hidpi: od.pixel_width > od.width,
            ..Default::default()
        };
        self.register(&d, true);
        let id = d.id.clone();
        lock(&self.cfg).displays.push(d);
        self.save();
        Ok(id)
    }

    pub fn remove(&self, id: &str) {
        if let Some(rt) = lock(&self.displays).remove(id) {
            let _ = rt.streamer.tx.send(Ctrl::Shutdown);
            let virt = self.display_cfg(id).map(|d| d.kind == DisplayKind::Virtual).unwrap_or(false);
            if let (true, Some(cg)) = (virt, rt.cg_id) {
                // Give the streamer a moment to stop capturing before the display vanishes.
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    native::vd_destroy(cg);
                });
            }
        }
        let mut c = lock(&self.cfg);
        c.displays.retain(|d| d.id != id);
        c.devices.retain(|_, m| m.display_id != id);
        drop(c);
        self.save();
    }

    /// Change name/mode of a display. Applies live when possible, recreates otherwise.
    pub fn update_display(&self, id: &str, name: String, width: u32, height: u32, refresh: u32, hidpi: bool) -> Result<(), String> {
        let mut d = self.display_cfg(id).ok_or("unknown display")?;
        let old = d.clone();
        d.name = name;
        d.width = width;
        d.height = height;
        d.refresh = refresh;
        d.hidpi = hidpi;
        d.validate();
        if d.kind == DisplayKind::Virtual && (d.width, d.height, d.refresh, d.hidpi, &d.name) != (old.width, old.height, old.refresh, old.hidpi, &old.name) {
            self.apply_mode(&d, d.name != old.name)?;
        }
        if let Some(c) = lock(&self.cfg).displays.iter_mut().find(|x| x.id == id) {
            *c = d;
        }
        self.save();
        if let Some(s) = self.streamer(id) {
            let _ = s.tx.send(Ctrl::Reconfigure);
        }
        Ok(())
    }

    fn apply_mode(&self, d: &DisplayCfg, force_recreate: bool) -> Result<(), String> {
        let s = if d.hidpi { 2 } else { 1 };
        let need = (d.width * s, d.height * s);
        let (cg, max) = {
            let g = lock(&self.displays);
            let rt = g.get(&d.id).ok_or("unknown display")?;
            (rt.cg_id, rt.max_px)
        };
        if let Some(cg) = cg {
            if !force_recreate && need.0 <= max.0 && need.1 <= max.1 && native::vd_apply(cg, d.width, d.height, d.refresh, d.hidpi) {
                info!(id = %d.id, w = d.width, h = d.height, "display mode applied live");
                return Ok(());
            }
        }
        // Recreate. The serial number stays the same so macOS keeps the arrangement.
        if let Some(s) = self.streamer(&d.id) {
            let _ = s.tx.send(Ctrl::DisplayGone);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        if let Some(cg) = cg {
            native::vd_destroy(cg);
        }
        let new = native::vd_create(&d.name, d.serial, d.width, d.height, d.refresh, d.hidpi);
        let mut g = lock(&self.displays);
        if let Some(rt) = g.get_mut(&d.id) {
            rt.cg_id = new;
            rt.max_px = need;
        }
        drop(g);
        match new {
            Some(_) => {
                info!(id = %d.id, "virtual display recreated");
                Ok(())
            }
            None => Err("macOS refused to create the display with that mode".into()),
        }
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) {
        if let Some(c) = lock(&self.cfg).displays.iter_mut().find(|x| x.id == id) {
            c.enabled = enabled;
        }
        self.save();
        if let Some(s) = self.streamer(id) {
            let _ = s.tx.send(Ctrl::Reconfigure);
        }
    }

    pub fn set_quality(&self, id: &str, q: Quality) {
        if let Some(c) = lock(&self.cfg).displays.iter_mut().find(|x| x.id == id) {
            c.quality = q;
            c.validate();
        }
        self.save();
        if let Some(s) = self.streamer(id) {
            let _ = s.tx.send(Ctrl::Reconfigure);
        }
    }

    pub fn set_general(&self, g: General) {
        let prev = self.general();
        if g.launch_at_login != prev.launch_at_login && !native::login_item_set(g.launch_at_login) {
            self.report_error("Could not change the login item (macOS may require approval in System Settings → General → Login Items)");
        }
        lock(&self.cfg).general = g;
        self.save();
    }

    /// Resize a virtual display to a viewer's screen and remember it for that device.
    pub fn match_device(&self, display_id: &str, device_key: &str, label: &str, w: u32, h: u32) -> Result<(), String> {
        let d = self.display_cfg(display_id).ok_or("unknown display")?;
        if d.kind != DisplayKind::Virtual {
            return Err("only virtual displays can be resized".into());
        }
        self.update_display(display_id, d.name.clone(), w, h, d.refresh, true)?;
        let d = self.display_cfg(display_id).ok_or("unknown display")?;
        lock(&self.cfg).devices.insert(
            device_key.to_string(),
            DeviceMemory { display_id: display_id.to_string(), width: d.width, height: d.height, hidpi: true, label: label.to_string() },
        );
        self.save();
        info!(display = display_id, device = device_key, w = d.width, h = d.height, "matched display to device");
        Ok(())
    }

    pub fn remembered(&self, device_key: &str) -> Option<DeviceMemory> {
        lock(&self.cfg).devices.get(device_key).cloned()
    }

    pub fn shutdown(&self) {
        for (_, rt) in lock(&self.displays).iter() {
            let _ = rt.streamer.tx.send(Ctrl::Shutdown);
        }
        native::vd_destroy_all();
        info!("shutdown complete");
    }

    pub fn refresh_network(&self) -> bool {
        let ips = crate::net::lan_ips();
        let mut cur = lock(&self.ips);
        if *cur != ips {
            warn!(?ips, "LAN addresses changed");
            *cur = ips;
            *lock(&self.hostname) = native::local_hostname();
            return true;
        }
        false
    }

    pub fn qr_svg(&self, url: &str) -> String {
        let mut cache = lock(&self.qr_cache);
        if let Some(s) = cache.get(url) {
            return s.clone();
        }
        let svg = qrcode::QrCode::new(url.as_bytes())
            .map(|c| c.render::<qrcode::render::svg::Color>().min_dimensions(160, 160).quiet_zone(true).build())
            .unwrap_or_default();
        cache.insert(url.to_string(), svg.clone());
        svg
    }

    pub fn next_peer_id(&self) -> u64 {
        self.peer_seq.fetch_add(1, Ordering::Relaxed)
    }
}

pub fn viewer_urls(app: &App, id: &str) -> Vec<String> {
    let port = app.port.load(Ordering::Relaxed);
    let mut out: Vec<String> = lock(&app.ips).iter().map(|ip| format!("http://{ip}:{port}/d/{id}")).collect();
    let host = lock(&app.hostname).clone();
    if !host.is_empty() {
        out.push(format!("http://{host}:{port}/d/{id}"));
    }
    out
}
