import { SeaSupplySupport } from './diplomacy';
import {
  CELL_BYTES,
  MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
} from './protocol';

/** セルごとの包囲経過状態（サーバー /api/board/encirclement 同期用） */
export interface EncirclementTicksEntry {
  ownerFactionId: number;
  ticks: number;
}

export type EncirclementTicksMap = Map<number, EncirclementTicksEntry>;

/** 陥落無効・包囲攻撃ボーナス有効時に表示する成立包囲セル（cellIdx -> ownerFactionId、経過Tickを持たない） */
export type EncirclementActiveMap = Map<number, number>;

/** API 応答の active_cells [[cellIdx, ownerFactionId], ...] から表示用マップを構築する */
export function buildEncirclementActiveMap(
  cells: ReadonlyArray<readonly [number, number]> | undefined | null
): EncirclementActiveMap {
  const map: EncirclementActiveMap = new Map();
  if (!cells || cells.length === 0) return map;
  for (let i = 0; i < cells.length; i++) {
    const entry = cells[i];
    if (!entry || entry.length < 2) continue;
    const idx = Math.trunc(entry[0]);
    const ownerFactionId = Math.trunc(entry[1]);
    if (idx >= 0 && ownerFactionId > 0) {
      map.set(idx, ownerFactionId);
    }
  }
  return map;
}

/** セル更新後の 8B バイナリを確認し、所有勢力変化・海化・中核化が起きたセルの成立包囲表示エントリを削除する */
export function pruneEncirclementActiveOnCellBytes(
  map: EncirclementActiveMap | undefined | null,
  cellIdx: number,
  cellBytes: Uint8Array<ArrayBufferLike>,
  byteOffset: number
): boolean {
  if (!map || map.size === 0) return false;
  const ownerFactionId = map.get(cellIdx);
  if (ownerFactionId === undefined) return false;
  const isLand = (cellBytes[byteOffset] & 0x01) !== 0;
  const isCore = (cellBytes[byteOffset + 3] & 0x01) !== 0;
  const nextOwner = cellBytes[byteOffset + 4] | (cellBytes[byteOffset + 5] << 8);
  if (!isLand || isCore || nextOwner !== ownerFactionId) {
    return map.delete(cellIdx);
  }
  return false;
}

/** API 応答の疎配列 [[cellIdx, ownerFactionId, ticks], ...] からマップを構築する */
export function buildEncirclementTicksMap(
  cells: ReadonlyArray<readonly [number, number, number]> | undefined | null
): EncirclementTicksMap {
  const map: EncirclementTicksMap = new Map();
  if (!cells || cells.length === 0) return map;
  for (let i = 0; i < cells.length; i++) {
    const entry = cells[i];
    if (!entry || entry.length < 3) continue;
    const idx = Math.trunc(entry[0]);
    const ownerFactionId = Math.trunc(entry[1]);
    const ticks = Math.trunc(entry[2]);
    if (idx >= 0 && ownerFactionId > 0 && ticks > 0) {
      map.set(idx, { ownerFactionId, ticks });
    }
  }
  return map;
}

/** 指定セルの包囲経過 Tick 数を取得する（所有者一致時のみ有効） */
export function getCellEncirclementTicks(
  map: ReadonlyMap<number, EncirclementTicksEntry> | undefined | null,
  cellIdx: number,
  expectedOwnerFactionId: number
): number {
  if (!map || expectedOwnerFactionId <= 0) return 0;
  const entry = map.get(cellIdx);
  if (!entry || entry.ownerFactionId !== expectedOwnerFactionId) return 0;
  return Math.max(0, Math.trunc(entry.ticks));
}

/** セル更新後の 8B バイナリを確認し、所有勢力変化・海化・中核化が起きたセルの包囲経過エントリを削除する */
export function pruneEncirclementTicksOnCellBytes(
  map: EncirclementTicksMap | undefined | null,
  cellIdx: number,
  cellBytes: Uint8Array<ArrayBufferLike>,
  byteOffset: number
): boolean {
  if (!map || map.size === 0) return false;
  const entry = map.get(cellIdx);
  if (!entry) return false;
  const isLand = (cellBytes[byteOffset] & 0x01) !== 0;
  const isCore = (cellBytes[byteOffset + 3] & 0x01) !== 0;
  const nextOwner = cellBytes[byteOffset + 4] | (cellBytes[byteOffset + 5] << 8);
  if (!isLand || isCore || nextOwner !== entry.ownerFactionId) {
    return map.delete(cellIdx);
  }
  return false;
}

/**
 * 包囲経過 Tick 数に応じた実効包囲攻撃ボーナス割引率（%）を算出する。
 * サーバー側 `effective_encirclement_discount_pct` と完全同一の計算式。
 */
export function computeEffectiveEncirclementDiscountPct(
  maxDiscountPct: number,
  elapsedTicks: number,
  captureTicks: number
): number {
  const maxPct = Math.min(
    MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
    Math.max(0, Math.trunc(maxDiscountPct))
  );
  if (maxPct <= 0) return 0;
  const reqTicks = Math.max(0, Math.trunc(captureTicks));
  if (reqTicks === 0) return maxPct;
  const ticks = Math.max(0, Math.trunc(elapsedTicks));
  if (reqTicks <= 1 || ticks <= 0) return 0;
  const denom = reqTicks - 1;
  if (ticks >= denom) return maxPct;
  const scaled = Math.floor((maxPct * ticks + Math.floor(denom / 2)) / denom);
  return Math.min(maxPct, scaled);
}

/** 割引対象マスの生コスト合計と加重合計（Σ raw_cost * (100 - pct)）から割引後合計 AP を算出する（0 は 0、1 以上は最小 1 AP） */
export function applyWeightedAttackDiscountTotal(
  rawCostSum: number,
  netCostX100Sum: number
): number {
  if (rawCostSum <= 0) {
    return 0;
  }
  const rounded = Math.floor((Math.max(0, Math.trunc(netCostX100Sum)) + 50) / 100);
  return Math.max(1, rounded);
}

/** 攻撃ボーナス（コスト割引%）を合計消費 AP に適用する（0 は 0、1 以上は最小 1 AP） */
export function applyAttackDiscountTotal(totalCost: number, discountPct: number): number {
  const clampedPct = Math.min(
    MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
    Math.max(0, Math.trunc(discountPct))
  );
  if (totalCost <= 0) {
    return 0;
  }
  const intTotal = Math.trunc(totalCost);
  if (clampedPct <= 0 || intTotal <= 1) {
    return intTotal;
  }
  return applyWeightedAttackDiscountTotal(intTotal, intTotal * (100 - clampedPct));
}

/** 攻撃ボーナス（コスト割引%）を単一マスの消費 AP に適用する（最小 1 AP） */
export function applyAttackDiscount(cost: number, discountPct: number): number {
  return Math.min(65535, applyAttackDiscountTotal(cost, discountPct));
}

/** 全勢力の戦争ペア一覧から 勢力ID -> 戦争相手勢力ID集合 のマップを構築する */
export function buildWarAdjacencyMap(
  allWarPairs: ReadonlyArray<readonly [number, number]> | undefined
): Map<number, Set<number>> {
  const map = new Map<number, Set<number>>();
  if (!allWarPairs || allWarPairs.length === 0) {
    return map;
  }
  for (let i = 0; i < allWarPairs.length; i++) {
    const pair = allWarPairs[i];
    const a = pair[0];
    const b = pair[1];
    if (a <= 0 || b <= 0 || a === b) continue;
    let setA = map.get(a);
    if (!setA) {
      setA = new Set<number>();
      map.set(a, setA);
    }
    setA.add(b);
    let setB = map.get(b);
    if (!setB) {
      setB = new Set<number>();
      map.set(b, setB);
    }
    setB.add(a);
  }
  return map;
}

/** 50x50 チャンク単位の沿岸セルバケット（海越え最寄り沿岸探索の距離枝刈り用） */
interface CoastalChunkBucket {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
  cells: number[];
}

const COASTAL_BUCKET_CHUNK_SIZE = 50;
const COASTAL_BUCKET_MIN_CELLS = 64;

/** 50x50 チャンク単位の勢力領土・中核セル位置の読み取りスナップショット */
export interface FactionChunkIndexSnapshot {
  chunkSize: number;
  chunksX: number;
  factionChunks: ReadonlyMap<number, ReadonlySet<number>>;
  factionCoreChunks: ReadonlyMap<number, ReadonlySet<number>>;
}

