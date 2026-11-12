// Animated background: twinkling starfield, drifting amber bubbles and the odd shooting star.
// Cheap on purpose: one canvas, ~30 fps, paused while the window is hidden.

interface Star { x: number; y: number; r: number; tw: number; sp: number; z: number }
interface Bubble { x: number; y: number; r: number; vx: number; vy: number; hue: number; a: number }
interface Meteor { x: number; y: number; vx: number; vy: number; life: number }

export function startSpace(canvas: HTMLCanvasElement) {
  const ctx = canvas.getContext("2d")!;
  const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  let w = 0, h = 0, dpr = 1;
  let stars: Star[] = [], bubbles: Bubble[] = [];
  const meteors: Meteor[] = [];

  function resize() {
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    w = window.innerWidth;
    h = window.innerHeight;
    canvas.width = w * dpr;
    canvas.height = h * dpr;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const n = Math.round((w * h) / 4500);
    stars = Array.from({ length: n }, () => ({
      x: Math.random() * w, y: Math.random() * h, r: Math.random() * 1.2 + 0.2,
      tw: Math.random() * Math.PI * 2, sp: 0.6 + Math.random() * 1.6, z: Math.random(),
    }));
    bubbles = Array.from({ length: 9 }, () => ({
      x: Math.random() * w, y: Math.random() * h, r: 60 + Math.random() * 140,
      vx: (Math.random() - 0.5) * 0.25, vy: -0.08 - Math.random() * 0.22,
      hue: 28 + Math.random() * 22, a: 0.05 + Math.random() * 0.08,
    }));
  }

  let t = 0, last = 0;
  function frame(now: number) {
    requestAnimationFrame(frame);
    if (document.hidden || now - last < 33) return;
    last = now;
    t += 0.033;
    ctx.clearRect(0, 0, w, h);

    ctx.globalCompositeOperation = "lighter";
    for (const b of bubbles) {
      if (!reduce) {
        b.x += b.vx; b.y += b.vy;
        if (b.y < -b.r) { b.y = h + b.r; b.x = Math.random() * w; }
        if (b.x < -b.r) b.x = w + b.r; else if (b.x > w + b.r) b.x = -b.r;
      }
      const g = ctx.createRadialGradient(b.x, b.y, 0, b.x, b.y, b.r);
      g.addColorStop(0, `hsla(${b.hue}, 95%, 55%, ${b.a})`);
      g.addColorStop(1, `hsla(${b.hue}, 95%, 50%, 0)`);
      ctx.fillStyle = g;
      ctx.beginPath(); ctx.arc(b.x, b.y, b.r, 0, Math.PI * 2); ctx.fill();
    }

    for (const s of stars) {
      if (!reduce) { s.y += 0.04 + s.z * 0.12; if (s.y > h) { s.y = 0; s.x = Math.random() * w; } }
      const a = 0.35 + 0.65 * Math.abs(Math.sin(t * s.sp + s.tw));
      ctx.fillStyle = s.z > 0.85 ? `rgba(253, 230, 138, ${a})` : `rgba(255, 255, 255, ${a * 0.85})`;
      ctx.beginPath(); ctx.arc(s.x, s.y, s.r, 0, Math.PI * 2); ctx.fill();
    }

    if (!reduce && Math.random() < 0.006 && meteors.length < 2) {
      meteors.push({ x: Math.random() * w * 0.7 + w * 0.3, y: Math.random() * h * 0.4, vx: -9 - Math.random() * 5, vy: 4 + Math.random() * 3, life: 1 });
    }
    for (let i = meteors.length - 1; i >= 0; i--) {
      const m = meteors[i];
      m.x += m.vx; m.y += m.vy; m.life -= 0.02;
      if (m.life <= 0) { meteors.splice(i, 1); continue; }
      const g = ctx.createLinearGradient(m.x, m.y, m.x - m.vx * 10, m.y - m.vy * 10);
      g.addColorStop(0, `rgba(251, 191, 36, ${m.life})`);
      g.addColorStop(1, "rgba(251, 191, 36, 0)");
      ctx.strokeStyle = g; ctx.lineWidth = 1.6;
      ctx.beginPath(); ctx.moveTo(m.x, m.y); ctx.lineTo(m.x - m.vx * 10, m.y - m.vy * 10); ctx.stroke();
    }
    ctx.globalCompositeOperation = "source-over";
  }

  window.addEventListener("resize", resize);
  resize();
  requestAnimationFrame(frame);
}
