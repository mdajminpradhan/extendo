import { invoke } from "@tauri-apps/api/core";
import { startSpace } from "./space";

type Preset = "lowNetwork" | "balanced" | "smooth" | "custom";
interface Quality {
  preset: Preset; scale: number; fps: number; bitrateKbps: number; keyframeIntervalS: number;
  degradation: "maintainFramerate" | "maintainResolution"; adaptive: boolean;
}
interface DisplayCfg {
  id: string; name: string; kind: "virtual" | "physical"; physicalId: number; serial: number;
  width: number; height: number; refresh: number; hidpi: boolean; enabled: boolean; quality: Quality;
}
interface Viewer {
  peer: number; label: string; deviceKey: string; screen: { w: number; h: number; dpr: number };
  rttMs: number | null; loss: number | null; bweKbps: number | null; stats: Record<string, unknown> | null;
  matchSize: [number, number] | null;
}
interface Status {
  streaming: boolean; error: string | null; width: number; height: number; fps: number; bitrateKbps: number;
  highProfile: boolean; measuredFps: number; measuredKbps: number; encodeMs: number;
  qualityLimitationReason: string; viewers: Viewer[];
}
interface DisplayState {
  config: DisplayCfg; cgId: number | null; online: boolean; asleep: boolean; urls: string[]; qr: string; status: Status | null;
}
interface General { port: number; recreateOnLaunch: boolean; launchAtLogin: boolean; autoMatchKnownDevices: boolean }
interface AppStateT {
  permission: boolean; vdAvailable: boolean; hostname: string; ips: string[]; port: number; general: General;
  loginItem: number; errors: { ts: number; msg: string }[]; displays: DisplayState[];
  physical: { id: number; name?: string; width: number; height: number; builtin: boolean }[]; logDir: string | null;
  platform: string; version: string; driverProblem: string | null;
}

const PRESETS: { label: string; w: number; h: number }[] = [
  { label: "Surface Go 3:2 (1800×1200)", w: 1800, h: 1200 },
  { label: "Surface Go native 3:2 (1920×1280)", w: 1920, h: 1280 },
  { label: "16:9 1920×1080", w: 1920, h: 1080 },
  { label: "16:9 1366×768 (small laptop)", w: 1366, h: 768 },
  { label: "16:9 1280×720", w: 1280, h: 720 },
  { label: "16:9 2560×1440", w: 2560, h: 1440 },
  { label: "16:9 3840×2160 (4K)", w: 3840, h: 2160 },
  { label: "16:10 1920×1200", w: 1920, h: 1200 },
  { label: "16:10 2560×1600", w: 2560, h: 1600 },
  { label: "iPad 4:3 (1366×1024)", w: 1366, h: 1024 },
  { label: "iPad Air (1180×820)", w: 1180, h: 820 },
];

const $ = <T extends HTMLElement>(sel: string, root: ParentNode = document) => root.querySelector(sel) as T;
const esc = (s: unknown) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);

let state: AppStateT | null = null;
const isMac = () => state?.platform === "macos";
const computer = () => (isMac() ? "Mac" : state?.platform === "windows" ? "PC" : "computer");
const cardKeys = new Map<string, string>();
let showSettings = false;

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T | undefined> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    flash(String(e));
    return undefined;
  }
}

function flash(text: string, info = false) {
  const b = $("#banner");
  const d = document.createElement("div");
  if (info) d.className = "info";
  d.innerHTML = `<span>${esc(text)}</span><button class="ghost">✕</button>`;
  d.querySelector("button")!.onclick = () => d.remove();
  b.prepend(d);
  setTimeout(() => d.remove(), 10000);
}