/** 海域ラベリングと勢力別発進港海域の簡易キャッシュ（同一盤面スナップショット内で再利用） */
export interface EncirclementScanCache {
  /** 探索量の回帰検証用 */
  onSupplyVisit?: () => void;
  onEncirclementVisit?: () => void;
  onInitialSupplyComplete?: () => void;
  /** 確定盤面の自領 inspect 専用。仮想塗りや補給条件が異なる探索には渡さない。 */
  alliedSupply?: Map<number, { group: SupplyGroup; dependencies: Set<number>; keys: Set<number> }>;
  inspectIsolation?: { factionId: number; dependencies: Set<number>; keys: Set<number> };
  boardWidth: number;
  boardHeight: number;
  seaRegionId: Int32Array | null;
  hasSea: boolean;
  /** 勢力ID -> 中核から陸続きの沿岸が4近傍で接する海域ID集合 */
  portSeasByFaction: Map<number, Set<number>>;
  /** 勢力ID -> 中核セルインデックス配列（仮想所有上書き時の再BFS開始点） */
  coreIndicesByFaction: Map<number, number[]>;
  /** 勢力ID -> 中核から8近傍連結で到達可能な自勢力セル集合 */
  coreConnectedCellsByFaction: Map<number, Set<number>>;
  /** 勢力ID -> (海域ID -> その海域に4近傍で接する自勢力沿岸セルインデックス配列) */
  coastalCellsByFaction: Map<number, Map<number, number[]>>;
  /** 勢力ID -> (海域ID -> 50x50チャンク別に分割された沿岸セルバケット配列) */
  coastalBucketsByFaction?: Map<number, Map<number, CoastalChunkBucket[]>>;
  /** 再利用する BFS 訪問スタンプ配列（盤面サイズ変更時のみ再確保） */
  portSeaVisitMarks: Uint32Array | null;
  portSeaVisitStamp: number;
  /** isCellEncircled 用に再利用する訪問スタンプ配列（毎回 Set を確保しない） */
  cellVisitMarks: Uint32Array | null;
  cellVisitStamp: number;
  /** 仮想所有上書き時の勢力別発進港メモ（中核連結領土への影響キー集合が完全一致するときのみ再利用） */
  virtualPortSeasMemo: Map<number, { affectedKeys: number[]; seas: Set<number> }>;
  /** 任意: 勢力ごとの所有・中核チャンク索引を返すプロバイダ（設定時は全盤面走査を避けて対象チャンクのみ走査する） */
  resolveChunkIndex?: (
    rawCells: Uint8Array<ArrayBufferLike>,
    boardWidth: number,
    boardHeight: number
  ) => FactionChunkIndexSnapshot | null;
}

/** 一括選択見積もり等で先行ステップの仮想所有セル・滅亡勢力を包囲判定へ反映するための上書き情報 */
export interface VirtualOwnedOverride {
  keys: ReadonlySet<number>;
  factionId: number;
  /** keys のうち同盟国に帰属したマスの所有勢力 */
  alliedOwners?: ReadonlyMap<number, number>;
  extinctFactions?: ReadonlySet<number>;
}

export function createEncirclementScanCache(
  boardWidth: number,
  boardHeight: number = boardWidth
): EncirclementScanCache {
  return {
    boardWidth,
    boardHeight,
    seaRegionId: null,
    hasSea: false,
    portSeasByFaction: new Map<number, Set<number>>(),
    coreIndicesByFaction: new Map<number, number[]>(),
    coreConnectedCellsByFaction: new Map<number, Set<number>>(),
    coastalCellsByFaction: new Map<number, Map<number, number[]>>(),
    coastalBucketsByFaction: new Map<number, Map<number, CoastalChunkBucket[]>>(),
    portSeaVisitMarks: null,
    portSeaVisitStamp: 0,
    cellVisitMarks: null,
    cellVisitStamp: 0,
    virtualPortSeasMemo: new Map(),
  };
}

/** 盤面所有権の変化時に勢力別の海域キャッシュをまとめて無効化する */
export function clearEncirclementFactionCaches(cache: EncirclementScanCache | null | undefined): void {
  if (!cache) return;
  cache.alliedSupply = undefined;
  cache.inspectIsolation = undefined;
  cache.portSeasByFaction.clear();
  cache.coreIndicesByFaction.clear();
  cache.coreConnectedCellsByFaction.clear();
  cache.coastalCellsByFaction.clear();
  cache.coastalBucketsByFaction?.clear();
  cache.virtualPortSeasMemo.clear();
}

/** 単一勢力のみ海域キャッシュを無効化する（無関係な色変更や他勢力塗りで全勢力を破棄しない） */
export function clearEncirclementFactionCache(
  cache: EncirclementScanCache | null | undefined,
  factionId: number
): void {
  if (!cache || factionId <= 0) return;
  cache.alliedSupply?.forEach((entry, owner) => {
    if (entry.dependencies.has(factionId)) cache.alliedSupply?.delete(owner);
  });
  if (cache.inspectIsolation?.dependencies.has(factionId)) cache.inspectIsolation = undefined;
  cache.portSeasByFaction.delete(factionId);
  cache.coreIndicesByFaction.delete(factionId);
  cache.coreConnectedCellsByFaction.delete(factionId);
  cache.coastalCellsByFaction.delete(factionId);
  cache.coastalBucketsByFaction?.delete(factionId);
  cache.virtualPortSeasMemo.delete(factionId);
}

/** 盤面の海マス（4近傍連結成分）へ海域ID（1..N）を出力配列に採番し、海マス有無を返す */
export function labelSeaRegionsInto(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  outSeaRegionId: Int32Array | Uint32Array,
  boardHeight: number = boardWidth
): boolean {
  const total = boardWidth * boardHeight;
  const queue = new Int32Array(total);
  let nextSeaId = 0;

  for (let start = 0; start < total; start++) {
    if ((rawCells[start * CELL_BYTES] & 0x01) === 1 || outSeaRegionId[start] !== 0) {
      continue;
    }
    nextSeaId += 1;
    outSeaRegionId[start] = nextSeaId;
    let head = 0;
    let tail = 0;
    queue[tail++] = start;
    while (head < tail) {
      const idx = queue[head++];
      const x = idx % boardWidth;
      const y = (idx - x) / boardWidth;
      if (x > 0) {
        const nidx = idx - 1;
        if (outSeaRegionId[nidx] === 0 && (rawCells[nidx * CELL_BYTES] & 0x01) === 0) {
          outSeaRegionId[nidx] = nextSeaId;
          queue[tail++] = nidx;
        }
      }
      if (x + 1 < boardWidth) {
        const nidx = idx + 1;
        if (outSeaRegionId[nidx] === 0 && (rawCells[nidx * CELL_BYTES] & 0x01) === 0) {
          outSeaRegionId[nidx] = nextSeaId;
          queue[tail++] = nidx;
        }
      }
      if (y > 0) {
        const nidx = idx - boardWidth;
        if (outSeaRegionId[nidx] === 0 && (rawCells[nidx * CELL_BYTES] & 0x01) === 0) {
          outSeaRegionId[nidx] = nextSeaId;
          queue[tail++] = nidx;
        }
      }
      if (y + 1 < boardHeight) {
        const nidx = idx + boardWidth;
        if (outSeaRegionId[nidx] === 0 && (rawCells[nidx * CELL_BYTES] & 0x01) === 0) {
          outSeaRegionId[nidx] = nextSeaId;
          queue[tail++] = nidx;
        }
      }
    }
  }
  return nextSeaId > 0;
}

function ensureSeaRegions(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  boardHeight: number,
  cache: EncirclementScanCache
): { seaRegionId: Int32Array; hasSea: boolean } {
  if (cache.seaRegionId && cache.boardWidth === boardWidth && cache.boardHeight === boardHeight) {
    return { seaRegionId: cache.seaRegionId, hasSea: cache.hasSea };
  }
  const seaRegionId = new Int32Array(boardWidth * boardHeight);
  const hasSea = labelSeaRegionsInto(rawCells, boardWidth, seaRegionId, boardHeight);
  cache.boardWidth = boardWidth;
  cache.boardHeight = boardHeight;
  cache.seaRegionId = seaRegionId;
  cache.hasSea = hasSea;
  return { seaRegionId, hasSea: cache.hasSea };
}

