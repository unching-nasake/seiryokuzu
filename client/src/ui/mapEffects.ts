import {
  CELL_BYTES,
  PALETTE_HEX,
  type DiplomacyState,
  type FactionSummary,
} from '../shared/protocol';
import type { SharedBoardBuffers } from '../shared/sab';
import type { VisualChange } from '../shared/visualChange';
import type { CameraState } from '../renderer/glRenderer';
import type { EncirclementTicksMap } from '../shared/encirclement';

// 盤面全体に広がらないよう、大規模な演出も CSS ピクセルで制限する。
export const MAX_RING_RADIUS = 48;
export const levels = ['なし', '軽量', '標準', '豪華'];
const key = 'map-effect-level';
// 既存の「なし」(0) と互換性を保ち、再開時の強度だけ別に保存する。
const previousKey = 'map-effect-previous-level';
export let level = 2;
let previousLevel = 2;
try {
  const stored = localStorage.getItem(key);
  if (stored && /^[0-3]$/.test(stored)) level = Number(stored);
  const previous = localStorage.getItem(previousKey);
  if (previous && /^[1-3]$/.test(previous)) previousLevel = Number(previous);
} catch {
  /* 保存できない環境 */
}
const listeners = new Set<() => void>();
export function watchLevel(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}
export function setLevel(value: number) {
  if (!Number.isInteger(value) || !levels[value]) return;
  if (value === 0 && level > 0) previousLevel = level;
  level = value;
  for (const listener of listeners) listener();
  try {
    localStorage.setItem(key, String(value));
    if (!value) localStorage.setItem(previousKey, String(previousLevel));
  } catch {
    /* セッションのみ */
  }
}

export function setEffectsEnabled(enabled: boolean) {
  if (enabled !== (level > 0)) setLevel(enabled ? previousLevel : 0);
}

export interface MapFx {
  x: number;
  y: number;
  startedAt: number;
  color: string;
  text: string;
  kind?:
    | VisualChange['kind']
    | 'error'
    | 'support'
    | 'wave'
    | 'supply'
    | 'front'
    | 'war'
    | 'peace'
    | 'alliance'
    | 'settlement'
    | 'victory'
    | 'extinct';
  duration?: number;
  accent?: string;
  strength?: number;
  amount?: number;
  owner?: number;
  previous?: number;
  edges?: number;
  banner?: boolean;
  local?: boolean;
}
export const tint = (color?: number) => PALETTE_HEX[color ?? -1] ?? '#ffe690';
export function emit(list: MapFx[], item: MapFx) {
  if (!level) return;
  const limit = [0, 24, 80, 144][level];
  if (list.length >= limit) {
    const index = list.findIndex((f) => !f.banner && !f.local);
    if (index < 0 && !item.local && !item.banner) return;
    list.splice(Math.max(0, index), 1);
  }
  list.push(item);
}