// Sample data for previewing the UI in a plain browser (vite dev/preview with ?demo).
const DEMO = !("__TAURI_INTERNALS__" in window) && location.search.includes("demo");
function demoState(): AppStateT {
  const q: Quality = { preset: "balanced", scale: 1, fps: 30, bitrateKbps: 5000, keyframeIntervalS: 0, degradation: "maintainFramerate", adaptive: true };
  return {
    permission: true, vdAvailable: !location.search.includes("nodriver"), platform: "windows", version: "0.2.0", driverProblem: null, hostname: "mac.local", ips: ["192.168.0.102"], port: 8737,
    general: { port: 8737, recreateOnLaunch: true, launchAtLogin: false, autoMatchKnownDevices: true }, loginItem: 0, errors: [],
    physical: [{ id: 1, width: 1440, height: 900, builtin: true }], logDir: null,
    displays: [{
      config: { id: "surface1", name: "Surface Go", kind: "virtual", physicalId: 0, serial: 1, width: 1800, height: 1200, refresh: 60, hidpi: true, enabled: true, quality: q },
      cgId: 5, online: true, asleep: false, urls: ["http://192.168.0.102:8737", "http://my-pc.local:8737"],
      qr: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#fff"/><path d="M1 1h3v3H1zM6 1h3v3H6zM1 6h3v3H1zM6 6h1v1H6zM8 8h1v1H8z"/></svg>`,
      status: { streaming: true, error: null, width: 1920, height: 1280, fps: 30, bitrateKbps: 5000, highProfile: true, measuredFps: 29.8, measuredKbps: 3100, encodeMs: 2.4, qualityLimitationReason: "none",
        viewers: [{ peer: 1, label: "Linux Chromium 1920×1280", deviceKey: "x", screen: { w: 1280, h: 853, dpr: 1.5 }, rttMs: 6, loss: 0.002, bweKbps: 9400,
          stats: { fps: 30, resolution: "1920×1280", framesDropped: 0, decodeMs: 3.1, decoder: "ExternalDecoder (VaapiVideoDecoder)" }, matchSize: [1280, 852] }] },
    }],
  };
}

async function refresh() {
  const s = DEMO ? demoState() : await invoke<AppStateT>("get_state").catch(() => null);
  if (!s) return;
  state = s;
  render();
}

function render() {
  if (!state) return;
  const s = state;
  $("#net").innerHTML = s.ips.length
    ? `<span class="dot"></span><b>${s.ips[0]}:${s.port}</b>`
    : `<span style="color:var(--err)">No LAN connection</span>`;
  $("#perm").hidden = s.permission;
  renderDriver(s);
  renderErrors(s);
  renderSettings(s);
  renderDisplays(s);
  renderAdd(s);
}

let installing = false;

/** Windows needs a driver for virtual displays; offer to install it when it isn't there. */
function renderDriver(s: AppStateT) {
  const el = $("#driver");
  el.hidden = s.vdAvailable || s.platform !== "windows";
  if (el.hidden) return;
  const key = JSON.stringify([s.driverProblem, installing]);
  if (el.dataset.key === key) return;
  el.dataset.key = key;
  el.innerHTML = `<div class="card-head"><div class="title"><h3>${s.driverProblem ? "Only real screens can be shared" : "Install the display driver"}</h3>
    <span class="sub">${esc(s.driverProblem ?? "Extendo needs it to create extra monitors. Windows will ask for your permission.")}</span></div>
    ${s.driverProblem ? "" : `<button class="primary" ${installing ? "disabled" : ""}>${installing ? "Installing…" : "Install driver"}</button>`}</div>`;
  const b = el.querySelector("button");
  if (b) b.onclick = async () => {
    installing = true;
    render();
    await call("install_driver");
    installing = false;
    refresh();
  };
}

function renderErrors(s: AppStateT) {
  const key = JSON.stringify(s.errors);
  const b = $("#banner");
  if (b.dataset.key === key) return;
  b.dataset.key = key;
  b.querySelectorAll(".persist").forEach((e) => e.remove());
  if (s.errors.length) {
    const d = document.createElement("div");
    d.className = "persist";
    d.innerHTML = `<span>${s.errors.slice(-5).map((e) => esc(e.msg)).join("\n")}</span><button class="ghost">Clear</button>`;
    d.querySelector("button")!.onclick = () => call("clear_errors").then(refresh);
    b.append(d);
  }
}

