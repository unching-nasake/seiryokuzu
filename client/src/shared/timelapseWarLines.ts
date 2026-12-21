import type { CameraState } from '../renderer/glRenderer';
import { PALETTE_HEX, type FactionClusterAnchor, type TimelapseWarSnapshotEntry } from './protocol';

export interface RenderTimelapseWarLinesParams {
  cam: CameraState;
  cssW: number;
  cssH: number;
  anchors: readonly FactionClusterAnchor[];
  wars: readonly TimelapseWarSnapshotEntry[];
}

/**
 * タイムラプス再生時の交戦線を 2D オーバーレイ Canvas 上へ描画する（勢力名ラベルの下層に配置）。
 * 既に毎フレーム算出済みの FactionClusterAnchor[]（先頭＝最大連結クラスタ）を再利用するため盤面走査は発生しない。
 */
export function renderTimelapseWarLines2d(
  ctx: CanvasRenderingContext2D,
  params: RenderTimelapseWarLinesParams
): void {
  const { cam, cssW, cssH, anchors, wars } = params;
  if (wars.length === 0 || anchors.length === 0 || cssW <= 0 || cssH <= 0) {
    return;
  }

  // 各勢力のメイン領土（isPrimary 優先、なければ先頭の最大クラスタ）を主拠点とする
  const mainAnchorByFaction = new Map<number, FactionClusterAnchor>();
  for (let i = 0; i < anchors.length; i++) {
    const a = anchors[i];
    const prev = mainAnchorByFaction.get(a.factionId);
    if (!prev || (!prev.isPrimary && a.isPrimary)) {
      mainAnchorByFaction.set(a.factionId, a);
    }
  }

  const halfW = cssW * 0.5;
  const halfH = cssH * 0.5;
  const zoom = cam.zoom;
  const toScreenX = (wx: number) => (wx - cam.cx) * zoom + halfW;
  const toScreenY = (wy: number) => (wy - cam.cy) * zoom + halfH;

  ctx.save();
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';

  for (let i = 0; i < wars.length; i++) {
    const war = wars[i];
    const anchorA = mainAnchorByFaction.get(war.a);
    const anchorB = mainAnchorByFaction.get(war.b);
    if (!anchorA || !anchorB) {
      continue;
    }

    // 攻撃側が分かっている場合は攻撃側 -> 防衛側へ方向を揃える
    const fromAnchor = war.attacker === war.b ? anchorB : anchorA;
    const toAnchor = war.attacker === war.b ? anchorA : anchorB;

    const x1 = toScreenX(fromAnchor.centerX);
    const y1 = toScreenY(fromAnchor.centerY);
    const x2 = toScreenX(toAnchor.centerX);
    const y2 = toScreenY(toAnchor.centerY);

    // 画面外を大きく外れる線は描画スキップ
    const margin = 80;
    if (
      Math.max(x1, x2) < -margin ||
      Math.min(x1, x2) > cssW + margin ||
      Math.max(y1, y2) < -margin ||
      Math.min(y1, y2) > cssH + margin
    ) {
      continue;
    }

    const dx = x2 - x1;
    const dy = y2 - y1;
    const dist = Math.hypot(dx, dy);
    if (dist < 4) {
      continue;
    }

    // 複数ペアが重なりにくいよう決定論的な曲率方向で緩やかな二次ベジェ曲線を描く
    const sign = ((war.a * 31 + war.b * 17) & 1) === 0 ? 1 : -1;
    const curveOffset = Math.min(48, Math.max(10, dist * 0.16)) * sign;
    const mx = (x1 + x2) * 0.5 - (dy / dist) * curveOffset;
    const my = (y1 + y2) * 0.5 + (dx / dist) * curveOffset;

    const totalCaptures = Math.max(0, (war.a_captures ?? 0) + (war.b_captures ?? 0));
    const intensity = Math.min(1, Math.log10(totalCaptures + 1) / 2.5);
    const baseWidth = Math.max(1.5, Math.min(3.5, 1.6 + intensity * 1.6));

    // 視認性を確保する暗色縁取り
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.quadraticCurveTo(mx, my, x2, y2);
    ctx.strokeStyle = 'rgba(15, 23, 42, 0.72)';
    ctx.lineWidth = baseWidth + 2.4;
    ctx.setLineDash([]);
    ctx.stroke();

    // 赤〜橙系の交戦線ストローク
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.quadraticCurveTo(mx, my, x2, y2);
    ctx.strokeStyle = intensity > 0.4 ? 'rgba(248, 113, 113, 0.92)' : 'rgba(239, 68, 68, 0.84)';
    ctx.lineWidth = baseWidth;
    ctx.setLineDash([7, 4]);
    ctx.stroke();
    ctx.setLineDash([]);

    // 攻撃方向が明確な場合は曲線の中点 (t=0.5) に小さな矢尻を描画
    if (war.attacker === war.a || war.attacker === war.b) {
      const midX = 0.25 * x1 + 0.5 * mx + 0.25 * x2;
      const midY = 0.25 * y1 + 0.5 * my + 0.25 * y2;
      // 二次ベジェ t=0.5 の接線ベクトルは (x2 - x1, y2 - y1) と平行
      const angle = Math.atan2(dy, dx);
      const headLen = Math.max(6, Math.min(10, baseWidth * 3.2));
      const spread = Math.PI / 6;

      ctx.beginPath();
      ctx.moveTo(
        midX - Math.cos(angle - spread) * headLen,
        midY - Math.sin(angle - spread) * headLen
      );
      ctx.lineTo(midX + Math.cos(angle) * (headLen * 0.35), midY + Math.sin(angle) * (headLen * 0.35));
      ctx.lineTo(
        midX - Math.cos(angle + spread) * headLen,
        midY - Math.sin(angle + spread) * headLen
      );
      ctx.strokeStyle = 'rgba(15, 23, 42, 0.85)';
      ctx.lineWidth = baseWidth + 1.8;
      ctx.stroke();

      ctx.strokeStyle = '#fecaca';
      ctx.lineWidth = Math.max(1.4, baseWidth * 0.85);
      ctx.stroke();
    }
  }

  ctx.restore();
}

