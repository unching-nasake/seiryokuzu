import type { CameraState } from '../renderer/glRenderer';
import { PALETTE_HEX, type FactionClusterAnchor, type TimelapseWarSnapshotEntry } from './protocol';

export interface RenderTimelapseWarLinesParams {
  cam: CameraState;
  cssW: number;
  cssH: number;
  anchors: readonly FactionClusterAnchor[];
  wars: readonly TimelapseWarSnapshotEntry[];
}

export interface WarLineColor {
  stroke: string;
  arrow: string;
}

/**
 * 連番の戦争 ID が色相環で隣り合わないよう配色順を調整した高視認性パレット。
 * 暗色縁取り上で各交戦線を区別しやすくする。
 */
const WAR_LINE_PALETTE: readonly WarLineColor[] = [
  { stroke: '#f87171', arrow: '#fecaca' }, // 赤
  { stroke: '#22d3ee', arrow: '#a5f3fc' }, // シアン
  { stroke: '#facc15', arrow: '#fef08a' }, // 黄
  { stroke: '#c084fc', arrow: '#e9d5ff' }, // 紫
  { stroke: '#34d399', arrow: '#a7f3d0' }, // エメラルド
  { stroke: '#fb923c', arrow: '#fed7aa' }, // 橙
  { stroke: '#38bdf8', arrow: '#bae6fd' }, // スカイブルー
  { stroke: '#fb7185', arrow: '#fecdd3' }, // ローズ
  { stroke: '#a3e635', arrow: '#d9f99d' }, // ライム
  { stroke: '#e879f9', arrow: '#f5d0fe' }, // マゼンタ
  { stroke: '#818cf8', arrow: '#c7d2fe' }, // インディゴ
  { stroke: '#2dd4bf', arrow: '#99f6e4' }, // ティール
];

/**
 * 交戦線の色を決める。
 * 同じ戦争 (war_id) の交戦線は同色に揃え、war_id が無い旧データ・単独戦は勢力ペアから決定論的に割り当てる。
 */
export function resolveWarLineColor(war: Pick<TimelapseWarSnapshotEntry, 'a' | 'b' | 'war_id'>): WarLineColor {
  const len = WAR_LINE_PALETTE.length;
  let key: number;
  if (typeof war.war_id === 'number' && Number.isFinite(war.war_id)) {
    key = Math.abs(Math.trunc(war.war_id));
  } else {
    const lo = Math.min(war.a, war.b);
    const hi = Math.max(war.a, war.b);
    key = Math.abs(Math.imul(lo, 31) + Math.imul(hi, 17));
  }
  return WAR_LINE_PALETTE[key % len];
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
    const warColor = resolveWarLineColor(war);

    // 視認性を確保する暗色縁取り
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.quadraticCurveTo(mx, my, x2, y2);
    ctx.strokeStyle = 'rgba(15, 23, 42, 0.72)';
    ctx.lineWidth = baseWidth + 2.4;
    ctx.setLineDash([]);
    ctx.stroke();

    // 戦争ごとに色分けした交戦線ストローク
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.quadraticCurveTo(mx, my, x2, y2);
    ctx.globalAlpha = intensity > 0.4 ? 0.94 : 0.86;
    ctx.strokeStyle = warColor.stroke;
    ctx.lineWidth = baseWidth;
    ctx.setLineDash([7, 4]);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.globalAlpha = 1;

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

      ctx.strokeStyle = warColor.arrow;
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