function renderSettings(s: AppStateT) {
  const el = $("#settings");
  el.hidden = !showSettings;
  const key = JSON.stringify([s.general, s.loginItem, showSettings]);
  if (el.dataset.key === key) return;
  el.dataset.key = key;
  const g = s.general;
  el.innerHTML = `
    <div class="card-head"><div class="title"><h3>Settings</h3></div></div>
    <div class="list">
      <label class="item"><span>Launch at login${s.loginItem === 2 ? ` <em class="hint">needs approval in Login Items</em>` : ""}</span><input id="gLogin" type="checkbox" class="switch" ${g.launchAtLogin ? "checked" : ""}></label>
      <label class="item"><span>Recreate displays on launch</span><input id="gRecreate" type="checkbox" class="switch" ${g.recreateOnLaunch ? "checked" : ""}></label>
      <label class="item"><span>Remember “Match this device”</span><input id="gAuto" type="checkbox" class="switch" ${g.autoMatchKnownDevices ? "checked" : ""}></label>
      <label class="item"><span>Port <em class="hint">after restart</em></span><input id="gPort" type="number" min="1024" max="65535" value="${g.port}"></label>
      <div class="item"><span>Logs</span><button id="gLogs" class="small">Open folder</button></div>
      <div class="item"><span>Version</span><span class="muted">${esc(s.version)}</span></div>
    </div>`;
  const save = () =>
    call("set_general", {
      general: {
        port: Number($<HTMLInputElement>("#gPort").value) || 8737,
        recreateOnLaunch: $<HTMLInputElement>("#gRecreate").checked,
        launchAtLogin: $<HTMLInputElement>("#gLogin").checked,
        autoMatchKnownDevices: $<HTMLInputElement>("#gAuto").checked,
      },
    }).then(refresh);
  el.querySelectorAll("input").forEach((i) => (i.onchange = save));
  $("#gLogs").onclick = () => call("open_logs");
}

function presetOptions(w: number, h: number) {
  const match = PRESETS.find((p) => p.w === w && p.h === h);
  return `<option value="">Custom size</option>` +
    PRESETS.map((p, i) => `<option value="${i}" ${match === p ? "selected" : ""}>${p.label}</option>`).join("");
}

function renderDisplays(s: AppStateT) {
  const root = $("#displays");
  const ids = new Set(s.displays.map((d) => d.config.id));
  for (const el of Array.from(root.children) as HTMLElement[]) {
    if (el.dataset.id && !ids.has(el.dataset.id)) { el.remove(); cardKeys.delete(el.dataset.id); }
  }
  if (!s.displays.length) {
    root.innerHTML = `<div class="card empty"><b>No displays yet</b>Add one below — your ${computer()} treats it like a real monitor.</div>`;
    return;
  }
  root.querySelector(".empty")?.remove();
  for (const d of s.displays) {
    let card = root.querySelector<HTMLElement>(`[data-id="${d.config.id}"]`);
    const key = JSON.stringify(d.config);
    if (!card) {
      card = document.createElement("div");
      card.dataset.id = d.config.id;
      card.className = "card";
      root.append(card);
    }
    if (cardKeys.get(d.config.id) !== key) {
      cardKeys.set(d.config.id, key);
      buildCard(card, d);
    }
    updateLive(card, d);
  }
}

const activeTab = new Map<string, string>();
const PRESET_INFO: Record<Preset, [string, string]> = {
  lowNetwork: ["Low", "720p · 30 fps · 2 Mbps"],
  balanced: ["Balanced", "1080p · 30 fps · 5 Mbps"],
  smooth: ["Smooth", "1080p · 60 fps · 8 Mbps"],
  custom: ["Custom", "your own limits"],
};

function tabs(names: [string, string][], active: string) {
  return `<nav class="tabs">${names.map(([id, label]) =>
    `<button data-tab="${id}" class="${id === active ? "active" : ""}">${label}</button>`).join("")}</nav>`;
}

