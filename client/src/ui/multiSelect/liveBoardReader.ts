import { supportedDistance } from '../../shared/diplomacy';
import {
  cellKey,
  classifyBatchOwnedNeighbor,
  LiveBatchCellSnapshot,
  scanNearestCoreChebyshevDistWithCutoff,
} from '../../shared/multiPaint';
import { CELL_BYTES } from '../../shared/protocol';
import { sabLoadSeq, sabTrySnapshotRead, SharedBoardBuffers } from '../../shared/sab';
import {
  CHUNK_SIZE,
  findNearestOwnedDistanceInChunks,
  LogicChunkIndex,
} from '../../workers/logicChunkIndex';

const FAST_CORE_SCAN_MAX_RADIUS = 32;

/** ライブ盤面から指定セルの状態・近傍自領土・バッチ未反映マスの整合性を読み取る */
export function readLiveCellFromBuffers(
  buf: SharedBoardBuffers | null,
  x: number,
  y: number,
  myFactionId: number,
  batchOwnedKeys?: Set<number>,
  pendingReflectKeys?: Set<number>,
  pendingReflectCoresBySource?: Map<number, Array<{ x: number; y: number }>>,
  batchExpectedLayerByKey?: Map<number, number>,
  support?: import('../../shared/diplomacy').AllianceSupport,
  pendingSupportOwners?: Map<number, number>
): (LiveBatchCellSnapshot & { hasPendingBatchAdjacent: boolean }) | null {
  if (!buf) return null;
  const bw = buf.boardWidth;
  const bh = buf.boardHeight;
  if (x < 0 || y < 0 || x >= bw || y >= bh) return null;
  const snap = sabTrySnapshotRead(buf.ctrl, () => {
    const off = (y * bw + x) * CELL_BYTES;
    const raw = buf.rawCells;
    const target = raw[off + 4] | (raw[off + 5] << 8);
    let adjacent = false;
    let adjacentCore = false;
    let hasPendingBatchAdjacent = false;
    const staleOwnedKeys: number[] = [];
    const reflectedKeys: number[] = [];
    if (myFactionId > 0) {
      for (let dy = -1; dy <= 1; dy++) {
        const ny = y + dy;
        if (ny < 0 || ny >= bh) continue;
        for (let dx = -1; dx <= 1; dx++) {
          if (dx === 0 && dy === 0) continue;
          const nx = x + dx;
          if (nx < 0 || nx >= bw) continue;
          const nKey = cellKey(nx, ny, bw);
          const nOff = nKey * CELL_BYTES;
          const isLand = (raw[nOff] & 1) === 1;
          const nFid = isLand ? raw[nOff + 4] | (raw[nOff + 5] << 8) : 0;
          if (isLand && (nFid === myFactionId || (target !== 0 && support?.allies[target]?.includes(nFid)))) {
            adjacent = true;
            if ((raw[nOff + 3] & 0x01) !== 0) {
              adjacentCore = true;
            }
          } else if (batchOwnedKeys && batchOwnedKeys.has(nKey)) {
            const neighborState = classifyBatchOwnedNeighbor(
              isLand,
              nFid,
              myFactionId,
              Boolean(pendingReflectKeys?.has(nKey))
            );
            if (neighborState === 'pending_adjacent') {
              // 差分フレーム未反映の間のみ同一バッチ内の仮隣接として扱う
              hasPendingBatchAdjacent = true;
            } else if (neighborState === 'stale') {
              // 他勢力へ奪い返された先行マスはバッチ所有集合から除外する
              staleOwnedKeys.push(nKey);
            }
          }
        }
      }
      if (pendingReflectKeys && pendingReflectKeys.size > 0) {
        for (const pk of pendingReflectKeys) {
          const pOff = pk * CELL_BYTES;
          const expectedLayer = batchExpectedLayerByKey?.get(pk) ?? 1;
          if (
            pOff + CELL_BYTES <= raw.length &&
            (raw[pOff] & 1) === 1 &&
            (raw[pOff + 4] | (raw[pOff + 5] << 8)) === myFactionId &&
            raw[pOff + 2] >= expectedLayer
          ) {
            reflectedKeys.push(pk);
          }
        }
      }
      // 同盟国の取得は自国の仮隣接にせず、実際の帰属が届いた時点で再判定する。
      if (pendingSupportOwners?.size) {
        for (const [key, owner] of pendingSupportOwners) {
          const off = key * CELL_BYTES;
          if ((raw[off] & 1) && (raw[off + 4] | (raw[off + 5] << 8)) === owner) {
            reflectedKeys.push(key);
          }
        }
      }
    }
    return {
      terrain: raw[off] & 1,
      colorId: raw[off + 1] & 0xff,
      layers: raw[off + 2],
      isCore: (raw[off + 3] & 0x01) !== 0,
      factionId: raw[off + 4] | (raw[off + 5] << 8),
      adjacent,
      adjacentCore,
      hasPendingBatchAdjacent,
      staleOwnedKeys,
      reflectedKeys,
    };
  });
  if (!snap.ok) return null;
  if (batchOwnedKeys && snap.value.staleOwnedKeys.length > 0) {
    for (const k of snap.value.staleOwnedKeys) {
      batchOwnedKeys.delete(k);
    }
  }
  for (const k of snap.value.reflectedKeys) {
    pendingReflectKeys?.delete(k);
    pendingSupportOwners?.delete(k);
    pendingReflectCoresBySource?.delete(k);
    batchExpectedLayerByKey?.delete(k);
  }
  const { staleOwnedKeys: _omit, reflectedKeys: _omit2, ...rest } = snap.value;
  return rest;
}