function nextPortSeaVisitBuffer(
  cache: EncirclementScanCache,
  total: number
): { marks: Uint32Array; stamp: number } {
  if (!cache.portSeaVisitMarks || cache.portSeaVisitMarks.length !== total) {
    cache.portSeaVisitMarks = new Uint32Array(total);
    cache.portSeaVisitStamp = 0;
  }
  if (cache.portSeaVisitStamp >= 0xffffffff) {
    cache.portSeaVisitMarks.fill(0);
    cache.portSeaVisitStamp = 0;
  }
  cache.portSeaVisitStamp += 1;
  return { marks: cache.portSeaVisitMarks, stamp: cache.portSeaVisitStamp };
}

function runFactionPortSeasBfs(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  boardHeight: number,
  factionId: number,
  seaRegionId: Int32Array,
  coreIndices: readonly number[],
  marks: Uint32Array,
  stamp: number,
  excludedKeys: ReadonlySet<number> | null,
  recordConnectedCells: Set<number> | null
): Set<number> {
  const portSeas = new Set<number>();
  const queue: number[] = [];

  for (let i = 0; i < coreIndices.length; i++) {
    const idx = coreIndices[i];
    if (excludedKeys && excludedKeys.has(idx)) continue;
    marks[idx] = stamp;
    queue.push(idx);
    if (recordConnectedCells) recordConnectedCells.add(idx);
  }

  let head = 0;
  while (head < queue.length) {
    const idx = queue[head++];
    const x = idx % boardWidth;
    const y = (idx - x) / boardWidth;

    // 4近傍で接する海域を発進港海域として登録
    if (x > 0 && seaRegionId[idx - 1] > 0) portSeas.add(seaRegionId[idx - 1]);
    if (x + 1 < boardWidth && seaRegionId[idx + 1] > 0) portSeas.add(seaRegionId[idx + 1]);
    if (y > 0 && seaRegionId[idx - boardWidth] > 0) portSeas.add(seaRegionId[idx - boardWidth]);
    if (y + 1 < boardHeight && seaRegionId[idx + boardWidth] > 0) {
      portSeas.add(seaRegionId[idx + boardWidth]);
    }

    const minX = x > 0 ? x - 1 : 0;
    const maxX = x + 1 < boardWidth ? x + 1 : boardWidth - 1;
    const minY = y > 0 ? y - 1 : 0;
    const maxY = y + 1 < boardHeight ? y + 1 : boardHeight - 1;
    for (let ny = minY; ny <= maxY; ny++) {
      const rowStart = ny * boardWidth;
      for (let nx = minX; nx <= maxX; nx++) {
        const nidx = rowStart + nx;
        if (marks[nidx] === stamp) continue;
        if (excludedKeys && excludedKeys.has(nidx)) continue;
        const noff = nidx * CELL_BYTES;
        if (
          (rawCells[noff] & 0x01) === 1 &&
          (rawCells[noff + 4] | (rawCells[noff + 5] << 8)) === factionId
        ) {
          marks[nidx] = stamp;
          queue.push(nidx);
          if (recordConnectedCells) recordConnectedCells.add(nidx);
        }
      }
    }
  }

  return portSeas;
}

function getFactionPortSeas(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  boardHeight: number,
  factionId: number,
  seaRegionId: Int32Array,
  cache: EncirclementScanCache,
  virtualOwned?: VirtualOwnedOverride
): Set<number> {
  if (virtualOwned?.extinctFactions?.has(factionId)) {
    return new Set<number>();
  }
  const total = boardWidth * boardHeight;
  let basePortSeas = cache.portSeasByFaction.get(factionId);
  let coreIndices = cache.coreIndicesByFaction.get(factionId);
  let coreConnected = cache.coreConnectedCellsByFaction.get(factionId);

  if (!basePortSeas || !coreIndices || !coreConnected) {
    coreIndices = [];
    const chunkSnap = cache.resolveChunkIndex?.(rawCells, boardWidth, boardHeight) ?? null;
    if (chunkSnap) {
      const coreChunks = chunkSnap.factionCoreChunks.get(factionId);
      if (coreChunks && coreChunks.size > 0) {
        const cs = chunkSnap.chunkSize;
        const chunksX = chunkSnap.chunksX;
        for (const cid of coreChunks) {
          const cx = cid % chunksX;
          const cy = (cid - cx) / chunksX;
          const x0 = cx * cs;
          const y0 = cy * cs;
          const x1 = Math.min(boardWidth, x0 + cs);
          const y1 = Math.min(boardHeight, y0 + cs);
          for (let y = y0; y < y1; y++) {
            const rowBase = y * boardWidth;
            for (let x = x0; x < x1; x++) {
              const idx = rowBase + x;
              const off = idx * CELL_BYTES;
              if (
                (rawCells[off] & 0x01) === 1 &&
                (rawCells[off + 3] & 0x01) !== 0 &&
                (rawCells[off + 4] | (rawCells[off + 5] << 8)) === factionId
              ) {
                coreIndices.push(idx);
              }
            }
          }
        }
      }
    } else {
      for (let idx = 0; idx < total; idx++) {
        const off = idx * CELL_BYTES;
        if (
          (rawCells[off] & 0x01) === 1 &&
          (rawCells[off + 3] & 0x01) !== 0 &&
          (rawCells[off + 4] | (rawCells[off + 5] << 8)) === factionId
        ) {
          coreIndices.push(idx);
        }
      }
    }
    coreConnected = new Set<number>();
    const { marks, stamp } = nextPortSeaVisitBuffer(cache, total);
    basePortSeas = runFactionPortSeasBfs(
      rawCells,
      boardWidth,
      boardHeight,
      factionId,
      seaRegionId,
      coreIndices,
      marks,
      stamp,
      null,
      coreConnected
    );
    cache.coreIndicesByFaction.set(factionId, coreIndices);
    cache.coreConnectedCellsByFaction.set(factionId, coreConnected);
    cache.portSeasByFaction.set(factionId, basePortSeas);
  }

  const hasVirtual = Boolean(
    virtualOwned && virtualOwned.keys.size > 0 && virtualOwned.factionId > 0
  );
  if (!hasVirtual) {
    return basePortSeas;
  }

  // 仮想所有上書きが当該勢力自身の場合は除外対象ではないため基本キャッシュをそのまま返す
  if (virtualOwned!.factionId === factionId) {
    return basePortSeas;
  }

  // 仮想所有上書きが当該勢力の中核連結領土に影響しない場合はキャッシュをそのまま再利用する
  const affectedKeys: number[] = [];
  for (const idx of virtualOwned!.keys) {
    if (coreConnected.has(idx)) {
      affectedKeys.push(idx);
    }
  }
  if (affectedKeys.length === 0) {
    return basePortSeas;
  }
  if (affectedKeys.length > 1) {
    affectedKeys.sort((a, b) => a - b);
  }

  const memo = cache.virtualPortSeasMemo.get(factionId);
  if (
    memo &&
    memo.affectedKeys.length === affectedKeys.length &&
    memo.affectedKeys.every((k, i) => k === affectedKeys[i])
  ) {
    return memo.seas;
  }

  const { marks, stamp } = nextPortSeaVisitBuffer(cache, total);
  const seas = runFactionPortSeasBfs(
    rawCells,
    boardWidth,
    boardHeight,
    factionId,
    seaRegionId,
    coreIndices,
    marks,
    stamp,
    virtualOwned!.keys,
    null
  );
  cache.virtualPortSeasMemo.set(factionId, { affectedKeys, seas });
  return seas;
}

export function isCellCoastal4(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  x: number,
  y: number,
  boardHeight: number = boardWidth
): boolean {
  const idx = y * boardWidth + x;
  if ((rawCells[idx * CELL_BYTES] & 0x01) !== 1) return false;
  return (
    (x > 0 && (rawCells[(idx - 1) * CELL_BYTES] & 0x01) === 0) ||
    (x + 1 < boardWidth && (rawCells[(idx + 1) * CELL_BYTES] & 0x01) === 0) ||
    (y > 0 && (rawCells[(idx - boardWidth) * CELL_BYTES] & 0x01) === 0) ||
    (y + 1 < boardHeight && (rawCells[(idx + boardWidth) * CELL_BYTES] & 0x01) === 0)
  );
}