function buildCard(card: HTMLElement, d: DisplayState) {
  const c = d.config, q = c.quality, virt = c.kind === "virtual";
  const tab = activeTab.get(c.id) ?? "connect";
  const spec = `${c.width}×${c.height}${c.hidpi && isMac() ? " · HiDPI" : ""} · ${c.refresh} Hz`;
  card.innerHTML = `
    <div class="card-head">
      <div class="title"><h3>${esc(c.name)}</h3><span class="sub">${virt ? "Virtual" : "Real display"} · ${spec}</span></div>
      <span class="pill" data-live="pill"></span>
      <button data-act="toggle" class="${c.enabled ? "" : "primary"}">${c.enabled ? "Pause" : "Start"}</button>
    </div>
    <div data-live="problem"></div>
    <div data-live="match"></div>
    ${tabs([["connect", "Connect"], ["display", "Display"], ["quality", "Quality"], ["stats", "Stats"]], tab)}

    <div class="pane" data-pane="connect">
      <div class="connect">
        <div class="qr" data-live="qr"></div>
        <div class="urls" data-live="urls"></div>
      </div>
    </div>

    <div class="pane" data-pane="display">
      ${virt ? `
      <div class="form">
        <label class="field"><span>Name</span><input data-f="name" value="${esc(c.name)}"></label>
        <label class="field"><span>Size</span><select data-f="preset">${presetOptions(c.width, c.height)}</select></label>
        <div class="field"><span></span><div class="row">
          <input data-f="width" type="number" value="${c.width}"> × <input data-f="height" type="number" value="${c.height}">
          <select data-f="refresh"><option value="30" ${c.refresh === 30 ? "selected" : ""}>30 Hz</option><option value="60" ${c.refresh === 60 ? "selected" : ""}>60 Hz</option></select>
          <label ${isMac() ? "" : "hidden"}><input data-f="hidpi" type="checkbox" class="switch" ${c.hidpi ? "checked" : ""}> HiDPI</label>
          <button data-act="apply" class="primary">Apply</button>
        </div></div>
      </div>` : `<p class="muted">This is a physical display; its size is set in the ${isMac() ? "macOS" : "Windows"} display settings.</p>`}
      <div class="actions">
        <button data-act="remove" class="danger small">Remove display</button>
      </div>
    </div>

    <div class="pane" data-pane="quality">
      <div class="seg" data-q="preset" data-value="${q.preset}">
        ${(Object.keys(PRESET_INFO) as Preset[]).map((p) =>
          `<button data-preset="${p}" class="${p === q.preset ? "active" : ""}"><b>${PRESET_INFO[p][0]}</b><small>${PRESET_INFO[p][1]}</small></button>`).join("")}
      </div>
      <div class="custom" ${q.preset === "custom" ? "" : "hidden"}>
        <label class="slider"><span>Scale</span><input data-q="scale" type="range" min="25" max="100" step="5" value="${Math.round(q.scale * 100)}"><b data-v="scale">${Math.round(q.scale * 100)}%</b></label>
        <label class="slider"><span>FPS</span><input data-q="fps" type="range" min="15" max="60" step="1" value="${q.fps}"><b data-v="fps">${q.fps}</b></label>
        <label class="slider"><span>Bitrate</span><input data-q="bitrate" type="range" min="1" max="20" step="0.5" value="${q.bitrateKbps / 1000}"><b data-v="bitrate">${q.bitrateKbps / 1000} Mbps</b></label>
        <label class="slider"><span>Keyframe</span><input data-q="kf" type="range" min="0" max="10" step="1" value="${q.keyframeIntervalS}"><b data-v="kf">${q.keyframeIntervalS ? q.keyframeIntervalS + " s" : "on demand"}</b></label>
      </div>
      <div class="list">
        <label class="item"><span>Adaptive <em class="hint">adjusts to WiFi conditions</em></span><input data-q="adaptive" type="checkbox" class="switch" ${q.adaptive ? "checked" : ""}></label>
        <label class="item" ${q.adaptive ? "" : "hidden"}><span>When the network struggles, keep</span>
          <select data-q="degradation">
            <option value="maintainFramerate" ${q.degradation === "maintainFramerate" ? "selected" : ""}>Smooth motion</option>
            <option value="maintainResolution" ${q.degradation === "maintainResolution" ? "selected" : ""}>Sharp image</option>
          </select></label>
      </div>
    </div>

    <div class="pane" data-pane="stats">
      <div class="stats" data-live="stats"></div>
      <div data-live="viewers"></div>
    </div>`;

  const showTab = (t: string) => {
    activeTab.set(c.id, t);
    card.querySelectorAll<HTMLElement>("[data-tab]").forEach((b) => b.classList.toggle("active", b.dataset.tab === t));
    card.querySelectorAll<HTMLElement>("[data-pane]").forEach((p) => (p.hidden = p.dataset.pane !== t));
  };
  card.querySelectorAll<HTMLButtonElement>("[data-tab]").forEach((b) => (b.onclick = () => { showTab(b.dataset.tab!); render(); }));
  showTab(tab);

  const f = <T extends HTMLElement>(n: string) => card.querySelector<T>(`[data-f="${n}"]`)!;
  const qf = <T extends HTMLElement>(n: string) => card.querySelector<T>(`[data-q="${n}"]`)!;

  card.querySelector<HTMLButtonElement>('[data-act="toggle"]')!.onclick = () =>
    call("set_enabled", { id: c.id, enabled: !c.enabled }).then(refresh);
  const rm = card.querySelector<HTMLButtonElement>('[data-act="remove"]')!;
  rm.onclick = () => {
    if (rm.dataset.armed) { call("remove_display", { id: c.id }).then(refresh); return; }
    rm.dataset.armed = "1";
    rm.textContent = "Click again to remove";
    setTimeout(() => { delete rm.dataset.armed; rm.textContent = "Remove display"; }, 3000);
  };

  if (virt) {
    f<HTMLSelectElement>("preset").onchange = (e) => {
      const p = PRESETS[Number((e.target as HTMLSelectElement).value)];
      if (p) { f<HTMLInputElement>("width").value = String(p.w); f<HTMLInputElement>("height").value = String(p.h); }
    };
    card.querySelector<HTMLButtonElement>('[data-act="apply"]')!.onclick = async (e) => {
      (e.target as HTMLButtonElement).disabled = true;
      await call("update_display", {
        id: c.id,
        name: f<HTMLInputElement>("name").value,
        width: Number(f<HTMLInputElement>("width").value),
        height: Number(f<HTMLInputElement>("height").value),
        refresh: Number(f<HTMLSelectElement>("refresh").value),
        hidpi: f<HTMLInputElement>("hidpi").checked,
      });
      refresh();
    };
  }

  const readQuality = (): Quality => ({
    preset: qf<HTMLElement>("preset").dataset.value as Preset,
    adaptive: qf<HTMLInputElement>("adaptive").checked,
    degradation: qf<HTMLSelectElement>("degradation").value as Quality["degradation"],
    scale: Number(qf<HTMLInputElement>("scale").value) / 100,
    fps: Number(qf<HTMLInputElement>("fps").value),
    bitrateKbps: Math.round(Number(qf<HTMLInputElement>("bitrate").value) * 1000),
    keyframeIntervalS: Number(qf<HTMLInputElement>("kf").value) || 0,
  });
  let qTimer = 0;
  const pushQuality = () => {
    clearTimeout(qTimer);
    qTimer = window.setTimeout(() => call("set_quality", { id: c.id, quality: readQuality() }).then(refresh), 250);
  };
  card.querySelectorAll<HTMLButtonElement>("[data-preset]").forEach((b) => (b.onclick = () => {
    qf<HTMLElement>("preset").dataset.value = b.dataset.preset;
    pushQuality();
  }));
  card.querySelectorAll<HTMLInputElement | HTMLSelectElement>("input[data-q], select[data-q]").forEach((el) => {
    el.addEventListener("input", () => {
      const v = (n: string, t: string) => { const s = card.querySelector(`[data-v="${n}"]`); if (s) s.textContent = t; };
      const q2 = readQuality();
      v("scale", `${Math.round(q2.scale * 100)}%`);
      v("fps", String(q2.fps));
      v("bitrate", `${q2.bitrateKbps / 1000} Mbps`);
      v("kf", q2.keyframeIntervalS ? `${q2.keyframeIntervalS} s` : "on demand");
      pushQuality();
    });
  });
}

