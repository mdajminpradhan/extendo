// Extendo viewer: receives one display over WebRTC and shows it fullscreen.
// Compiled by tsc to a classic script and inlined into viewer.html (no CDN, works offline).

(() => {
  // "/2", "/d/<id>" (older links), or just "/" when there is only one display.
  const parts = location.pathname.split("/").filter(Boolean);
  const displayId = (parts[0] === "d" ? parts[1] : parts[0]) || "";
  const video = document.getElementById("v") as HTMLVideoElement;
  const msgEl = document.getElementById("msg") as HTMLDivElement;
  const statsEl = document.getElementById("stats") as HTMLPreElement;
  const matchBtn = document.getElementById("match") as HTMLButtonElement;
  const statsBtn = document.getElementById("statsBtn") as HTMLButtonElement;
  const fsBtn = document.getElementById("fs") as HTMLButtonElement;
  const fsPrompt = document.getElementById("fsPrompt") as HTMLDivElement;

  let ws: WebSocket | null = null;
  let pc: RTCPeerConnection | null = null;
  let backoff = 500;
  let reconnectTimer = 0;
  let fatal = false;
  let showStats = false;
  let lastStats: Record<string, string | number> = {};
  let prev: { t: number; bytes: number; lost: number; recv: number } | null = null;
  let disconnectedTimer = 0;

  let status = ""; // what the computer says about the picture, "" = all fine
  let stuckTimer = 0;
  let silentTries = 0;

  const setMsg = (t: string) => { msgEl.textContent = t; };
  const stop = (t: string) => { fatal = true; cleanup(); setMsg(t); };

  function deviceKey(): string {
    try {
      let k = localStorage.getItem("extendo.deviceKey");
      if (!k) {
        k = Math.random().toString(36).slice(2, 12) + Date.now().toString(36);
        localStorage.setItem("extendo.deviceKey", k);
      }
      return k;
    } catch {
      return "anon-" + navigator.userAgent.length;
    }
  }

  function label(): string {
    const ua = navigator.userAgent;
    const os = /iPad|Macintosh.*Mobile|Macintosh.*Safari.*Version.*\bMobile\b/.test(ua) || (navigator.maxTouchPoints > 1 && /Macintosh/.test(ua))
      ? "iPad" : /Android/.test(ua) ? "Android" : /Linux/.test(ua) ? "Linux" : /Windows/.test(ua) ? "Windows" : /iPhone/.test(ua) ? "iPhone" : "Device";
    const br = /Firefox\//.test(ua) ? "Firefox" : /Edg\//.test(ua) ? "Edge" : /Chrom/.test(ua) ? "Chromium" : /Safari\//.test(ua) ? "Safari" : "Browser";
    return `${os} ${br} ${screen.width * devicePixelRatio | 0}×${screen.height * devicePixelRatio | 0}`;
  }

  // CSS-pixel screen size, oriented like the device currently is.
  function screenInfo() {
    let w = screen.width, h = screen.height;
    const landscape = window.matchMedia("(orientation: landscape)").matches;
    if ((landscape && w < h) || (!landscape && w > h)) [w, h] = [h, w];
    return { w, h, dpr: devicePixelRatio || 1 };
  }

  function send(o: unknown) {
    if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(o));
  }

  function cleanup() {
    if (pc) { pc.ontrack = null; pc.onconnectionstatechange = null; pc.close(); pc = null; }
    if (ws) { ws.onclose = null; ws.onmessage = null; ws.close(); ws = null; }
    clearTimeout(disconnectedTimer);
    clearTimeout(stuckTimer);
    prev = null;
  }

  function scheduleReconnect(why: string) {
    if (fatal) return;
    cleanup();
    setMsg(`${why}\nReconnecting…`);
    clearTimeout(reconnectTimer);
    const delay = backoff + Math.random() * 300;
    backoff = Math.min(backoff * 2, 8000);
    reconnectTimer = window.setTimeout(connect, delay);
  }

  function preferH264(tr: RTCRtpTransceiver) {
    const caps = (RTCRtpReceiver as any).getCapabilities?.("video");
    if (!caps || !tr.setCodecPreferences) return;
    const h264 = caps.codecs.filter((c: any) => c.mimeType.toLowerCase() === "video/h264" && /packetization-mode=1/.test(c.sdpFmtpLine || ""));
    const high = h264.filter((c: any) => /profile-level-id=640[0c]/i.test(c.sdpFmtpLine));
    const base = h264.filter((c: any) => /profile-level-id=42e0/i.test(c.sdpFmtpLine));
    const rtx = caps.codecs.filter((c: any) => /rtx|red|ulpfec/i.test(c.mimeType));
    const list = [...high, ...base, ...rtx];
    if (high.length + base.length > 0) {
      try { tr.setCodecPreferences(list); } catch { /* keep browser defaults */ }
    }
  }

  const BLOCKED = "No video is coming through.\nKeep both devices on the same WiFi, and allow Extendo in the computer's firewall.";

  async function startPeer() {
    const caps = (RTCRtpReceiver as any).getCapabilities?.("video");
    if (caps && !caps.codecs.some((c: any) => /h264/i.test(c.mimeType))) {
      stop("This browser can't play H.264 video.\nTry Chrome, Edge or Safari.");
      return;
    }
    clearTimeout(stuckTimer);
    stuckTimer = window.setTimeout(() => scheduleReconnect(BLOCKED), 12000);
    pc = new RTCPeerConnection({ iceServers: [] });
    (window as any).extendoPc = pc; // for debugging from the console
    const tr = pc.addTransceiver("video", { direction: "recvonly" });
    preferH264(tr);
    const recv = tr.receiver as any;
    // Render as soon as frames arrive (Chromium honors this; others ignore it).
    try { recv.jitterBufferTarget = 0; } catch { /* unsupported */ }
    try { recv.playoutDelayHint = 0; } catch { /* unsupported */ }
    pc.ontrack = (e) => {
      video.srcObject = e.streams[0] || new MediaStream([e.track]);
      video.play().catch(() => setMsg("Tap to start video"));
    };
    pc.onconnectionstatechange = () => {
      const s = pc?.connectionState;
      if (s === "connected") {
        clearTimeout(stuckTimer);
        silentTries = 0;
        backoff = 500;
        clearTimeout(disconnectedTimer);
        setMsg(status);
        updateFsPrompt();
      } else if (s === "failed") {
        scheduleReconnect(BLOCKED);
      } else if (s === "disconnected") {
        clearTimeout(disconnectedTimer);
        disconnectedTimer = window.setTimeout(() => scheduleReconnect("Connection lost"), 3000);
      }
    };
    const offer = await pc.createOffer();
    await pc.setLocalDescription(offer);
    send({ type: "offer", sdp: pc.localDescription!.sdp });
  }

  function connect() {
    cleanup();
    setMsg("Connecting…");
    const proto = location.protocol === "https:" ? "wss" : "ws";
    ws = new WebSocket(`${proto}://${location.host}/ws${displayId && "/" + encodeURIComponent(displayId)}`);
    ws.onopen = () => send({ type: "hello", deviceKey: deviceKey(), label: label(), screen: screenInfo() });
    ws.onclose = () => {
      // The page stays open while the computer sleeps or Extendo is closed; keep trying.
      silentTries++;
      scheduleReconnect(silentTries > 2 ? "Can't reach Extendo.\nIs it running, and is the computer on the same WiFi?" : "Connecting to the computer");
    };
    ws.onmessage = async (ev) => {
      let m: any;
      try { m = JSON.parse(ev.data); } catch { return; }
      switch (m.type) {
        case "ready":
          setMsg("Starting stream…");
          startPeer().catch((e) => scheduleReconnect(String(e)));
          break;
        case "answer":
          await pc?.setRemoteDescription({ type: "answer", sdp: m.sdp }).catch((e) => scheduleReconnect(String(e)));
          break;
        case "match":
          matchBtn.hidden = !m.available;
          if (m.size) matchBtn.title = `Resize the display to ${m.size[0]}×${m.size[1]}`;
          break;
        case "display":
          document.title = `${m.name} – Extendo`;
          break;
        case "status":
          status = m.text || "";
          if (pc?.connectionState === "connected" || status) setMsg(status);
          break;
        case "bye":
          setMsg(m.reason || "Stream ended");
          break;
        case "error":
          if (!m.fatal) { scheduleReconnect(m.text); break; }
          stop(m.text);
          // The short address without a number stops working when a second display is added; show the list.
          if (!displayId) setTimeout(() => location.reload(), 1500);
          break;
      }
    };
  }

  // ---- stats ----
  async function pollStats() {
    if (!pc) return;
    const r = await pc.getStats();
    let rtt = 0;
    const s: Record<string, string | number> = {};
    r.forEach((x: any) => {
      if (x.type === "inbound-rtp" && x.kind === "video") {
        const now = x.timestamp as number;
        const bytes = x.bytesReceived || 0, lost = x.packetsLost || 0, recv = x.packetsReceived || 0;
        if (prev) {
          const dt = (now - prev.t) / 1000;
          s.bitrateKbps = Math.round(((bytes - prev.bytes) * 8) / 1000 / dt);
          const dl = lost - prev.lost, dr = recv - prev.recv;
          s.lossPct = dl + dr > 0 ? +((100 * dl) / (dl + dr)).toFixed(1) : 0;
        }
        prev = { t: now, bytes, lost, recv };
        s.fps = Math.round(x.framesPerSecond || 0);
        s.resolution = `${x.frameWidth || 0}×${x.frameHeight || 0}`;
        s.framesDropped = x.framesDropped || 0;
        s.decodeMs = x.framesDecoded ? +((1000 * x.totalDecodeTime) / x.framesDecoded).toFixed(2) : 0;
        s.jitterBufferMs = x.jitterBufferEmittedCount ? +((1000 * x.jitterBufferDelay) / x.jitterBufferEmittedCount).toFixed(1) : 0;
        s.decoder = x.decoderImplementation || "?";
        s.powerEfficientDecoder = x.powerEfficientDecoder === undefined ? "?" : String(x.powerEfficientDecoder);
        const codec = x.codecId && r.get(x.codecId);
        if (codec) s.codec = `${codec.mimeType} ${(codec.sdpFmtpLine || "").match(/profile-level-id=(\w+)/)?.[1] || ""}`;
      }
      if (x.type === "candidate-pair" && x.nominated && x.state === "succeeded") rtt = x.currentRoundTripTime || rtt;
    });
    s.rttMs = Math.round(rtt * 1000);
    lastStats = s;
    if (showStats) {
      statsEl.textContent = [
        `fps            ${s.fps}`,
        `bitrate        ${s.bitrateKbps ?? "-"} kbps`,
        `rtt            ${s.rttMs} ms`,
        `packet loss    ${s.lossPct ?? "-"} %`,
        `framesDropped  ${s.framesDropped}`,
        `decode         ${s.decodeMs} ms/frame`,
        `jitter buffer  ${s.jitterBufferMs} ms`,
        `resolution     ${s.resolution}`,
        `codec          ${s.codec ?? "-"}`,
        `decoder        ${s.decoder} (hw: ${s.powerEfficientDecoder})`,
      ].join("\n");
    }
  }
  let tick = 0;
  setInterval(() => {
    pollStats().catch(() => {});
    if (++tick % 2 === 0) send({ type: "stats", stats: lastStats });
  }, 1000);

  function toggleStats() {
    showStats = !showStats;
    statsEl.hidden = !showStats;
  }

  // ---- fullscreen ----
  function toggleFullscreen() {
    const d = document as any, el = document.documentElement as any;
    if (d.fullscreenElement || d.webkitFullscreenElement) {
      (d.exitFullscreen || d.webkitExitFullscreen)?.call(d);
    } else if (el.requestFullscreen) {
      el.requestFullscreen({ navigationUI: "hide" }).catch(() => {});
    } else if (el.webkitRequestFullscreen) {
      el.webkitRequestFullscreen();
    } else if ((video as any).webkitEnterFullscreen) {
      (video as any).webkitEnterFullscreen(); // iPhone Safari
    }
  }

  // Browsers only allow fullscreen from a tap/click, so offer a big button once connected.
  const isFullscreen = () => !!((document as any).fullscreenElement || (document as any).webkitFullscreenElement);
  let fsSkipped = false;
  try { fsSkipped = localStorage.getItem("extendo.stayWindowed") === "1"; } catch { /* ignore */ }
  function updateFsPrompt() {
    fsPrompt.hidden = fsSkipped || isFullscreen() || pc?.connectionState !== "connected";
  }
  document.addEventListener("fullscreenchange", updateFsPrompt);
  document.addEventListener("webkitfullscreenchange", updateFsPrompt);
  (document.getElementById("fsGo") as HTMLButtonElement).onclick = (e) => { e.stopPropagation(); toggleFullscreen(); };
  (document.getElementById("fsSkip") as HTMLButtonElement).onclick = (e) => {
    e.stopPropagation();
    fsSkipped = true;
    try { localStorage.setItem("extendo.stayWindowed", "1"); } catch { /* ignore */ }
    updateFsPrompt();
  };

  // ---- wake lock (secure contexts only; on plain http the playing video keeps most browsers awake) ----
  let wakeLock: any = null;
  async function keepAwake() {
    try {
      if ("wakeLock" in navigator && !wakeLock && document.visibilityState === "visible") {
        wakeLock = await (navigator as any).wakeLock.request("screen");
        wakeLock.addEventListener("release", () => { wakeLock = null; });
      }
    } catch { /* not allowed */ }
  }
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") {
      keepAwake();
      video.play().catch(() => {});
      if (!pc || pc.connectionState === "failed" || pc.connectionState === "closed") scheduleReconnect("Resuming");
    }
  });

  // ---- idle cursor / control bar ----
  let idleTimer = 0;
  function activity() {
    document.body.classList.remove("idle");
    clearTimeout(idleTimer);
    idleTimer = window.setTimeout(() => document.body.classList.add("idle"), 2000);
  }
  ["mousemove", "pointerdown", "touchstart"].forEach((e) => document.addEventListener(e, activity, { passive: true }));
  activity();

  // ---- input ----
  document.addEventListener("dblclick", (e) => { e.preventDefault(); toggleFullscreen(); });
  let lastTap = 0;
  document.addEventListener("touchend", (e) => {
    if ((e.target as HTMLElement).tagName === "BUTTON") return;
    const now = Date.now();
    if (now - lastTap < 300) { e.preventDefault(); toggleFullscreen(); }
    lastTap = now;
    video.play().catch(() => {});
    keepAwake();
  });
  document.addEventListener("click", () => { video.play().catch(() => {}); keepAwake(); });
  document.addEventListener("keydown", (e) => {
    if (e.key === "s" || e.key === "S") toggleStats();
    if (e.key === "f" || e.key === "F") toggleFullscreen();
  });
  // No pinch-zoom / bounce on iPad.
  document.addEventListener("gesturestart", (e) => e.preventDefault());
  document.addEventListener("touchmove", (e) => e.preventDefault(), { passive: false });

  fsBtn.onclick = (e) => {
    e.stopPropagation();
    fsSkipped = false;
    try { localStorage.removeItem("extendo.stayWindowed"); } catch { /* ignore */ }
    toggleFullscreen();
  };
  statsBtn.onclick = (e) => { e.stopPropagation(); toggleStats(); };
  matchBtn.onclick = (e) => {
    e.stopPropagation();
    send({ type: "match-request" });
    matchBtn.hidden = true;
  };

  let resizeTimer = 0;
  const onResize = () => {
    clearTimeout(resizeTimer);
    resizeTimer = window.setTimeout(() => send({ type: "screen", screen: screenInfo() }), 400);
  };
  window.addEventListener("resize", onResize);
  window.addEventListener("orientationchange", onResize);

  if (!window.RTCPeerConnection) {
    setMsg("This browser does not support WebRTC.");
    return;
  }
  keepAwake();
  connect();
})();