/** 指定勢力の沿岸マスを海域IDごとにグルーピングして取得・キャッシュする */
export function getFactionCoastalCellsBySea(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  factionId: number,
  cache: EncirclementScanCache,
  boardHeight: number = boardWidth
): Map<number, number[]> {
  const existing = cache.coastalCellsByFaction.get(factionId);
  if (existing) return existing;

  const bySea = new Map<number, number[]>();
  if (factionId <= 0 || boardWidth <= 0 || boardHeight <= 0) {
    cache.coastalCellsByFaction.set(factionId, bySea);
    return bySea;
  }
  const { seaRegionId, hasSea } = ensureSeaRegions(rawCells, boardWidth, boardHeight, cache);
  if (!hasSea) {
    cache.coastalCellsByFaction.set(factionId, bySea);
    return bySea;
  }

  const pushSeaCell = (sid: number, idx: number, seen: number[], seenLen: number): number => {
    if (sid <= 0) return seenLen;
    for (let i = 0; i < seenLen; i++) {
      if (seen[i] === sid) return seenLen;
    }
    seen[seenLen] = sid;
    let list = bySea.get(sid);
    if (!list) {
      list = [];
      bySea.set(sid, list);
    }
    list.push(idx);
    return seenLen + 1;
  };

  const total = boardWidth * boardHeight;
  const seenSeas = [0, 0, 0, 0];
  const scanCoastalCell = (idx: number, x: number, y: number): void => {
    const off = idx * CELL_BYTES;
    if ((rawCells[off] & 0x01) !== 1) return;
    const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
    if (fid !== factionId) return;
    let seenLen = 0;
    if (x > 0) seenLen = pushSeaCell(seaRegionId[idx - 1], idx, seenSeas, seenLen);
    if (x + 1 < boardWidth) seenLen = pushSeaCell(seaRegionId[idx + 1], idx, seenSeas, seenLen);
    if (y > 0) seenLen = pushSeaCell(seaRegionId[idx - boardWidth], idx, seenSeas, seenLen);
    if (y + 1 < boardHeight) pushSeaCell(seaRegionId[idx + boardWidth], idx, seenSeas, seenLen);
  };

  const chunkSnap = cache.resolveChunkIndex?.(rawCells, boardWidth, boardHeight) ?? null;
  if (chunkSnap) {
    const ownedChunks = chunkSnap.factionChunks.get(factionId);
    if (ownedChunks && ownedChunks.size > 0) {
      const cs = chunkSnap.chunkSize;
      const chunksX = chunkSnap.chunksX;
      for (const cid of ownedChunks) {
        const cx = cid % chunksX;
        const cy = (cid - cx) / chunksX;
        const x0 = cx * cs;
        const y0 = cy * cs;
        const x1 = Math.min(boardWidth, x0 + cs);
        const y1 = Math.min(boardHeight, y0 + cs);
        for (let y = y0; y < y1; y++) {
          const rowBase = y * boardWidth;
          for (let x = x0; x < x1; x++) {
            scanCoastalCell(rowBase + x, x, y);
          }
        }
      }
    }
  } else {
    for (let idx = 0; idx < total; idx++) {
      const x = idx % boardWidth;
      const y = (idx - x) / boardWidth;
      scanCoastalCell(idx, x, y);
    }
  }

  cache.coastalCellsByFaction.set(factionId, bySea);
  return bySea;
}

/** 指定セルが4近傍で海に接する沿岸の場合、接している海域ID配列（重複除去済み）を返す */
export function getCellAdjacentSeaRegions(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  x: number,
  y: number,
  cache: EncirclementScanCache,
  boardHeight: number = boardWidth
): number[] {
  if (boardWidth <= 0 || boardHeight <= 0 || x < 0 || y < 0 || x >= boardWidth || y >= boardHeight) {
    return [];
  }
  if (!isCellCoastal4(rawCells, boardWidth, x, y, boardHeight)) return [];
  const { seaRegionId, hasSea } = ensureSeaRegions(rawCells, boardWidth, boardHeight, cache);
  if (!hasSea) return [];
  const idx = y * boardWidth + x;
  const targetSeas: number[] = [];
  const pushTargetSea = (sid: number): void => {
    if (sid > 0 && !targetSeas.includes(sid)) {
      targetSeas.push(sid);
    }
  };
  if (x > 0) pushTargetSea(seaRegionId[idx - 1]);
  if (x + 1 < boardWidth) pushTargetSea(seaRegionId[idx + 1]);
  if (y > 0) pushTargetSea(seaRegionId[idx - boardWidth]);
  if (y + 1 < boardHeight) pushTargetSea(seaRegionId[idx + boardWidth]);
  return targetSeas;
}

/** 指定セルが4近傍で接する海域IDごとに、そのセルインデックスを `outBySea` へ登録する */
export function addCoastalCellBySea(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  x: number,
  y: number,
  cache: EncirclementScanCache,
  outBySea: Map<number, number[]>,
  boardHeight: number = boardWidth
): boolean {
  const targetSeas = getCellAdjacentSeaRegions(rawCells, boardWidth, x, y, cache, boardHeight);
  if (targetSeas.length === 0) return false;
  const idx = y * boardWidth + x;
  for (let i = 0; i < targetSeas.length; i++) {
    const sid = targetSeas[i];
    let list = outBySea.get(sid);
    if (!list) {
      list = [];
      outBySea.set(sid, list);
    }
    list.push(idx);
  }
  return true;
}

/**
 * 指定勢力が中核マスを1つでも所有しているか判定する（キャッシュ再利用）
 */
export function hasAnyFactionCore(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  boardHeight: number,
  factionId: number,
  cache: EncirclementScanCache
): boolean {
  if (factionId <= 0 || boardWidth <= 0 || boardHeight <= 0) return false;
  const cachedCores = cache.coreIndicesByFaction.get(factionId);
  if (cachedCores !== undefined) {
    return cachedCores.length > 0;
  }
  const chunkSnap = cache.resolveChunkIndex?.(rawCells, boardWidth, boardHeight) ?? null;
  if (chunkSnap) {
    const coreChunks = chunkSnap.factionCoreChunks.get(factionId);
    if (!coreChunks || coreChunks.size === 0) return false;
    return true;
  }
  const total = boardWidth * boardHeight;
  for (let idx = 0; idx < total; idx++) {
    const off = idx * CELL_BYTES;
    if (
      (rawCells[off] & 0x01) === 1 &&
      (rawCells[off + 3] & 0x01) !== 0 &&
      (rawCells[off + 4] | (rawCells[off + 5] << 8)) === factionId
    ) {
      return true;
    }
  }
  return false;
}

/**
 * 指定セル（自勢力陸地）が中核マスと8近傍で陸続きかを判定する
 */
export function isCellCoreConnected(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  boardHeight: number,
  x: number,
  y: number,
  factionId: number,
  cache: EncirclementScanCache
): boolean {
  if (
    factionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    x < 0 ||
    y < 0 ||
    x >= boardWidth ||
    y >= boardHeight
  ) {
    return false;
  }
  const idx = y * boardWidth + x;
  const off = idx * CELL_BYTES;
  if ((rawCells[off] & 0x01) !== 1) return false;
  if ((rawCells[off + 4] | (rawCells[off + 5] << 8)) !== factionId) return false;
  if ((rawCells[off + 3] & 0x01) !== 0) return true;
  const connected = ensureFactionCoreConnectedCells(
    rawCells as Uint8Array,
    boardWidth,
    boardHeight,
    factionId,
    cache
  );
  return connected.has(idx);
}

// Worker の確定外交表は更新ごとに参照が替わる。可変な仮取得用の表は登録しない。
type SupplyGroup = { dependencies: Set<number>; pairs: Map<string, readonly number[]> };
const supplyDependencies = new WeakMap<SeaSupplySupport, Map<number, SupplyGroup>>();
function sameSupplyGroup(a: SupplyGroup, b: SupplyGroup) {
  if (a.pairs.size !== b.pairs.size) return false;
  for (const [key, ids] of a.pairs) {
    const other = b.pairs.get(key);
    if (!other || ids.length !== other.length || ids.some((id, i) => other[i] !== id)) return false;
  }
  return true;
}
function supplyGroup(support: SeaSupplySupport | undefined, fid: number) {
  if (!support) return undefined;
  let index = supplyDependencies.get(support);
  if (!index) {
    index = new Map();
    for (const [pair, allies] of Object.entries(support)) {
      const [owner, enemy] = pair.split(':').map(Number);
      let group = index.get(owner);
      if (!group) index.set(owner, group = { dependencies: new Set([owner]), pairs: new Map() });
      group.pairs.set(pair, allies);
      const ids = group.dependencies;
      ids.add(enemy);
      for (const ally of allies) ids.add(ally);
    }
    supplyDependencies.set(support, index);
  }
  return index.get(fid);
}