function updateLive(card: HTMLElement, d: DisplayState) {
  const st = d.status;
  const viewers = st?.viewers ?? [];
  const pill = card.querySelector<HTMLElement>('[data-live="pill"]')!;
  let pillText = "ready", cls = "pill";
  if (!d.config.enabled) pillText = "paused";
  else if (!d.online) { pillText = "offline"; cls += " err"; }
  else if (st?.error) { pillText = "error"; cls += " err"; }
  else if (st?.streaming) { pillText = `live · ${viewers.length}`; cls += " on"; }
  else if (viewers.length) pillText = "starting…";
  const problem = card.querySelector<HTMLElement>('[data-live="problem"]')!;
  const off = !d.online && d.config.enabled;
  const canTurnOn = off && d.config.kind === "virtual" && !!state?.vdAvailable;
  const text = off
    ? d.config.kind === "physical" ? "This screen is not connected right now." : canTurnOn ? "This display is turned off." : ""
    : d.config.enabled ? st?.error ?? "" : "";
  const pKey = JSON.stringify([text, canTurnOn]);
  if (problem.dataset.key !== pKey) {
    problem.dataset.key = pKey;
    problem.innerHTML = text ? `<div class="match-strip"><span>${esc(text)}</span>${canTurnOn ? `<button class="primary small">Turn on</button>` : ""}</div>` : "";
    const b = problem.querySelector("button");
    if (b) b.onclick = async () => { b.disabled = true; await call("turn_on", { id: d.config.id }); b.disabled = false; refresh(); };
  }
  if (d.asleep) pillText += " · asleep";
  pill.textContent = pillText;
  pill.className = cls;
  pill.title = st?.error ?? "";

  const statsTab = card.querySelector<HTMLElement>('[data-tab="stats"]')!;
  const label = viewers.length ? `Stats <span class="count">${viewers.length}</span>` : "Stats";
  if (statsTab.innerHTML !== label) statsTab.innerHTML = label;

  const urlKey = d.urls.join(" ");
  const urls = card.querySelector<HTMLElement>('[data-live="urls"]')!;
  if (urls.dataset.key !== urlKey) {
    urls.dataset.key = urlKey;
    const [main, ...rest] = d.urls;
    urls.innerHTML = main
      ? `<span class="hint">Open on your other device</span>
         <a href="#" class="main-url" data-url="${esc(main)}">${esc(main.replace("http://", ""))}</a>
         <div class="row"><button class="small" data-copy="${esc(main)}">Copy link</button>
         ${rest.map((u) => `<a href="#" class="alt-url" data-url="${esc(u)}">${esc(u.replace("http://", ""))}</a>`).join("")}</div>`
      : `<span class="muted">Connect this ${computer()} to a network to get a link.</span>`;
    urls.querySelectorAll<HTMLElement>("[data-url], [data-copy]").forEach((a) => (a.onclick = (e) => {
      e.preventDefault();
      const u = a.dataset.url ?? a.dataset.copy!;
      navigator.clipboard?.writeText(u).then(() => flash(`Copied ${u}`, true)).catch(() => {});
    }));
    card.querySelector<HTMLElement>('[data-live="qr"]')!.innerHTML = d.qr;
  }

  // "Match this device" lives above the tabs so it's visible whichever tab is open.
  const match = card.querySelector<HTMLElement>('[data-live="match"]')!;
  const offers = viewers.filter((v) => v.matchSize);
  const mKey = JSON.stringify(offers.map((v) => [v.peer, v.matchSize]));
  if (match.dataset.key !== mKey) {
    match.dataset.key = mKey;
    match.innerHTML = offers.map((v) => `<div class="match-strip"><span><b>${esc(v.label)}</b> has a different shape</span>
      <button class="primary small" data-peer="${v.peer}">Match this device</button></div>`).join("");
    match.querySelectorAll<HTMLButtonElement>("button[data-peer]").forEach((b) => (b.onclick = () =>
      call("match_viewer", { displayId: d.config.id, peer: Number(b.dataset.peer) }).then(refresh)));
  }

  if (activeTab.get(d.config.id) !== "stats") return;
  const kv = (k: string, v: string) => `<div><span>${k}</span><b>${v}</b></div>`;
  const stats = card.querySelector<HTMLElement>('[data-live="stats"]')!;
  stats.innerHTML = !st ? "" : `<div class="kv">
    ${kv("Encode", `${st.width}×${st.height} · ${st.fps} fps`)}
    ${kv("Target", `${(st.bitrateKbps / 1000).toFixed(1)} Mbps`)}
    ${kv("Sent", st.streaming ? `${st.measuredFps.toFixed(0)} fps · ${(st.measuredKbps / 1000).toFixed(2)} Mbps` : "–")}
    ${kv("Encode time", st.streaming ? `${st.encodeMs.toFixed(1)} ms` : "–")}
    ${kv("Profile", st.highProfile ? "Constrained High" : "Constrained Baseline")}
    ${kv("Limited by", st.qualityLimitationReason)}
  </div>${st.error ? `<p class="err-text">${esc(st.error)}</p>` : ""}`;

  const vEl = card.querySelector<HTMLElement>('[data-live="viewers"]')!;
  vEl.innerHTML = viewers.length ? viewers.map((v) => {
    const vs = (v.stats || {}) as Record<string, unknown>;
    return `<div class="viewer"><b>${esc(v.label)}</b><div class="kv">
      ${kv("RTT", `${v.rttMs?.toFixed(0) ?? "–"} ms`)}
      ${kv("Loss", `${v.loss != null ? (v.loss * 100).toFixed(1) : "–"} %`)}
      ${kv("Bandwidth", v.bweKbps != null ? `${(v.bweKbps / 1000).toFixed(1)} Mbps` : "–")}
      ${kv("Received", `${esc(vs.fps ?? "–")} fps · ${esc(vs.resolution ?? "–")}`)}
      ${kv("Dropped", esc(vs.framesDropped ?? "–"))}
      ${kv("Decode", `${esc(vs.decodeMs ?? "–")} ms · ${esc(vs.decoder ?? "")}`)}
    </div></div>`;
  }).join("") : `<p class="muted">No viewers connected.</p>`;
}

