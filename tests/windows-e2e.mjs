// End-to-end test of an installed Extendo on Windows: drives the real app window, opens the
// viewer in real Chrome and checks the picture that arrives. Run by CI after the installer.
//   node tests/windows-e2e.mjs <extendo.exe> [--no-driver]
import { chromium } from "playwright-core";
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync } from "node:fs";
import assert from "node:assert/strict";

const [exe, flag] = process.argv.slice(2);
const noDriver = flag === "--no-driver";
const shots = "e2e-out";
mkdirSync(shots, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const step = (t) => console.log(`${new Date().toISOString().slice(11, 19)}  ${t}`);

async function until(what, fn, ms = 30000) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (e) { last = e; }
    await sleep(300);
  }
  throw new Error(`timed out: ${what} (last: ${last})`);
}

let proc;
async function launch() {
  proc = spawn(exe, { env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9222" }, stdio: "inherit" });
  const b = await until("app window", () => chromium.connectOverCDP("http://127.0.0.1:9222"), 45000).catch((e) => {
    // Tell apart "the app has no window" from "the window can't be remote controlled".
    console.log(execFileSync("powershell", ["-NoProfile", "-Command", `
      Get-Process extendo | Format-List Id,Responding,MainWindowTitle,MainWindowHandle;
      Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Format-List ProcessId,ParentProcessId,CommandLine;
      Get-NetTCPConnection -State Listen | Where-Object LocalPort -in 8737,9222 | Format-Table LocalAddress,LocalPort,OwningProcess;
      Get-WinEvent -LogName Application -MaxEvents 15 | Format-List TimeCreated,ProviderName,Message`]).toString());
    proc.kill();
    throw e;
  });
  const page = await until("app page", () => b.contexts()[0].pages()[0]);
  page.on("pageerror", (e) => console.log("APP ERROR", e));
  await page.waitForSelector("#add *");
  return page;
}
const state = (page) => page.evaluate(() => window.__TAURI_INTERNALS__.invoke("get_state"));
const invoke = (page, cmd, args) => page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [cmd, args]);

let page = await launch();
const chrome = await chromium.launch({ channel: process.env.PROCESSOR_ARCHITECTURE === "ARM64" ? "msedge" : "chrome", args: ["--disable-features=WebRtcHideLocalIpsWithMdns"] });
const view = await chrome.newPage({ viewport: { width: 1280, height: 720 } });
view.on("pageerror", (e) => console.log("VIEWER ERROR", e));

const video = () => view.evaluate(async () => {
  const v = document.getElementById("v");
  const c = document.createElement("canvas");
  [c.width, c.height] = [32, 18];
  const g = c.getContext("2d");
  g.drawImage(v, 0, 0, 32, 18);
  const px = [...g.getImageData(0, 0, 32, 18).data].filter((_, i) => i % 4 < 3);
  const avg = [0, 1, 2].map((k) => Math.round(px.filter((_, i) => i % 3 === k).reduce((a, b) => a + b, 0) / (px.length / 3)));
  return { w: v.videoWidth, h: v.videoHeight, frames: v.getVideoPlaybackQuality().totalVideoFrames, avg, msg: document.getElementById("msg").textContent };
});
const playing = (what, ok = () => true) => until(what, async () => {
  const s = await video();
  return s.w > 0 && s.frames > 0 && s.msg === "" && ok(s) && s;
}).catch(async (e) => {
  await view.screenshot({ path: `${shots}/failed.png` });
  console.log("viewer:", await video().catch(String), "\nstate:", JSON.stringify(await state(page).catch(String), null, 1));
  throw e;
});

/** A window in one colour covering the display that starts at x. */
function paint(color, bounds) {
  const ps = `Add-Type -AssemblyName System.Windows.Forms;$f=New-Object Windows.Forms.Form;$f.FormBorderStyle='None';$f.StartPosition='Manual';$f.TopMost=$true;$f.BackColor='${color}';$f.Bounds=New-Object Drawing.Rectangle(${bounds});[void]$f.ShowDialog()`;
  return spawn("powershell", ["-NoProfile", "-Command", ps], { stdio: "inherit" });
}
/** What Windows itself says is on that screen, to tell capture problems from test problems. */
const onScreen = (a) => execFileSync("powershell", ["-NoProfile", "-Command", `
  Add-Type -AssemblyName System.Drawing,System.Windows.Forms;
  $b=New-Object Drawing.Bitmap 1,1;$g=[Drawing.Graphics]::FromImage($b);
  foreach($p in @(@(${a.x + 200},${a.y + 200}),@(${a.x + (a.w >> 1)},${a.y + (a.h >> 1)}))){$g.CopyFromScreen($p[0],$p[1],0,0,$b.Size);"pixel $p = $($b.GetPixel(0,0))"};
  Get-Process | ? MainWindowTitle | Format-Table Id,ProcessName,MainWindowTitle;
  Get-Process powershell,pwsh -ErrorAction SilentlyContinue | Format-Table Id,ProcessName,MainWindowHandle,Responding`]).toString();
const screens = () => JSON.parse(execFileSync("powershell", ["-NoProfile", "-Command",
  "Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public class D { [DllImport(\"user32\")] public static extern bool SetProcessDPIAware(); }'; [void][D]::SetProcessDPIAware(); Add-Type -AssemblyName System.Windows.Forms; ConvertTo-Json -Compress @([Windows.Forms.Screen]::AllScreens | % { @{n=$_.DeviceName;x=$_.Bounds.X;y=$_.Bounds.Y;w=$_.Bounds.Width;h=$_.Bounds.Height;p=$_.Primary} })"]).toString());

try {
  let s = await state(page);
  step(`app ${s.version} on ${s.platform}: driver=${s.vdAvailable} ips=${s.ips}`);
  await page.screenshot({ path: `${shots}/app-start.png` });
  assert.equal(s.vdAvailable, !noDriver, s.driverProblem ?? "driver");
  const before = screens();
  console.log("screens:", before);

  if (noDriver) {
    step("share a real screen");
    await page.click('#add [data-tab="real"]');
    await page.click("#add [data-phys]");
  } else {
    step("create a virtual display through the window");
    await page.fill("#nName", "मेरा मॉनिटर");
    await page.selectOption("#nPreset", { label: "16:9 1920×1080" });
    await page.click("#nCreate");
  }
  s = await until("display online", async () => { const x = await state(page); return x.displays[0]?.online && x; }, 40000);
  const id = s.displays[0].config.id;
  const url = s.displays[0].urls[0];
  step(`address: ${url}`);
  assert.match(url, /^http:\/\/[\d.]+:8737$/);

  await view.goto(url + (process.env.VIEW_PATH ?? ""));
  const first = await playing("first picture");
  step(`picture ${first.w}×${first.h}`);

  let area = before[0];
  if (!noDriver) {
    const now = screens();
    console.log("screens:", now);
    assert.equal(now.length, before.length + 1, "Windows sees one more monitor");
    area = now.find((d) => !before.some((b) => b.n === d.n));
    assert.deepEqual([area.w, area.h], [1920, 1080]);
    assert.equal(now.find((d) => d.p).n, before.find((d) => d.p).n, "main screen unchanged");
  }
  const box = (a) => `${a.x},${a.y},${a.w},${a.h}`;
  for (const [name, rgb] of [["Red", [255, 0, 0]], ["Lime", [0, 255, 0]], ["Blue", [0, 0, 255]], ["Orange", [255, 165, 0]]]) {
    const w = paint(name, box(area));
    const got = await playing(`${name} on the viewer`, (v) => v.avg.every((c, i) => Math.abs(c - rgb[i]) < 14)).catch((e) => { console.log(onScreen(area)); throw e; });
    step(`${name} arrives as ${got.avg}`);
    w.kill();
  }
  await view.screenshot({ path: `${shots}/viewer.png` });
  await page.click('[data-tab="stats"]');
  await sleep(1500);
  await page.screenshot({ path: `${shots}/app-live.png` });
  s = await state(page);
  console.log("status:", s.displays[0].status);
  assert.equal(s.displays[0].status.error, null);

  step("old-style link and other host names");
  assert.equal((await fetch(`${url}/d/${id}`)).status, 200);
  assert.equal((await fetch(`${url}/1`)).status, 200);

  step("pause and resume");
  await invoke(page, "set_enabled", { id, enabled: false });
  await until("viewer is told", async () => (await video()).msg.includes("Paused"));
  await invoke(page, "set_enabled", { id, enabled: true });
  await playing("picture after resuming");

  if (!noDriver) {
    step("resize while watching");
    await invoke(page, "update_display", { id, name: "Tablet", width: 1366, height: 1024, refresh: 60, hidpi: false });
    await playing("4:3 picture", (v) => Math.abs(v.w / v.h - 1366 / 1024) < 0.02);
    assert.ok(screens().some((d) => d.w === 1366 && d.h === 1024));

    step("a second display gets its own number");
    await invoke(page, "create_display", { name: "Two", width: 1280, height: 720, refresh: 60, hidpi: false });
    s = await state(page);
    assert.deepEqual(s.displays.map((d) => new URL(d.urls[0]).pathname), ["/1", "/2"]);
    assert.equal(screens().length, before.length + 2);
    const v2 = await chrome.newPage();
    await v2.goto(url);
    await v2.click('a[href="/2"]');
    await until("second picture", () => v2.evaluate(() => document.getElementById("v").videoWidth > 0));
    await v2.close();
    await invoke(page, "remove_display", { id: s.displays[1].config.id });
    await until("second monitor gone", () => screens().length === before.length + 1);
  }

  step("restart: everything comes back, the open viewer reconnects");
  proc.kill();
  await sleep(noDriver ? 1000 : 5000);
  if (!noDriver) assert.equal(screens().length, before.length, "a crash leaves no monitor behind");
  page = await launch();
  await until("display online again", async () => (await state(page)).displays[0]?.online, 40000);
  const f0 = (await video()).frames;
  await playing("picture after restart", (v) => v.frames !== f0 || v.frames > 0);

  step("remove");
  await invoke(page, "remove_display", { id });
  await until("viewer is told", async () => /exist|removed/i.test((await video()).msg));
  if (!noDriver) await until("monitor gone", () => screens().length === before.length);
  s = await state(page);
  console.log("errors shown to the user:", s.errors);
  assert.equal(s.errors.length, 0);
  step("ALL OK");
} catch (e) {
  await page.screenshot({ path: `${shots}/app-failed.png` }).catch(() => {});
  console.error(e);
  process.exitCode = 1;
} finally {
  proc.kill();
  await chrome.close();
}
process.exit();