export function supplyDependenciesFor(support: SeaSupplySupport | undefined, fid: number) {
  return supplyGroup(support, fid)?.dependencies;
}

/**
 * 指定セル群（自勢力陸地）から中核との陸路または発進港海域からの海上補給に到達できるか判定する
 */
type IsolationObserver = (
  owner: number, cells: readonly number[], seas: ReadonlySet<number>, enemies: ReadonlySet<number>
) => void;

interface SupplyView {
  hasVirtualCore?(fid: number): boolean;
  ownerAt(key: number): number;
  isCoreCell(key: number): boolean;
  onJointSupply(cells: number[], enemy: number, contacts: Set<number>): void;
}

/** 同盟・保護関係（平時含む owner:0）の領土経由補給グループを返す */
function alliedTransitFactions(
  owner: number,
  seaSupplySupport?: SeaSupplySupport
): readonly number[] | undefined {
  const list = seaSupplySupport?.[`${owner}:0`];
  return list && list.length >= 2 && list.includes(owner) ? list : undefined;
}

function isAnyCellSuppliedBfs(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  boardHeight: number,
  seeds: readonly number[],
  factionId: number,
  cache: EncirclementScanCache,
  extraCorePortSeas?: ReadonlySet<number>,
  extraSuppliedKeys?: ReadonlySet<number>,
  unsuppliedKeys?: Set<number>,
  onBfsVisit?: () => void,
  seaSupplySupport?: SeaSupplySupport,
  extraCorePortSeasByFaction?: ReadonlyMap<number, ReadonlySet<number>>,
  onIsolation?: IsolationObserver,
  planSupplied?: Set<number>,
  virtual?: SupplyView
): boolean {
  if (seeds.length === 0 || factionId <= 0) return false;
  // 仮想取得は同じ盤面でも補給経路が異なるため、確定盤面の正判定と分離する。
  let supplied = planSupplied;
  for (const idx of seeds) {
    if (virtual ? virtual.isCoreCell(idx) : (rawCells[idx * CELL_BYTES + 3] & 1) !== 0) return true;
  }
  const committed =
    !planSupplied && !virtual && !extraCorePortSeas && !extraSuppliedKeys && !extraCorePortSeasByFaction;
  const group = committed ? supplyGroup(seaSupplySupport, factionId) : undefined;
  if (group) {
    const entries = cache.alliedSupply ??= new Map();
    let entry = entries.get(factionId);
    if (entry?.group !== group) {
      // 同じ外交表の構造化複製でも、対象勢力の敵別資格が一致すれば探索済み成分を継承する。
      const keys = entry && sameSupplyGroup(entry.group, group) ? entry.keys : new Set<number>();
      entry = { group, dependencies: group.dependencies, keys };
      entries.set(factionId, entry);
    }
    supplied = entry.keys;
  }
  let pendingSeedCount = 0;
  for (let i = 0; i < seeds.length; i++) {
    const idx = seeds[i];
    if (supplied?.has(idx) || extraSuppliedKeys?.has(idx)) return true;
    if (!unsuppliedKeys?.has(idx)) pendingSeedCount++;
  }
  if (pendingSeedCount === 0) return false;
  // 中核が0マスの特殊状態は詰み防止のため既存領土を補給扱いとする
  if (!virtual?.hasVirtualCore?.(factionId) && !hasAnyFactionCore(rawCells, boardWidth, boardHeight, factionId, cache)) {
    return true;
  }
  const connected = ensureFactionCoreConnectedCells(
    rawCells as Uint8Array,
    boardWidth,
    boardHeight,
    factionId,
    cache
  );
  for (let i = 0; i < seeds.length; i++) {
    if (connected.has(seeds[i])) return true;
  }
  const { seaRegionId, hasSea } = ensureSeaRegions(rawCells, boardWidth, boardHeight, cache);
  const portSeas = hasSea
    ? getFactionPortSeas(rawCells, boardWidth, boardHeight, factionId, seaRegionId, cache)
    : null;
  const transitFids = alliedTransitFactions(factionId, seaSupplySupport);
  const transitSet = transitFids ? new Set(transitFids) : null;
  const hasAlliedTransit = Boolean(transitSet && transitSet.size >= 2);
  const hasAlliedSupport =
    hasSea &&
    Boolean(
      seaSupplySupport &&
        (committed ? group : Object.keys(seaSupplySupport).some((k) => k.startsWith(`${factionId}:`) && !k.endsWith(':0')))
    );
  const hasAnyPortSea =
    hasSea &&
    ((portSeas !== null && portSeas.size > 0) ||
      Boolean(extraCorePortSeas && extraCorePortSeas.size > 0) ||
      hasAlliedSupport || hasAlliedTransit || Boolean(onIsolation));
  const visitedAll = new Set<number>();
  // 非連結成分ごとに海域と隣接敵を独立して収集し、別成分の情報を合算しない
  for (let si = 0; si < seeds.length; si++) {
    const start = seeds[si];
    if (visitedAll.has(start) || unsuppliedKeys?.has(start)) continue;
    const compVisited: number[] = [start];
    visitedAll.add(start);
    const queue: number[] = [start];
    const contacts = virtual && hasAlliedSupport ? new Map<number, Set<number>>() : undefined;
    const touchedSeas = hasAlliedSupport || onIsolation ? new Set<number>() : null;
    const transitTouchedSeas = hasAlliedTransit && hasSea ? new Set<number>() : null;
    const adjacentEnemies = hasAlliedSupport || onIsolation ? new Set<number>() : null;
    let head = 0;
    while (head < queue.length) {
      const idx = queue[head++];
      const curOwner = virtual?.ownerAt(idx) ?? (rawCells[idx * CELL_BYTES + 4] | (rawCells[idx * CELL_BYTES + 5] << 8));
      const isOwn = curOwner === factionId;
      onBfsVisit?.();
      cache.onSupplyVisit?.();
      const cx = idx % boardWidth;
      const cy = (idx - cx) / boardWidth;
      if (hasAnyPortSea && isCellCoastal4(rawCells, boardWidth, cx, cy, boardHeight)) {
        const seas = getCellAdjacentSeaRegions(rawCells, boardWidth, cx, cy, cache, boardHeight);
        for (let i = 0; i < seas.length; i++) {
          const sid = seas[i];
          if (portSeas?.has(sid) || Boolean(extraCorePortSeas?.has(sid))) {
            // この探索で到達した同一勢力のマスは自国港への経路を共有する。
            if (planSupplied) for (const key of compVisited) planSupplied.add(key);
            return true;
          }
          if (touchedSeas && isOwn) touchedSeas.add(sid);
          if (transitTouchedSeas) transitTouchedSeas.add(sid);
        }
      }
      const minY = Math.max(0, cy - 1);
      const maxY = Math.min(boardHeight - 1, cy + 1);
      const minX = Math.max(0, cx - 1);
      const maxX = Math.min(boardWidth - 1, cx + 1);
      for (let ny = minY; ny <= maxY; ny++) {
        const rowBase = ny * boardWidth;
        for (let nx = minX; nx <= maxX; nx++) {
          const nidx = rowBase + nx;
          if (nidx === idx) continue;
          if (planSupplied?.has(nidx)) {
            for (const key of compVisited) planSupplied.add(key);
            return true;
          }
          if (connected.has(nidx) && planSupplied) {
            for (const key of compVisited) planSupplied.add(key);
          }
          if (extraSuppliedKeys?.has(nidx) || connected.has(nidx)) {
            return true;
          }
          const noff = nidx * CELL_BYTES;
          if ((rawCells[noff] & 0x01) !== 1) continue;
          const nfid = virtual?.ownerAt(nidx) ?? (rawCells[noff + 4] | (rawCells[noff + 5] << 8));
          if (nfid === factionId || transitSet?.has(nfid)) {
            if (virtual ? virtual.isCoreCell(nidx) : (rawCells[noff + 3] & 0x01) !== 0) {
              if (!virtual && supplied) for (const key of compVisited) supplied.add(key);
              return true;
            }
            if (!visitedAll.has(nidx) && (nfid !== factionId || !unsuppliedKeys?.has(nidx))) {
              visitedAll.add(nidx);
              if (nfid === factionId) compVisited.push(nidx);
              queue.push(nidx);
            }
          } else if (isOwn && adjacentEnemies && nfid !== 0) {
            adjacentEnemies.add(nfid);
            if (contacts) {
              let keys = contacts.get(nfid);
              if (!keys) contacts.set(nfid, keys = new Set());
              keys.add(nidx);
            }
          }
        }
      }
    }
    if (transitFids && transitTouchedSeas && transitTouchedSeas.size > 0) {
      for (let ti = 0; ti < transitFids.length; ti++) {
        const allyFid = transitFids[ti];
        if (allyFid === factionId) continue;
        const allyPortSeas = getFactionPortSeas(
          rawCells,
          boardWidth,
          boardHeight,
          allyFid,
          seaRegionId,
          cache
        );
        const allyVirtualPortSeas = extraCorePortSeasByFaction?.get(allyFid);
        for (const sid of transitTouchedSeas) {
          if (allyPortSeas.has(sid) || Boolean(allyVirtualPortSeas?.has(sid))) {
            if (!virtual && supplied) for (const key of compVisited) supplied.add(key);
            return true;
          }
        }
      }
    }
    if (touchedSeas && touchedSeas.size > 0 && adjacentEnemies && adjacentEnemies.size > 0 && seaSupplySupport) {
      const checkedAllies = new Set<number>();
      for (const efid of adjacentEnemies) {
        const allies = seaSupplySupport[`${factionId}:${efid}`];
        if (!allies) continue;
        for (let ai = 0; ai < allies.length; ai++) {
          const allyFid = allies[ai];
          if (allyFid === factionId || checkedAllies.has(allyFid)) continue;
          checkedAllies.add(allyFid);
          const allyPortSeas = getFactionPortSeas(
            rawCells,
            boardWidth,
            boardHeight,
            allyFid,
            seaRegionId,
            cache
          );
          const allyVirtualPortSeas = extraCorePortSeasByFaction?.get(allyFid);
          for (const sid of touchedSeas) {
            if (allyPortSeas.has(sid) || Boolean(allyVirtualPortSeas?.has(sid))) {
              if (contacts) virtual?.onJointSupply(compVisited, efid, contacts.get(efid)!);
              // 仮想盤面の共同港は敵接触付きの根拠だけに保存する。
              if (!virtual && supplied) for (const key of compVisited) supplied.add(key);
              return true;
            }
          }
        }
      }
    }
    if (touchedSeas && adjacentEnemies) onIsolation?.(factionId, compVisited, touchedSeas, adjacentEnemies);
    if (unsuppliedKeys) {
      for (let i = 0; i < compVisited.length; i++) {
        unsuppliedKeys.add(compVisited[i]);
      }
    }
  }
  return false;
}