export function boardChanges(
  list: MapFx[],
  changes: VisualChange[],
  transfers: number,
  cam: CameraState,
  width: number,
  height: number,
  now: number,
  buffers?: SharedBoardBuffers,
  diplomacy?: DiplomacyState
) {
  if (!level) return;
  const visible = changes.filter(
    (c) =>
      Math.abs(c.x + 0.5 - cam.cx) * cam.zoom < width / 2 + 24 &&
      Math.abs(c.y + 0.5 - cam.cy) * cam.zoom < height / 2 + 24
  );
  if (!visible.length) return;
  if (transfers >= 10) {
    const cells = visible.filter((c) => c.kind === 'capture' || c.kind === 'claim');
    if (cells.length) {
      const x = cells.reduce((s, c) => s + c.x, 0) / cells.length;
      const y = cells.reduce((s, c) => s + c.y, 0) / cells.length;
      emit(list, {
        x,
        y,
        kind: 'wave',
        color: tint(cells[0].color),
        text: '',
        startedAt: now,
        duration: 1050,
      });
    }
  }
  // 同じ画面区画の連続攻撃を一つの火花に集約する。
  const tiles = new Set<string>();
  const opponents = new Map<number, Set<number>>();
  if (diplomacy && level > 1 && visible.some((c) => c.kind === 'damage' || c.kind === 'capture')) {
    for (const { faction_a: a, faction_b: b } of diplomacy.wars) {
      if (!opponents.has(a)) opponents.set(a, new Set());
      if (!opponents.has(b)) opponents.set(b, new Set());
      opponents.get(a)!.add(b);
      opponents.get(b)!.add(a);
    }
  }
  for (const c of visible) {
    const { x, y, kind } = c;
    const color =
      kind === 'development' || kind === 'core'
        ? '#ffda67'
        : tint(kind === 'loss' ? c.oldColor : c.color);
    const base = { x, y, color, startedAt: now, text: '', owner: c.newFid, previous: c.oldFid };
    if (
      level > 1 &&
      (kind === 'damage' || kind === 'capture') &&
      (!diplomacy ||
        (kind === 'damage'
          ? opponents.has(c.newFid ?? 0)
          : opponents.get(c.newFid ?? 0)?.has(c.oldFid ?? 0)))
    ) {
      let edges = 0;
      if (buffers) {
        const { rawCells: raw, boardWidth: w, boardHeight: h } = buffers;
        const different = (nx: number, ny: number) => {
          if (nx < 0 || ny < 0 || nx >= w || ny >= h) return false;
          const i = (ny * w + nx) * CELL_BYTES + 4;
          const id = raw[i] | (raw[i + 1] << 8);
          return (
            id !== 0 && id !== c.newFid && (!diplomacy || opponents.get(c.newFid ?? 0)?.has(id))
          );
        };
        edges =
          (different(x - 1, y) ? 1 : 0) |
          (different(x + 1, y) ? 2 : 0) |
          (different(x, y - 1) ? 4 : 0) |
          (different(x, y + 1) ? 8 : 0);
      }
      const near = list.find(
        (f) =>
          f.kind === 'front' &&
          f.owner === c.newFid &&
          f.previous === c.oldFid &&
          now - f.startedAt < 2300 &&
          Math.hypot(x - f.x, y - f.y) * cam.zoom < 32
      );
      if (near)
        Object.assign(near, {
          x,
          y,
          edges,
          startedAt: now,
          strength: Math.min(5, (near.strength ?? 1) + 1),
        });
      else emit(list, { ...base, edges, kind: 'front', duration: 2400, strength: 1 });
    }
    const tile =
      kind + ':' + Math.floor((x * cam.zoom) / 24) + ':' + Math.floor((y * cam.zoom) / 24);
    if (tiles.has(tile) || tiles.size >= level * 8) continue;
    tiles.add(tile);
    emit(list, {
      ...base,
      kind,
      accent: tint(c.oldColor),
      duration: kind === 'core' ? 1100 : 760,
      text: kind === 'development' ? '開発 +' + c.amount : kind === 'core' ? '中核化' : '',
    });
  }
}

export function restoreSupply(
  list: MapFx[],
  prev: EncirclementTicksMap,
  next: EncirclementTicksMap,
  buffers: SharedBoardBuffers,
  now: number
) {
  const { boardWidth: w, rawCells: raw } = buffers;
  let n = 0;
  let sourceX = 0,
    sourceY = 0;
  for (const [idx, entry] of prev) {
    if (next.has(idx)) continue;
    const off = idx * CELL_BYTES;
    if ((raw[off + 4] | (raw[off + 5] << 8)) !== entry.ownerFactionId) continue;
    const x = idx % w,
      y = Math.floor(idx / w);
    if (!n) {
      sourceX = x;
      sourceY = y;
    }
    const delay = Math.min(600, Math.hypot(x - sourceX, y - sourceY) * 65);
    emit(list, {
      x,
      y,
      startedAt: now + delay,
      color: '#65ffdf',
      kind: 'supply',
      text: n ? '' : '補給復旧',
      duration: 800,
    });
    if (++n >= 32) break;
  }
}

export function diplomacyChanges(
  list: MapFx[],
  old: DiplomacyState,
  current: DiplomacyState,
  factions: FactionSummary[],
  now: number
) {
  let peace: [number, number] | undefined;
  const pair = (a: number, b: number, kind: 'peace' | 'alliance') => {
    const left = factions.find((f) => f.id === a),
      right = factions.find((f) => f.id === b);
    if (!left || !right) return;
    emit(list, {
      x: 0,
      y: 0,
      kind,
      banner: true,
      color: tint(left.color_id),
      accent: tint(right.color_id),
      text: left.name + (kind === 'peace' ? '　停戦　' : '　同盟成立　') + right.name,
      startedAt: now,
      duration: 2200,
    });
  };
  const known = new Set(old.truces.map((t) => t.faction_a + ':' + t.faction_b));
  for (const t of current.truces)
    if (!known.has(t.faction_a + ':' + t.faction_b)) {
      peace = [t.faction_a, t.faction_b];
      pair(t.faction_a, t.faction_b, 'peace');
      for (const f of list)
        if (
          f.kind === 'front' &&
          ((f.owner === t.faction_a && f.previous === t.faction_b) ||
            (f.owner === t.faction_b && f.previous === t.faction_a))
        ) {
          f.kind = 'peace';
          f.color = '#fff';
          f.startedAt = now;
          f.duration = 900;
        }
    }
  const members = new Map((old.alliances ?? []).map((a) => [a.id, new Set(a.members)]));
  for (const a of current.alliances ?? []) {
    const added = a.members.find((id) => id !== a.members[0] && !members.get(a.id)?.has(id));
    if (added) pair(a.members[0], added, 'alliance');
  }
  return peace;
}

export const pendingSettlement = new WeakMap<object, { id: number; points: number; at: number }>();