let addOpen = false;
let addTab = "virtual";

function renderAdd(s: AppStateT) {
  const el = $("#add");
  const open = addOpen || s.displays.length === 0;
  const key = JSON.stringify([s.vdAvailable, s.physical, open, addTab]);
  if (el.dataset.key === key) return;
  el.dataset.key = key;
  if (!open) {
    el.className = "add-closed";
    el.innerHTML = `<button id="addOpen" class="add-btn">＋ Add display</button>`;
    $("#addOpen").onclick = () => { addOpen = true; render(); };
    return;
  }
  el.className = "card";
  el.innerHTML = `
    <div class="card-head"><div class="title"><h3>Add display</h3></div>
      ${s.displays.length ? `<button id="addClose" class="ghost small">Cancel</button>` : ""}</div>
    ${tabs([["virtual", "Virtual"], ["real", "Real display"]], addTab)}
    <div class="pane" ${addTab === "virtual" ? "" : "hidden"}>
      ${s.vdAvailable ? `
      <div class="form">
        <label class="field"><span>Name</span><input id="nName" value="Extendo ${s.displays.length + 1}"></label>
        <label class="field"><span>Size</span><select id="nPreset">${PRESETS.map((p, i) => `<option value="${i}">${p.label}</option>`).join("")}</select></label>
        <div class="field"><span></span><div class="row">
          <select id="nRefresh"><option value="60">60 Hz</option><option value="30">30 Hz</option></select>
          <label ${isMac() ? "" : "hidden"}><input id="nHidpi" type="checkbox" class="switch" checked> HiDPI</label>
        </div></div>
      </div>
      <div class="actions"><span></span><button id="nCreate" class="primary">Create display</button></div>`
      : `<p class="muted">Virtual displays aren't available on this ${computer()} yet.</p>`}
    </div>
    <div class="pane" ${addTab === "real" ? "" : "hidden"}>
      ${s.physical.length ? `<div class="row">${s.physical.map((p) =>
        `<button data-phys="${p.id}">${esc(p.name || (p.builtin ? "Built-in" : "Display"))} · ${p.width}×${p.height}</button>`).join("")}</div>`
        : `<p class="muted">All real displays are already added.</p>`}
    </div>`;
  el.querySelectorAll<HTMLButtonElement>("[data-tab]").forEach((b) => (b.onclick = () => { addTab = b.dataset.tab!; render(); }));
  el.querySelector<HTMLButtonElement>("#addClose")?.addEventListener("click", () => { addOpen = false; render(); });
  const create = el.querySelector<HTMLButtonElement>("#nCreate");
  if (create) create.onclick = async () => {
    create.disabled = true;
    const p = PRESETS[Number($<HTMLSelectElement>("#nPreset").value)];
    const ok = await call("create_display", {
      name: $<HTMLInputElement>("#nName").value || "Extendo",
      width: p.w, height: p.h,
      refresh: Number($<HTMLSelectElement>("#nRefresh").value),
      hidpi: $<HTMLInputElement>("#nHidpi").checked,
    });
    if (ok !== undefined) addOpen = false;
    el.dataset.key = "";
    refresh();
  };
  el.querySelectorAll<HTMLButtonElement>("[data-phys]").forEach((b) => (b.onclick = () =>
    call("add_physical", { cgId: Number(b.dataset.phys) }).then(() => { addOpen = false; el.dataset.key = ""; refresh(); })));
}

$("#settingsBtn").onclick = () => { showSettings = !showSettings; render(); };
$("#permReq").onclick = () => call("request_permission").then(refresh);
$("#permOpen").onclick = () => call("open_permission_settings");

startSpace($<HTMLCanvasElement>("#space"));
refresh();
setInterval(refresh, 1000);