/**
 * 指定セル（自勢力陸地）が補給（中核からの陸路または発進港からの海上補給）を受けているか判定する
 */
export function isCellSupplied(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  x: number,
  y: number,
  factionId: number,
  cache: EncirclementScanCache,
  boardHeight: number = boardWidth,
  extraCorePortSeas?: ReadonlySet<number>,
  extraSuppliedKeys?: ReadonlySet<number>,
  unsuppliedKeys?: Set<number>,
  onBfsVisit?: () => void,
  seaSupplySupport?: SeaSupplySupport,
  extraCorePortSeasByFaction?: ReadonlyMap<number, ReadonlySet<number>>,
  onIsolation?: IsolationObserver,
  planSupplied?: Set<number>,
  virtual?: SupplyView
): boolean {
  if (
    factionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    x < 0 ||
    y < 0 ||
    x >= boardWidth ||
    y >= boardHeight
  ) {
    return false;
  }
  const idx = y * boardWidth + x;
  const off = idx * CELL_BYTES;
  if ((rawCells[off] & 0x01) !== 1) return false;
  if ((virtual?.ownerAt(idx) ?? (rawCells[off + 4] | (rawCells[off + 5] << 8))) !== factionId) return false;
  return isAnyCellSuppliedBfs(
    rawCells,
    boardWidth,
    boardHeight,
    [idx],
    factionId,
    cache,
    extraCorePortSeas,
    extraSuppliedKeys,
    unsuppliedKeys,
    onBfsVisit,
    seaSupplySupport,
    extraCorePortSeasByFaction,
    onIsolation,
    planSupplied,
    virtual
  );
}

/**
 * 8近傍に補給済みの指定勢力セルが隣接しているか判定する
 */
export function hasSuppliedAdjacentFaction(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  x: number,
  y: number,
  factionId: number,
  cache: EncirclementScanCache,
  boardHeight: number = boardWidth,
  extraCorePortSeas?: ReadonlySet<number>,
  extraSuppliedKeys?: ReadonlySet<number>,
  seaSupplySupport?: SeaSupplySupport
): boolean {
  if (
    factionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    x < 0 ||
    y < 0 ||
    x >= boardWidth ||
    y >= boardHeight
  ) {
    return false;
  }
  const seeds: number[] = [];
  const minY = Math.max(0, y - 1);
  const maxY = Math.min(boardHeight - 1, y + 1);
  const minX = Math.max(0, x - 1);
  const maxX = Math.min(boardWidth - 1, x + 1);
  for (let ny = minY; ny <= maxY; ny++) {
    const rowBase = ny * boardWidth;
    for (let nx = minX; nx <= maxX; nx++) {
      if (nx === x && ny === y) continue;
      const nidx = rowBase + nx;
      if (extraSuppliedKeys?.has(nidx)) return true;
      const noff = nidx * CELL_BYTES;
      if (
        (rawCells[noff] & 0x01) === 1 &&
        (rawCells[noff + 4] | (rawCells[noff + 5] << 8)) === factionId
      ) {
        if ((rawCells[noff + 3] & 0x01) !== 0) return true;
        seeds.push(nidx);
      }
    }
  }
  return isAnyCellSuppliedBfs(
    rawCells,
    boardWidth,
    boardHeight,
    seeds,
    factionId,
    cache,
    extraCorePortSeas,
    extraSuppliedKeys,
    undefined,
    undefined,
    seaSupplySupport
  );
}

/**
 * 指定された空き地（または任意セル）が、自勢力の中核と陸続き（8近傍）で繋がる発進港と同じ海域に4近傍で接するか判定する。
 * `extraCorePortSeas` を渡すと、仮想取得・仮想中核化によって新たに開通した発進港海域も含める。
 */
export function hasOwnCoreConnectedSeaSupply(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  x: number,
  y: number,
  factionId: number,
  cache: EncirclementScanCache,
  boardHeight: number = boardWidth,
  extraCorePortSeas?: ReadonlySet<number>
): boolean {
  if (
    factionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    x < 0 ||
    y < 0 ||
    x >= boardWidth ||
    y >= boardHeight
  ) {
    return false;
  }
  if (!isCellCoastal4(rawCells, boardWidth, x, y, boardHeight)) return false;
  const { seaRegionId, hasSea } = ensureSeaRegions(rawCells, boardWidth, boardHeight, cache);
  if (!hasSea) return false;
  const targetSeas = getCellAdjacentSeaRegions(rawCells, boardWidth, x, y, cache, boardHeight);
  if (targetSeas.length === 0) return false;
  const portSeas = getFactionPortSeas(
    rawCells,
    boardWidth,
    boardHeight,
    factionId,
    seaRegionId,
    cache
  );
  return targetSeas.some((sid) => portSeas.has(sid) || Boolean(extraCorePortSeas?.has(sid)));
}

/**
 * 指定勢力の中核連結セル集合をキャッシュへ遅延初期化して返す（既に構築済みなら再走査しない）。
 */