export interface RenderProtectorateLinesParams {
  cam: CameraState;
  cssW: number;
  cssH: number;
  anchors: readonly FactionClusterAnchor[];
  protectorates: ReadonlyArray<{ suzerain_faction_id: number; protectorate_faction_id: number }>;
  factionColorById?: ReadonlyMap<number, number>;
}

/**
 * 保護国マップモード (overlayMode === 6) 時に、宗主国 -> 保護国間の接続線を 2D オーバーレイ Canvas へ描画する。
 */
export function renderProtectorateLines2d(
  ctx: CanvasRenderingContext2D,
  params: RenderProtectorateLinesParams
): void {
  const { cam, cssW, cssH, anchors, protectorates, factionColorById } = params;
  if (protectorates.length === 0 || anchors.length === 0 || cssW <= 0 || cssH <= 0) {
    return;
  }

  const mainAnchorByFaction = new Map<number, FactionClusterAnchor>();
  for (let i = 0; i < anchors.length; i++) {
    const a = anchors[i];
    const prev = mainAnchorByFaction.get(a.factionId);
    if (!prev || (!prev.isPrimary && a.isPrimary)) {
      mainAnchorByFaction.set(a.factionId, a);
    }
  }

  const halfW = cssW * 0.5;
  const halfH = cssH * 0.5;
  const zoom = cam.zoom;
  const toScreenX = (wx: number) => (wx - cam.cx) * zoom + halfW;
  const toScreenY = (wy: number) => (wy - cam.cy) * zoom + halfH;

  ctx.save();
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';

  for (let i = 0; i < protectorates.length; i++) {
    const rel = protectorates[i];
    const fromAnchor = mainAnchorByFaction.get(rel.suzerain_faction_id);
    const toAnchor = mainAnchorByFaction.get(rel.protectorate_faction_id);
    if (!fromAnchor || !toAnchor) continue;

    const x1 = toScreenX(fromAnchor.centerX);
    const y1 = toScreenY(fromAnchor.centerY);
    const x2 = toScreenX(toAnchor.centerX);
    const y2 = toScreenY(toAnchor.centerY);

    const margin = 80;
    if (
      Math.max(x1, x2) < -margin ||
      Math.min(x1, x2) > cssW + margin ||
      Math.max(y1, y2) < -margin ||
      Math.min(y1, y2) > cssH + margin
    ) {
      continue;
    }

    const dx = x2 - x1;
    const dy = y2 - y1;
    const dist = Math.hypot(dx, dy);
    if (dist < 4) continue;

    const sign = ((rel.suzerain_faction_id * 19 + rel.protectorate_faction_id * 37) & 1) === 0 ? 1 : -1;
    const curveOffset = Math.min(44, Math.max(10, dist * 0.14)) * sign;
    const mx = (x1 + x2) * 0.5 - (dy / dist) * curveOffset;
    const my = (y1 + y2) * 0.5 + (dx / dist) * curveOffset;
    const colorId = factionColorById?.get(rel.suzerain_faction_id);
    const strokeColor =
      typeof colorId === 'number' && PALETTE_HEX[colorId] ? PALETTE_HEX[colorId] : '#a855f7';

    // 暗色縁取り
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.quadraticCurveTo(mx, my, x2, y2);
    ctx.strokeStyle = 'rgba(15, 23, 42, 0.78)';
    ctx.lineWidth = 4.6;
    ctx.setLineDash([]);
    ctx.stroke();

    // 宗主国カラーの破線ストローク
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.quadraticCurveTo(mx, my, x2, y2);
    ctx.strokeStyle = strokeColor;
    ctx.lineWidth = 2.4;
    ctx.setLineDash([8, 4]);
    ctx.stroke();
    ctx.setLineDash([]);

    // 宗主国 -> 保護国方向の矢尻を中点に描画
    const midX = 0.25 * x1 + 0.5 * mx + 0.25 * x2;
    const midY = 0.25 * y1 + 0.5 * my + 0.25 * y2;
    const angle = Math.atan2(dy, dx);
    const headLen = 8;
    const spread = Math.PI / 6;

    ctx.beginPath();
    ctx.moveTo(
      midX - Math.cos(angle - spread) * headLen,
      midY - Math.sin(angle - spread) * headLen
    );
    ctx.lineTo(midX + Math.cos(angle) * (headLen * 0.35), midY + Math.sin(angle) * (headLen * 0.35));
    ctx.lineTo(
      midX - Math.cos(angle + spread) * headLen,
      midY - Math.sin(angle + spread) * headLen
    );
    ctx.strokeStyle = 'rgba(15, 23, 42, 0.85)';
    ctx.lineWidth = 3.8;
    ctx.stroke();

    ctx.strokeStyle = '#ffffff';
    ctx.lineWidth = 1.8;
    ctx.stroke();
  }

  ctx.restore();
}