export interface SharedStableBoardSnapshot {
  source?: Uint8Array;
  ctrl?: Int32Array;
  terrainRev?: number;
  boardWidth: number;
  boardHeight: number;
  seq: number;
  data?: Uint8Array;
  spare?: Uint8Array;
}

/**
 * 距離計算と包囲判定の間で同一ソース・同一盤面世代・同一寸法・同一 seq の安定コピーを共有する。
 * 競合で読み取りに失敗しても直前の確定済み `data` は破壊しない。
 */
export function acquireSharedStableBoardSnapshot(
  holder: SharedStableBoardSnapshot,
  buf: Pick<SharedBoardBuffers, 'rawCells' | 'ctrl' | 'fallbackRev' | 'terrainRev'>,
  boardWidth: number,
  boardHeight: number,
  expectedBytes: number
): { ok: true; data: Uint8Array; seq: number } | { ok: false } {
  const terrainRev = buf.terrainRev ?? 0;
  const curSeq = buf.ctrl ? sabLoadSeq(buf.ctrl) : buf.fallbackRev ?? 0;
  const sameMeta =
    holder.source === buf.rawCells &&
    holder.ctrl === buf.ctrl &&
    holder.terrainRev === terrainRev &&
    holder.boardWidth === boardWidth &&
    holder.boardHeight === boardHeight;
  if (
    sameMeta &&
    holder.data?.length === expectedBytes &&
    holder.seq === curSeq &&
    (!buf.ctrl || (curSeq & 1) === 0)
  ) {
    return { ok: true, data: holder.data, seq: curSeq };
  }
  const next = holder.spare?.length === expectedBytes ? holder.spare : new Uint8Array(expectedBytes);
  const snap = sabTrySnapshotRead(
    buf.ctrl,
    () => {
      const captured = buf.ctrl ? sabLoadSeq(buf.ctrl) : curSeq;
      next.set(buf.rawCells.subarray(0, expectedBytes));
      return captured;
    },
    4
  );
  if (!snap.ok) {
    holder.spare = next;
    return { ok: false };
  }
  holder.spare = holder.data;
  holder.data = next;
  holder.source = buf.rawCells;
  holder.ctrl = buf.ctrl;
  holder.terrainRev = terrainRev;
  holder.boardWidth = boardWidth;
  holder.boardHeight = boardHeight;
  holder.seq = snap.value;
  return { ok: true, data: next, seq: snap.value };
}

export interface DistanceCache {
  index: LogicChunkIndex;
  sharedSnapshot?: SharedStableBoardSnapshot;
  source?: Uint8Array;
  ctrl?: Int32Array;
  terrainRev?: number;
  seq?: number;
  capturedAt?: number;
  snapshot?: Uint8Array;
  spare?: Uint8Array;
}