export function ensureFactionCoreConnectedCells(
  rawCells: Uint8Array,
  boardWidth: number,
  boardHeight: number,
  factionId: number,
  cache: EncirclementScanCache
): Set<number> {
  const existing = cache.coreConnectedCellsByFaction.get(factionId);
  if (existing) return existing;
  const { seaRegionId } = ensureSeaRegions(rawCells, boardWidth, boardHeight, cache);
  getFactionPortSeas(rawCells, boardWidth, boardHeight, factionId, seaRegionId, cache);
  return cache.coreConnectedCellsByFaction.get(factionId) ?? new Set<number>();
}

/**
 * 指定セルが4近傍で海に接する沿岸であり、かつ自勢力が同じ海域に4近傍で接する沿岸マスを持つ場合、
 * 対象セルからのチェビシェフ距離が最小となる自勢力沿岸マス群と、その距離を返す。
 * `extraCoastalCellsBySea` を渡すと、仮想所有マスやバッチ先行獲得マスの沿岸も合算して探索する。
 */
export function findNearestOverseasCoastalCells(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  x: number,
  y: number,
  myFactionId: number,
  cache: EncirclementScanCache,
  extraCoastalCellsBySea?: ReadonlyMap<number, readonly number[]>,
  boardHeight: number = boardWidth,
  allies?: readonly number[],
  firstCoreOwners?: ReadonlySet<number>
): { dist: number; ports: Array<{ x: number; y: number }> } | null {
  if (allies?.length) {
    let best = findNearestOverseasCoastalCells(rawCells, boardWidth, x, y, myFactionId, cache, extraCoastalCellsBySea, boardHeight, undefined, firstCoreOwners);
    for (const id of allies) {
      const next = findNearestOverseasCoastalCells(rawCells, boardWidth, x, y, id, cache, undefined, boardHeight, undefined, firstCoreOwners);
      if (next && (!best || next.dist < best.dist)) best = next;
      else if (next && best && next.dist === best.dist) best.ports = best.ports.concat(next.ports);
    }
    return best;
  }
  if (
    myFactionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    x < 0 ||
    y < 0 ||
    x >= boardWidth ||
    y >= boardHeight
  ) {
    return null;
  }
  const targetSeas = getCellAdjacentSeaRegions(rawCells, boardWidth, x, y, cache, boardHeight);
  if (targetSeas.length === 0) return null;

  const myBySea = getFactionCoastalCellsBySea(rawCells, boardWidth, myFactionId, cache, boardHeight);
  // 初中核から到達する港はプラン側の仮接続リストで探索する。
  if (firstCoreOwners?.has(myFactionId)) return null;
  const needsCoreCheck = hasAnyFactionCore(rawCells, boardWidth, boardHeight, myFactionId, cache);
  const coreConnected = needsCoreCheck
    ? ensureFactionCoreConnectedCells(
        rawCells as Uint8Array,
        boardWidth,
        boardHeight,
        myFactionId,
        cache
      )
    : null;
  let bestDist = Number.MAX_SAFE_INTEGER;
  const bestKeys = new Set<number>();

  const scanList = (list: readonly number[] | undefined, filterCoreConnected: boolean): void => {
    if (!list) return;
    for (let i = 0; i < list.length; i++) {
      const pIdx = list[i];
      if (filterCoreConnected && coreConnected && !coreConnected.has(pIdx)) continue;
      const px = pIdx % boardWidth;
      const py = (pIdx - px) / boardWidth;
      const d = Math.max(Math.abs(px - x), Math.abs(py - y));
      if (d < bestDist) {
        bestDist = d;
        bestKeys.clear();
        bestKeys.add(pIdx);
      } else if (d === bestDist) {
        bestKeys.add(pIdx);
      }
    }
  };

  const getCoastalBuckets = (sid: number, list: readonly number[]): CoastalChunkBucket[] => {
    if (!cache.coastalBucketsByFaction) {
      cache.coastalBucketsByFaction = new Map();
    }
    let factionBuckets = cache.coastalBucketsByFaction.get(myFactionId);
    if (!factionBuckets) {
      factionBuckets = new Map();
      cache.coastalBucketsByFaction.set(myFactionId, factionBuckets);
    }
    let buckets = factionBuckets.get(sid);
    if (buckets) return buckets;
    const chunksX = Math.ceil(boardWidth / COASTAL_BUCKET_CHUNK_SIZE);
    const byChunk = new Map<number, CoastalChunkBucket>();
    for (let i = 0; i < list.length; i++) {
      const pIdx = list[i];
      const px = pIdx % boardWidth;
      const py = (pIdx - px) / boardWidth;
      const cx = Math.floor(px / COASTAL_BUCKET_CHUNK_SIZE);
      const cy = Math.floor(py / COASTAL_BUCKET_CHUNK_SIZE);
      const cid = cy * chunksX + cx;
      let b = byChunk.get(cid);
      if (!b) {
        b = { x0: px, y0: py, x1: px, y1: py, cells: [pIdx] };
        byChunk.set(cid, b);
      } else {
        if (px < b.x0) b.x0 = px;
        if (px > b.x1) b.x1 = px;
        if (py < b.y0) b.y0 = py;
        if (py > b.y1) b.y1 = py;
        b.cells.push(pIdx);
      }
    }
    buckets = Array.from(byChunk.values());
    factionBuckets.set(sid, buckets);
    return buckets;
  };

  // 先行獲得の仮想沿岸は通常少数なので先に走査し、bestDist の上界を縮めてからチャンク枝刈りへ進む
  if (extraCoastalCellsBySea) {
    for (let i = 0; i < targetSeas.length; i++) {
      scanList(extraCoastalCellsBySea.get(targetSeas[i]), false);
    }
  }

  for (let i = 0; i < targetSeas.length; i++) {
    const sid = targetSeas[i];
    const list = myBySea.get(sid);
    if (!list || list.length === 0) continue;
    if (list.length < COASTAL_BUCKET_MIN_CELLS) {
      scanList(list, true);
      continue;
    }
    const buckets = getCoastalBuckets(sid, list);
    const ranked: Array<{ dist: number; bucket: CoastalChunkBucket }> = [];
    for (let bi = 0; bi < buckets.length; bi++) {
      const b = buckets[bi];
      const dx = x < b.x0 ? b.x0 - x : x > b.x1 ? x - b.x1 : 0;
      const dy = y < b.y0 ? b.y0 - y : y > b.y1 ? y - b.y1 : 0;
      const minDist = dx > dy ? dx : dy;
      if (minDist <= bestDist) {
        ranked.push({ dist: minDist, bucket: b });
      }
    }
    ranked.sort((a, b) => a.dist - b.dist);
    for (let ri = 0; ri < ranked.length; ri++) {
      if (ranked[ri].dist > bestDist) break;
      scanList(ranked[ri].bucket.cells, true);
    }
  }

  if (bestDist === Number.MAX_SAFE_INTEGER) {
    return null;
  }
  const ports: Array<{ x: number; y: number }> = [];
  for (const pIdx of bestKeys) {
    const px = pIdx % boardWidth;
    const py = (pIdx - px) / boardWidth;
    ports.push({ x: px, y: py });
  }
  return { dist: bestDist, ports };
}

/**
 * 隣接する交戦相手勢力集合が「同一の敵勢力」または「同じ敵同盟（対 owner 共同参戦支援関係）」
 * のみで構成されているか判定する。独立した別の敵が混ざっている場合は false を返す。
 */
export function areEnemiesSameFactionOrAlliance(
  owner: number,
  enemyFids: ReadonlySet<number>,
  seaSupplySupport?: SeaSupplySupport
): boolean {
  if (enemyFids.size === 0) return false;
  if (enemyFids.size === 1) return true;
  if (!seaSupplySupport) return false;
  for (const anchor of enemyFids) {
    const allies = seaSupplySupport[`${anchor}:${owner}`];
    if (!allies || allies.length === 0) continue;
    let allCovered = true;
    for (const other of enemyFids) {
      if (other !== anchor && !allies.includes(other)) {
        allCovered = false;
        break;
      }
    }
    if (allCovered) return true;
  }
  return false;
}

/**
 * 指定セルがサーバー側の `inspect_cell_encirclement_with_port_seas` と同一基準で
 * リアルタイム包囲状態にあるかを判定する。
 */
