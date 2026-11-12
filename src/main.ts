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
  physical: { id: number; width: number; height: number; builtin: boolean }[]; logDir: string | null;
}

const PRESETS: { label: string; w: number; h: number }[] = [
  { label: "Surface Go 3:2 (1800×1200)", w: 1800, h: 1200 },
  { label: "Surface Go native 3:2 (1920×1280)", w: 1920, h: 1280 },
  { label: "16:9 1920×1080", w: 1920, h: 1080 },
  { label: "16:9 2560×1440", w: 2560, h: 1440 },
  { label: "16:10 1920×1200", w: 1920, h: 1200 },
  { label: "16:10 2560×1600", w: 2560, h: 1600 },
  { label: "iPad 4:3 (1366×1024)", w: 1366, h: 1024 },
  { label: "iPad Air (1180×820)", w: 1180, h: 820 },
];

const $ = <T extends HTMLElement>(sel: string, root: ParentNode = document) => root.querySelector(sel) as T;
const esc = (s: string) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);

let state: AppStateT | null = null;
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
    permission: true, vdAvailable: true, hostname: "mac.local", ips: ["192.168.0.102"], port: 8737,
    general: { port: 8737, recreateOnLaunch: true, launchAtLogin: false, autoMatchKnownDevices: true }, loginItem: 0, errors: [],
    physical: [{ id: 1, width: 1440, height: 900, builtin: true }], logDir: null,
    displays: [{
      config: { id: "surface1", name: "Surface Go", kind: "virtual", physicalId: 0, serial: 1, width: 1800, height: 1200, refresh: 60, hidpi: true, enabled: true, quality: q },
      cgId: 5, online: true, asleep: false, urls: ["http://192.168.0.102:8737/d/surface1", "http://mac.local:8737/d/surface1"],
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
    ? `<span class="dot"></span>LAN <b>${s.ips.join(", ")}</b> · port <b>${s.port}</b>${s.hostname ? ` · ${esc(s.hostname)}` : ""}`
    : `<span style="color:var(--err)">No LAN connection</span>`;
  $("#perm").hidden = s.permission;
  renderErrors(s);
  renderSettings(s);
  renderDisplays(s);
  renderAdd(s);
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
    <h2>Settings</h2>
    <div class="row">
      <label>Port <input id="gPort" type="number" min="1024" max="65535" value="${g.port}"></label>
      <span class="hint">(applies after restart)</span>
    </div>
    <div class="row" style="margin-top:8px">
      <label><input id="gRecreate" type="checkbox" ${g.recreateOnLaunch ? "checked" : ""}> Recreate virtual displays on launch</label>
      <label><input id="gLogin" type="checkbox" ${g.launchAtLogin ? "checked" : ""}> Launch at login</label>
      <label><input id="gAuto" type="checkbox" ${g.autoMatchKnownDevices ? "checked" : ""}> Auto-apply remembered “Match this device”</label>
    </div>
    ${s.loginItem === 2 ? `<p class="hint">macOS needs approval: System Settings → General → Login Items.</p>` : ""}
    <div class="row" style="margin-top:10px"><button id="gLogs">Open logs folder</button></div>`;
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
  return `<option value="">Preset…</option>` +
    PRESETS.map((p, i) => `<option value="${i}" ${match === p ? "selected" : ""}>${p.label}</option>`).join("");
}

function renderDisplays(s: AppStateT) {
  const root = $("#displays");
  const ids = new Set(s.displays.map((d) => d.config.id));
  for (const el of Array.from(root.children) as HTMLElement[]) {
    if (!ids.has(el.dataset.id!)) { el.remove(); cardKeys.delete(el.dataset.id!); }
  }
  if (!s.displays.length) {
    root.innerHTML = `<div class="card empty"><b>No displays yet</b>Create a virtual display below — it shows up on your Mac like a real monitor.</div>`;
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

function buildCard(card: HTMLElement, d: DisplayState) {
  const c = d.config, q = c.quality, virt = c.kind === "virtual";
  card.innerHTML = `
    <div class="card-head">
      <h3>${esc(c.name)} <span class="muted">${virt ? "virtual" : "real display"}</span></h3>
      <span class="pill" data-live="pill"></span>
      <button data-act="toggle">${c.enabled ? "Stop" : "Start"}</button>
      <button data-act="remove" class="danger">Remove</button>
    </div>
    <div class="grid">
      <div class="qr" data-live="qr"></div>
      <div>
        <div class="urls" data-live="urls"></div>
        ${virt ? `
        <fieldset><legend>Display</legend>
          <div class="row">
            <input data-f="name" value="${esc(c.name)}" style="width:160px">
            <select data-f="preset">${presetOptions(c.width, c.height)}</select>
            <input data-f="width" type="number" value="${c.width}"> ×
            <input data-f="height" type="number" value="${c.height}">
            <select data-f="refresh"><option ${c.refresh === 30 ? "selected" : ""}>30</option><option ${c.refresh === 60 ? "selected" : ""}>60</option></select> Hz
            <label><input data-f="hidpi" type="checkbox" ${c.hidpi ? "checked" : ""}> HiDPI</label>
            <button data-act="apply">Apply</button>
          </div>
        </fieldset>` : ""}
        <fieldset><legend>Quality</legend>
          <div class="row">
            <select data-q="preset">
              <option value="lowNetwork" ${q.preset === "lowNetwork" ? "selected" : ""}>Low Network (720p30 · 2 Mbps)</option>
              <option value="balanced" ${q.preset === "balanced" ? "selected" : ""}>Balanced (1080p30 · 5 Mbps)</option>
              <option value="smooth" ${q.preset === "smooth" ? "selected" : ""}>Smooth (1080p60 · 8 Mbps)</option>
              <option value="custom" ${q.preset === "custom" ? "selected" : ""}>Custom</option>
            </select>
            <label><input data-q="adaptive" type="checkbox" ${q.adaptive ? "checked" : ""}> Adaptive</label>
            <label>Under pressure keep
              <select data-q="degradation">
                <option value="maintainFramerate" ${q.degradation === "maintainFramerate" ? "selected" : ""}>framerate</option>
                <option value="maintainResolution" ${q.degradation === "maintainResolution" ? "selected" : ""}>resolution</option>
              </select></label>
          </div>
          <div class="row" style="margin-top:8px" ${q.preset === "custom" ? "" : "hidden"}>
            <label>Scale <input data-q="scale" type="range" min="25" max="100" step="5" value="${Math.round(q.scale * 100)}"><span data-v="scale">${Math.round(q.scale * 100)}%</span></label>
            <label>FPS <input data-q="fps" type="range" min="15" max="60" step="1" value="${q.fps}"><span data-v="fps">${q.fps}</span></label>
            <label>Bitrate <input data-q="bitrate" type="range" min="1" max="20" step="0.5" value="${q.bitrateKbps / 1000}"><span data-v="bitrate">${q.bitrateKbps / 1000} Mbps</span></label>
            <label>Keyframe every <input data-q="kf" type="number" min="0" max="60" value="${q.keyframeIntervalS}"> s <span class="hint">(0 = on demand)</span></label>
          </div>
        </fieldset>
        <div class="stats" data-live="stats" style="margin-top:10px"></div>
        <div data-live="viewers"></div>
      </div>
    </div>`;

  const f = <T extends HTMLElement>(n: string) => card.querySelector<T>(`[data-f="${n}"]`)!;
  const qf = <T extends HTMLElement>(n: string) => card.querySelector<T>(`[data-q="${n}"]`)!;

  card.querySelector<HTMLButtonElement>('[data-act="toggle"]')!.onclick = () =>
    call("set_enabled", { id: c.id, enabled: !c.enabled }).then(refresh);
  card.querySelector<HTMLButtonElement>('[data-act="remove"]')!.onclick = () =>
    call("remove_display", { id: c.id }).then(refresh);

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
    preset: qf<HTMLSelectElement>("preset").value as Preset,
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
  card.querySelectorAll<HTMLInputElement | HTMLSelectElement>("[data-q]").forEach((el) => {
    el.addEventListener("input", () => {
      const v = (n: string, t: string) => { const s = card.querySelector(`[data-v="${n}"]`); if (s) s.textContent = t; };
      const q2 = readQuality();
      v("scale", `${Math.round(q2.scale * 100)}%`);
      v("fps", String(q2.fps));
      v("bitrate", `${q2.bitrateKbps / 1000} Mbps`);
      pushQuality();
    });
  });
}

function updateLive(card: HTMLElement, d: DisplayState) {
  const st = d.status;
  const pill = card.querySelector<HTMLElement>('[data-live="pill"]')!;
  let pillText = "idle", cls = "pill";
  if (!d.config.enabled) pillText = "stopped";
  else if (!d.online) { pillText = "display offline"; cls += " err"; }
  else if (st?.error) { pillText = "error"; cls += " err"; }
  else if (st?.streaming) { pillText = `streaming · ${st.viewers.length} viewer${st.viewers.length === 1 ? "" : "s"}`; cls += " on"; }
  else if (st && st.viewers.length) pillText = "starting…";
  else pillText = "waiting for viewer";
  if (d.asleep) pillText += " · asleep";
  pill.textContent = pillText;
  pill.className = cls;

  const urlKey = d.urls.join(" ");
  const urls = card.querySelector<HTMLElement>('[data-live="urls"]')!;
  if (urls.dataset.key !== urlKey) {
    urls.dataset.key = urlKey;
    urls.innerHTML = d.urls.length
      ? d.urls.map((u) => `<a href="#" data-url="${esc(u)}" title="Click to copy">${esc(u)}</a>`).join("") +
        `<div class="hint">Open on the other device (or scan the QR). Click a URL to copy it.</div>`
      : `<span class="muted">Connect this Mac to a network to get a viewer URL.</span>`;
    urls.querySelectorAll<HTMLAnchorElement>("a").forEach((a) => (a.onclick = (e) => {
      e.preventDefault();
      navigator.clipboard?.writeText(a.dataset.url!).then(() => flash(`Copied ${a.dataset.url}`, true)).catch(() => {});
    }));
    card.querySelector<HTMLElement>('[data-live="qr"]')!.innerHTML = d.qr;
  }

  const stats = card.querySelector<HTMLElement>('[data-live="stats"]')!;
  stats.textContent = !st ? "" : [
    `encode ${st.width}×${st.height} @ ${st.fps} fps · target ${(st.bitrateKbps / 1000).toFixed(1)} Mbps · ${st.highProfile ? "Constrained High" : "Constrained Baseline"}`,
    st.streaming ? `sent ${st.measuredFps.toFixed(0)} fps · ${(st.measuredKbps / 1000).toFixed(2)} Mbps · encode ${st.encodeMs.toFixed(1)} ms · qualityLimitationReason: ${st.qualityLimitationReason}` : "",
    st.error ? `error: ${st.error}` : "",
  ].filter(Boolean).join("\n");

  const vEl = card.querySelector<HTMLElement>('[data-live="viewers"]')!;
  const viewers = st?.viewers ?? [];
  vEl.innerHTML = viewers.map((v) => {
    const vs = (v.stats || {}) as Record<string, unknown>;
    return `<div class="viewer row">
      <b>${esc(v.label)}</b>
      <span class="stats">rtt ${v.rttMs?.toFixed(0) ?? "-"} ms · loss ${v.loss != null ? (v.loss * 100).toFixed(1) : "-"}% · bwe ${v.bweKbps != null ? (v.bweKbps / 1000).toFixed(1) + " Mbps" : "-"}
 viewer: ${vs.fps ?? "-"} fps · ${vs.resolution ?? "-"} · dropped ${vs.framesDropped ?? "-"} · decode ${vs.decodeMs ?? "-"} ms · ${esc(String(vs.decoder ?? ""))}</span>
      ${v.matchSize ? `<button class="primary" data-peer="${v.peer}">Match this device (${v.matchSize[0]}×${v.matchSize[1]})</button>` : ""}
    </div>`;
  }).join("");
  vEl.querySelectorAll<HTMLButtonElement>("button[data-peer]").forEach((b) => (b.onclick = () =>
    call("match_viewer", { displayId: d.config.id, peer: Number(b.dataset.peer) }).then(refresh)));
}

function renderAdd(s: AppStateT) {
  const el = $("#add");
  const key = JSON.stringify([s.vdAvailable, s.physical]);
  if (el.dataset.key === key) return;
  el.dataset.key = key;
  el.innerHTML = `
    <h2>New virtual display</h2>
    ${s.vdAvailable ? `
    <div class="row">
      <input id="nName" value="Extendo ${s.displays.length + 1}" style="width:150px">
      <select id="nPreset">${PRESETS.map((p, i) => `<option value="${i}">${p.label}</option>`).join("")}</select>
      <select id="nRefresh"><option>60</option><option>30</option></select> Hz
      <label><input id="nHidpi" type="checkbox" checked> HiDPI</label>
      <button id="nCreate" class="primary">Create</button>
    </div>` : `<p class="muted">Virtual displays aren't available on this macOS. You can still stream a real display.</p>`}
    ${s.physical.length ? `<h2 style="margin-top:16px">Stream a real display</h2><div class="row">${s.physical.map((p) =>
      `<button data-phys="${p.id}">${p.builtin ? "Built-in" : "Display " + p.id} (${p.width}×${p.height})</button>`).join("")}</div>` : ""}`;
  const create = el.querySelector<HTMLButtonElement>("#nCreate");
  if (create) create.onclick = async () => {
    create.disabled = true;
    const p = PRESETS[Number($<HTMLSelectElement>("#nPreset").value)];
    await call("create_display", {
      name: $<HTMLInputElement>("#nName").value || "Extendo",
      width: p.w, height: p.h,
      refresh: Number($<HTMLSelectElement>("#nRefresh").value),
      hidpi: $<HTMLInputElement>("#nHidpi").checked,
    });
    el.dataset.key = "";
    refresh();
  };
  el.querySelectorAll<HTMLButtonElement>("[data-phys]").forEach((b) => (b.onclick = () =>
    call("add_physical", { cgId: Number(b.dataset.phys) }).then(refresh)));
}

$("#settingsBtn").onclick = () => { showSettings = !showSettings; render(); };
$("#permReq").onclick = () => call("request_permission").then(refresh);
$("#permOpen").onclick = () => call("open_permission_settings");

startSpace($<HTMLCanvasElement>("#space"));
refresh();
setInterval(refresh, 1000);