/** ライブ盤面から指定セルの最寄り自領土中核までの距離を読み取る（SAB・非SAB・ChunkIndex 対応） */
export function readLiveDistancesFromBuffers(
  buf: SharedBoardBuffers | null,
  x: number,
  y: number,
  myFactionId: number,
  opts: {
    needCoreDist: boolean;
    coreThreshold: number;
    allies?: number[];
    cache: DistanceCache;
    minRefreshIntervalMs: number;
  }
): { ok: boolean; nearestCoreDist?: number } {
  if (!opts.needCoreDist) return { ok: true };
  if (!buf) return { ok: false };
  const { cache } = opts;
  const chunkIndex = cache.index;
  const bw = buf.boardWidth;
  const bh = buf.boardHeight;
  if (x < 0 || y < 0 || x >= bw || y >= bh) {
    return { ok: false };
  }
  const expectedBytes = bw * bh * CELL_BYTES;
  if (buf.rawCells.length < expectedBytes) {
    return { ok: false };
  }

  // しきい値が小さい場合は SeqLock 下の小矩形スキャンで高速終了し、超過時はインデックスキャッシュ付き走査へフォールバックする
  const useFastBox =
    opts.coreThreshold >= 0 &&
    opts.coreThreshold <= FAST_CORE_SCAN_MAX_RADIUS &&
    2 * opts.coreThreshold + 1 < Math.min(bw, bh);
  if (useFastBox) {
    const lim = opts.coreThreshold;
    const fastSnap = sabTrySnapshotRead(buf.ctrl, () => {
      const raw = buf.rawCells;
      const minX = Math.max(0, x - lim);
      const maxX = Math.min(bw - 1, x + lim);
      const minY = Math.max(0, y - lim);
      const maxY = Math.min(bh - 1, y + lim);
      let best = Number.MAX_SAFE_INTEGER;
      for (let cy = minY; cy <= maxY; cy++) {
        const dy = Math.abs(cy - y);
        if (dy >= best) continue;
        const rowStart = cy * bw;
        for (let cx = minX; cx <= maxX; cx++) {
          const off = (rowStart + cx) * CELL_BYTES;
          if (
            (raw[off] & 0x01) === 1 &&
            (raw[off + 3] & 0x01) !== 0 &&
            (raw[off + 4] | (raw[off + 5] << 8)) === myFactionId
          ) {
            const d = Math.max(Math.abs(cx - x), dy);
            if (d < best) {
              best = d;
              if (d <= lim) return d;
            }
          }
        }
      }
      return best <= lim ? best : -1;
    });
    if (fastSnap.ok && fastSnap.value >= 0) {
      return { ok: true, nearestCoreDist: fastSnap.value };
    }
  }

  const sameBoard = cache.source === buf.rawCells && cache.ctrl === buf.ctrl &&
    cache.terrainRev === buf.terrainRev && chunkIndex.valid &&
    chunkIndex.boardWidth === bw && chunkIndex.boardHeight === bh;
  let scanRaw = buf.rawCells;
  let seq = buf.fallbackRev ?? 0;
  if (buf.ctrl || opts.minRefreshIntervalMs > 0) {
    const now = performance.now();
    const reusable = sameBoard && cache.snapshot && cache.capturedAt !== undefined;
    const current = buf.ctrl ? sabLoadSeq(buf.ctrl) : seq;
    if (reusable && (current === cache.seq || now - cache.capturedAt! < opts.minRefreshIntervalMs)) {
      scanRaw = cache.snapshot!;
      seq = cache.seq!;
    } else if (cache.sharedSnapshot) {
      const shared = acquireSharedStableBoardSnapshot(
        cache.sharedSnapshot,
        buf,
        bw,
        bh,
        expectedBytes
      );
      if (!shared.ok) {
        if (!reusable) return { ok: false };
        scanRaw = cache.snapshot!;
        seq = cache.seq!;
      } else {
        cache.snapshot = scanRaw = shared.data;
        cache.capturedAt = now;
        seq = shared.seq;
      }
    } else {
      // 読み取り中の更新で失敗しても、直前の確定済みコピーと索引を壊さない。
      const next = cache.spare?.length === expectedBytes ? cache.spare : new Uint8Array(expectedBytes);
      const snap = sabTrySnapshotRead(buf.ctrl, () => {
        const captured = buf.ctrl ? sabLoadSeq(buf.ctrl) : seq;
        next.set(buf.rawCells.subarray(0, expectedBytes));
        return captured;
      }, 4);
      if (!snap.ok) {
        cache.spare = next;
        if (!reusable) return { ok: false };
        scanRaw = cache.snapshot!;
        seq = cache.seq!;
      } else {
        cache.spare = cache.snapshot;
        cache.snapshot = scanRaw = next;
        cache.capturedAt = now;
        seq = snap.value;
      }
    }
  } else {
    cache.snapshot = undefined;
  }
  if (!sameBoard || seq !== cache.seq) {
    chunkIndex.invalidate();
    chunkIndex.ensure(scanRaw, bw, bh);
    cache.source = buf.rawCells;
    cache.ctrl = buf.ctrl;
    cache.terrainRev = buf.terrainRev;
    cache.seq = seq;
  }

  const nearestCoreDist = supportedDistance(myFactionId, opts.allies, (myFactionId) =>
    chunkIndex?.valid &&
    chunkIndex.boardWidth === bw &&
    chunkIndex.boardHeight === bh
      ? findNearestOwnedDistanceInChunks(
          scanRaw,
          bw,
          x,
          y,
          myFactionId,
          chunkIndex.factionCoreChunks.get(myFactionId),
          true,
          CHUNK_SIZE,
          opts.coreThreshold,
          bh
        )
      : scanNearestCoreChebyshevDistWithCutoff(
          scanRaw,
          bw,
          x,
          y,
          myFactionId,
          opts.coreThreshold,
          useFastBox,
          bh
        ));
  return {
    ok: true,
    nearestCoreDist,
  };
}