export function isCellEncircled(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  x: number,
  y: number,
  warAdjMap: ReadonlyMap<number, ReadonlySet<number>>,
  cache?: EncirclementScanCache,
  virtualOwned?: VirtualOwnedOverride,
  boardHeight: number = boardWidth,
  seaSupplySupport?: SeaSupplySupport,
  onCompleteComponent?: (cells: readonly number[]) => void
): boolean {
  if (
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    x < 0 ||
    y < 0 ||
    x >= boardWidth ||
    y >= boardHeight ||
    rawCells.length < boardWidth * boardHeight * CELL_BYTES
  ) {
    return false;
  }

  const hasVirtual = Boolean(
    virtualOwned && virtualOwned.keys.size > 0 && virtualOwned.factionId > 0
  );
  const startIdx = y * boardWidth + x;
  const startOff = startIdx * CELL_BYTES;
  if ((rawCells[startOff] & 0x01) === 0) return false;
  if (hasVirtual && virtualOwned!.keys.has(startIdx)) return false;
  if ((rawCells[startOff + 3] & 0x01) !== 0) return false; // 中核は包囲されない
  const owner = rawCells[startOff + 4] | (rawCells[startOff + 5] << 8);
  if (owner <= 0 || virtualOwned?.extinctFactions?.has(owner)) return false;

  const enemyFids = warAdjMap.get(owner);
  if (!enemyFids || enemyFids.size === 0) return false;

  const total = boardWidth * boardHeight;
  let cellMarks: Uint32Array | null = null;
  let cellStamp = 0;
  let visitedSet: Set<number> | null = null;
  if (cache) {
    if (!cache.cellVisitMarks || cache.cellVisitMarks.length !== total) {
      cache.cellVisitMarks = new Uint32Array(total);
      cache.cellVisitStamp = 0;
    }
    cache.cellVisitStamp = (cache.cellVisitStamp + 1) >>> 0;
    if (cache.cellVisitStamp === 0) {
      cache.cellVisitMarks.fill(0);
      cache.cellVisitStamp = 1;
    }
    cellMarks = cache.cellVisitMarks;
    cellStamp = cache.cellVisitStamp;
    cellMarks[startIdx] = cellStamp;
  } else {
    visitedSet = new Set<number>([startIdx]);
  }
  const queue: number[] = [startIdx];
  const seaAdjacentCells: number[] = [];
  const borderEnemyFids = new Set<number>();

  let head = 0;
  while (head < queue.length) {
    const idx = queue[head++];
    cache?.onEncirclementVisit?.();
    const cx = idx % boardWidth;
    const cy = (idx - cx) / boardWidth;

    const touchesSea =
      (cx > 0 && (rawCells[(idx - 1) * CELL_BYTES] & 0x01) === 0) ||
      (cx + 1 < boardWidth && (rawCells[(idx + 1) * CELL_BYTES] & 0x01) === 0) ||
      (cy > 0 && (rawCells[(idx - boardWidth) * CELL_BYTES] & 0x01) === 0) ||
      (cy + 1 < boardHeight && (rawCells[(idx + boardWidth) * CELL_BYTES] & 0x01) === 0);
    if (touchesSea) {
      seaAdjacentCells.push(idx);
    }

    const minX = cx > 0 ? cx - 1 : 0;
    const maxX = cx + 1 < boardWidth ? cx + 1 : boardWidth - 1;
    const minY = cy > 0 ? cy - 1 : 0;
    const maxY = cy + 1 < boardHeight ? cy + 1 : boardHeight - 1;
    for (let ny = minY; ny <= maxY; ny++) {
      const rowStart = ny * boardWidth;
      for (let nx = minX; nx <= maxX; nx++) {
        if (nx === cx && ny === cy) continue;
        const nidx = rowStart + nx;
        const noff = nidx * CELL_BYTES;
        if ((rawCells[noff] & 0x01) === 0) continue;
        const isVirt = hasVirtual && virtualOwned!.keys.has(nidx);
        const rawFid = rawCells[noff + 4] | (rawCells[noff + 5] << 8);
        const nfid = isVirt
          ? virtualOwned!.alliedOwners?.get(nidx) ?? virtualOwned!.factionId
          : virtualOwned?.extinctFactions?.has(rawFid)
            ? 0
            : rawFid;
        if (nfid === owner) {
          if (!isVirt && (rawCells[noff + 3] & 0x01) !== 0) {
            return false; // 中核と連結しているため非包囲
          }
          if (cellMarks) {
            if (cellMarks[nidx] !== cellStamp) {
              cellMarks[nidx] = cellStamp;
              queue.push(nidx);
            }
          } else if (!visitedSet!.has(nidx)) {
            visitedSet!.add(nidx);
            queue.push(nidx);
          }
        } else if (nfid > 0 && enemyFids.has(nfid)) {
          borderEnemyFids.add(nfid);
        } else {
          // 空き地または非戦争勢力に隣接しているため即座に非包囲
          return false;
        }
      }
    }
  }

  onCompleteComponent?.(queue);
  if (borderEnemyFids.size === 0) return false;
  if (!areEnemiesSameFactionOrAlliance(owner, borderEnemyFids, seaSupplySupport)) {
    return false;
  }

  if (seaAdjacentCells.length > 0) {
    const scanCache = cache ?? createEncirclementScanCache(boardWidth, boardHeight);
    const { seaRegionId, hasSea } = ensureSeaRegions(rawCells, boardWidth, boardHeight, scanCache);
    if (hasSea) {
      const touchedSeas = new Set<number>();
      for (let i = 0; i < seaAdjacentCells.length; i++) {
        const idx = seaAdjacentCells[i];
        const cx = idx % boardWidth;
        const cy = (idx - cx) / boardWidth;
        if (cx > 0 && seaRegionId[idx - 1] > 0) touchedSeas.add(seaRegionId[idx - 1]);
        if (cx + 1 < boardWidth && seaRegionId[idx + 1] > 0) touchedSeas.add(seaRegionId[idx + 1]);
        if (cy > 0 && seaRegionId[idx - boardWidth] > 0) {
          touchedSeas.add(seaRegionId[idx - boardWidth]);
        }
        if (cy + 1 < boardHeight && seaRegionId[idx + boardWidth] > 0) {
          touchedSeas.add(seaRegionId[idx + boardWidth]);
        }
      }
      if (touchedSeas.size > 0) {
        const portSeas = getFactionPortSeas(
          rawCells,
          boardWidth,
          boardHeight,
          owner,
          seaRegionId,
          scanCache,
          virtualOwned
        );
        for (const sid of touchedSeas) {
          if (portSeas.has(sid)) {
            return false; // 海上補給線ありのため非包囲
          }
        }
        if (seaSupplySupport) {
          const checkedAllies = new Set<number>();
          const transitFids = alliedTransitFactions(owner, seaSupplySupport);
          if (transitFids) {
            for (let j = 0; j < transitFids.length; j++) {
              const allyFid = transitFids[j];
              if (
                allyFid <= 0 ||
                allyFid === owner ||
                virtualOwned?.extinctFactions?.has(allyFid) ||
                checkedAllies.has(allyFid)
              ) {
                continue;
              }
              checkedAllies.add(allyFid);
              const allyPortSeas = getFactionPortSeas(
                rawCells,
                boardWidth,
                boardHeight,
                allyFid,
                seaRegionId,
                scanCache,
                virtualOwned
              );
              for (const sid of touchedSeas) {
                if (allyPortSeas.has(sid)) {
                  return false; // 平時含む同盟・保護関係の海上補給線ありのため非包囲
                }
              }
            }
          }
          for (const efid of borderEnemyFids) {
            const allies = seaSupplySupport[`${owner}:${efid}`];
            if (!allies || allies.length === 0) continue;
            for (let j = 0; j < allies.length; j++) {
              const allyFid = allies[j];
              if (
                allyFid <= 0 ||
                allyFid === owner ||
                virtualOwned?.extinctFactions?.has(allyFid) ||
                checkedAllies.has(allyFid)
              ) {
                continue;
              }
              checkedAllies.add(allyFid);
              const allyPortSeas = getFactionPortSeas(
                rawCells,
                boardWidth,
                boardHeight,
                allyFid,
                seaRegionId,
                scanCache,
                virtualOwned
              );
              for (const sid of touchedSeas) {
                if (allyPortSeas.has(sid)) {
                  return false; // 参戦同盟からの海上補給線ありのため非包囲
                }
              }
            }
          }
        }
      }
    }
  }

  return true;
}
