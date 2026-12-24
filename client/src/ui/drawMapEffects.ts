import type { CameraState } from '../renderer/glRenderer';
import { level, MAX_RING_RADIUS, type MapFx } from './mapEffects';

const tau = Math.PI * 2;
export function drawMapEffects(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  w: number,
  h: number,
  items: readonly MapFx[],
  now: number,
  reduced: boolean
) {
  ctx.save();
  ctx.textAlign = 'center';
  ctx.lineJoin = 'round';
  const quiet = reduced || level === 1;
  let banners = 0;
  for (let i = items.length - 1; i >= 0; i--) {
    const f = items[i];
    const t = (now - f.startedAt) / (f.duration ?? 650);
    if (t < 0 || t >= 1) continue;
    const k = f.kind,
      p = quiet ? 0.4 : 1 - (1 - t) ** 3;
    const x = (f.x + 0.5 - cam.cx) * cam.zoom + w / 2,
      y = (f.y + 0.5 - cam.cy) * cam.zoom + h / 2;
    const alpha = Math.min(1, (1 - t) * 2) * (f.local || f.banner ? 1 : 0.76);
    ctx.globalAlpha = alpha;
    ctx.lineWidth = 2;
    const ring = (cx: number, cy: number, r: number, color: string) => {
      ctx.strokeStyle = color;
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, tau);
      ctx.stroke();
    };
    if (f.banner && banners < 2) {
      const cy = 42 + 48 * banners++,
        cx = w / 2;
      const half = Math.min(w * 0.46, 190);
      ctx.fillStyle = '#0c1628ed';
      ctx.fillRect(cx - half, cy - 18, 2 * half, 38);
      ctx.fillStyle = f.color;
      ctx.fillRect(cx - half, cy + 18, half, 2);
      ctx.fillStyle = f.accent ?? f.color;
      ctx.fillRect(cx, cy + 18, half, 2);
      for (const side of [-1, 1]) {
        const color = side < 0 ? f.color : (f.accent ?? f.color);
        const dx = cx + side * (half - 20);
        if (k === 'alliance') ring(cx + side * (6 + (half - 30) * (1 - p)), cy, 10, color);
        else {
          ctx.fillStyle = color;
          ctx.beginPath();
          ctx.moveTo(dx - 8, cy - 9);
          ctx.lineTo(dx + 8, cy - 9);
          ctx.lineTo(dx + 7, cy + 4);
          ctx.lineTo(dx, cy + 10);
          ctx.lineTo(dx - 7, cy + 4);
          ctx.closePath();
          ctx.fill();
        }
      }
      let title = f.text;
      if (k === 'settlement' && f.amount !== undefined) {
        const amount = Math.round((f.amount ?? 0) * (quiet ? 1 : p));
        title = '決算  ' + (amount > 0 ? '+' : '') + amount.toLocaleString() + ' ' + title;
      }
      ctx.font = 'bold 15px "Yu Gothic UI",sans-serif';
      ctx.fillStyle = '#fff';
      ctx.fillText(title, cx, cy + 5, Math.max(1, half * 2 - 70));
    }
    if (f.banner && k !== 'extinct' && k !== 'victory') continue;
    if (x < -80 || y < -80 || x > w + 80 || y > h + 80) continue;
    const r = Math.max(5, cam.zoom / 2);
    const start = Math.min(r, 16);
    const end = k === 'wave' || k === 'victory'
      ? MAX_RING_RADIUS
      : Math.min(32, start + Math.max(12, cam.zoom));
    const radius = start + (end - start) * p;
    ctx.strokeStyle = f.color;
    if (k === 'error' || k === 'guard') {
      const size = r + (k === 'guard' ? 14 * (1 - p) : 1);
      ctx.strokeRect(
        x - size + (k === 'error' && !quiet ? 3 * Math.sin(t * tau * 3) : 0),
        y - size,
        size * 2,
        size * 2
      );
      if (k === 'guard' && !quiet) ctx.strokeRect(x - r, y - r, r * 2, r * 2);
    } else if (k === 'front') {
      const heat = f.strength ?? 1;
      ctx.globalAlpha = alpha * (0.4 + 0.1 * heat);
      ctx.lineWidth = 1 + heat * 0.6;
      ctx.strokeStyle = '#ff763a';
      if (f.edges) {
        const half = cam.zoom / 2;
        ctx.beginPath();
        if (f.edges & 1) {
          ctx.moveTo(x - half, y - half);
          ctx.lineTo(x - half, y + half);
        }
        if (f.edges & 2) {
          ctx.moveTo(x + half, y - half);
          ctx.lineTo(x + half, y + half);
        }
        if (f.edges & 4) {
          ctx.moveTo(x - half, y - half);
          ctx.lineTo(x + half, y - half);
        }
        if (f.edges & 8) {
          ctx.moveTo(x - half, y + half);
          ctx.lineTo(x + half, y + half);
        }
        ctx.stroke();
      }
    } else if (k === 'damage' && !quiet) {
      ctx.strokeStyle = '#fff2bf';
      ctx.beginPath();
      ctx.moveTo(x - r, y - r);
      ctx.lineTo(x + 2, y - 2);
      ctx.lineTo(x - 2, y + 2);
      ctx.lineTo(x + r, y + r);
      ctx.stroke();
    } else if (k !== 'loss' && k !== 'extinct') {
      if (k === 'core') {
        ctx.beginPath();
        for (let j = 0; j <= 6; j++)
          ctx.lineTo(x + Math.cos((j * tau) / 6) * r * 1.4, y + Math.sin((j * tau) / 6) * r * 1.4);
        ctx.stroke();
      }
      if (k === 'support') ring(x, y, radius * 0.72, f.accent ?? '#fff');
      if (k === 'capture' || k === 'supply' || k === 'peace') {
        ctx.fillStyle = f.color;
        ctx.globalAlpha = alpha * 0.6;
        ctx.fillRect(x - r * p, y - r * p, 2 * r * p, 2 * r * p);
        ctx.globalAlpha = alpha;
      }
      ring(x, y, radius, f.color);
    }
    if (
      !quiet &&
      (k === 'capture' ||
        k === 'development' ||
        k === 'damage' ||
        k === 'front' ||
        k === 'extinct' ||
        k === 'loss' ||
        k === 'victory')
    ) {
      const count =
        (k === 'front' ? 2 + (f.strength ?? 1) : k === 'extinct' ? 22 : 7) * (level === 3 ? 2 : 1);
      for (let j = 0; j < count; j++) {
        const angle = 2.4 * j + f.x;
        const u = k === 'front' ? (t * 4 + j * 0.31) % 1 : p;
        const d = r + u * (9 + (j % 5) * 4);
        ctx.fillStyle =
          k === 'capture'
            ? (f.accent ?? '#fff')
            : k === 'front' || k === 'damage'
              ? '#ffbd56'
              : f.color;
        const px = x + Math.cos(angle) * d;
        const py =
          k === 'development' ? y - u * 38 - (j % 4) * 3 : y + Math.sin(angle) * d + u * u * 6;
        if (k === 'capture' || k === 'extinct') {
          ctx.beginPath();
          ctx.moveTo(px, py - 3);
          ctx.lineTo(px + 4, py + (j % 3));
          ctx.lineTo(px - 2, py + 3);
          ctx.closePath();
          ctx.fill();
        } else ctx.fillRect(px, py, 2 + (j % 3), 2);
      }
    }
    if (f.text && !f.banner) {
      const ty = y - 10 - p * 28;
      ctx.font = '800 13px "Segoe UI","Yu Gothic UI",sans-serif';
      ctx.lineWidth = 3;
      ctx.strokeStyle = '#09101ef0';
      ctx.strokeText(f.text, x, ty);
      ctx.fillStyle = '#fde047';
      ctx.fillText(f.text, x, ty);
    }
  }
  ctx.restore();
}
