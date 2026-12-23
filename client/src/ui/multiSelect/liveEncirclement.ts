import { SeaSupplySupport } from '../../shared/diplomacy';
import {
  addCoastalCellBySea,
  clearEncirclementFactionCaches,
  createEncirclementScanCache,
  EncirclementScanCache,
  ensureFactionCoreConnectedCells,
  findNearestOverseasCoastalCells,
  isCellEncircled,
  VirtualOwnedOverride,
} from '../../shared/encirclement';
import {
  CELL_BYTES,
  CostConfig,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
} from '../../shared/protocol';
import { sabLoadSeq, sabTrySnapshotRead, SharedBoardBuffers } from '../../shared/sab';

/** 一括塗り実行中にメインスレッドで 8MB SAB コピー＆全盤面走査を繰り返す間隔の下限（ms） */
export const LIVE_BATCH_ENCIRCLEMENT_SNAPSHOT_TTL_MS = 250;

import {
  acquireSharedStableBoardSnapshot,
  type SharedStableBoardSnapshot,
} from './liveBoardReader';

export interface BatchEncirclementCacheState {
  distanceCache?: import('./liveBoardReader').DistanceCache;
  sharedSnapshot?: SharedStableBoardSnapshot;
  source?: Uint8Array;
  ctrl?: SharedBoardBuffers['ctrl'];
  spareCopy?: Uint8Array;
  scratchCopy: Uint8Array | undefined;
  cache: EncirclementScanCache | undefined;
  cacheSeq: number;
  terrainRev?: number;
  /** 直近にスナップショットを取得した時刻（Date.now()） */
  capturedAtMs?: number;
  /** SAB 高負荷時に同一地形のスナップショットを再利用する最小間隔（ms、未指定時は毎回 seq 追従） */
  minRefreshIntervalMs?: number;
}

/** 一括塗り実行中のコスト設定変更検知 */
export function isSameBatchCostConfig(a?: CostConfig, b?: CostConfig): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.claim_cost === b.claim_cost &&
    a.reinforce_cost === b.reinforce_cost &&
    a.enemy_normal_multiplier === b.enemy_normal_multiplier &&
    a.enemy_core_multiplier === b.enemy_core_multiplier &&
    a.core_distance_threshold === b.core_distance_threshold &&
    a.core_distance_step === b.core_distance_step &&
    a.core_distance_rate === b.core_distance_rate &&
    a.encirclement_attack_discount_pct === b.encirclement_attack_discount_pct
  );
}

/** 一括塗り実行中の包囲陥落必要 Tick 変更検知（段階割引の累積基準がサーバー側とズレるのを防ぐ） */
export function isSameBatchEncirclementCaptureTicks(a?: number, b?: number): boolean {
  return (
    (a ?? DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS) === (b ?? DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS)
  );
}

function acquireLiveEncirclementSnapshot(
  buffers: Pick<SharedBoardBuffers, 'rawCells' | 'ctrl' | 'fallbackRev' | 'terrainRev'>,
  boardWidth: number,
  state: BatchEncirclementCacheState,
  boardHeight = boardWidth
): { ok: true; rawCells: Uint8Array; cache: EncirclementScanCache } | { ok: false } {
  const expectedBytes = boardWidth * boardHeight * CELL_BYTES;
  const terrainRev = buffers.terrainRev ?? 0;
  if (
    !state.cache ||
    state.source !== buffers.rawCells ||
    state.ctrl !== buffers.ctrl ||
    state.cache.boardWidth !== boardWidth ||
    state.cache.boardHeight !== boardHeight ||
    state.terrainRev !== terrainRev
  ) {
    state.source = buffers.rawCells;
    state.ctrl = buffers.ctrl;
    state.cache = createEncirclementScanCache(boardWidth, boardHeight);
    // 距離計算と包囲判定の更新時刻は異なるため、同一盤面・同一世代の索引だけを共有する。
    const distance = state.distanceCache;
    if (distance) {
      state.cache.resolveChunkIndex = () => {
        const { index } = distance;
        if (!index.valid || index.boardWidth !== boardWidth || index.boardHeight !== boardHeight ||
            distance.source !== state.source || distance.ctrl !== state.ctrl ||
            (distance.terrainRev ?? 0) !== state.terrainRev || distance.seq !== state.cacheSeq) {
          return null;
        }
        return {
          chunkSize: index.chunkSize,
          chunksX: Math.ceil(boardWidth / index.chunkSize),
          factionChunks: index.factionChunks,
          factionCoreChunks: index.factionCoreChunks,
        };
      };
    }
    state.cacheSeq = -1;
    state.terrainRev = terrainRev;
    state.capturedAtMs = undefined;
  }
  const minInterval = state.minRefreshIntervalMs ?? 0;
  if (buffers.ctrl || minInterval > 0) {
    const nowMs = Date.now();
    const hasValidCachedCopy =
      state.cacheSeq >= 0 && state.scratchCopy?.length === expectedBytes;
    if (
      hasValidCachedCopy &&
      minInterval > 0 &&
      state.capturedAtMs !== undefined &&
      nowMs - state.capturedAtMs < minInterval
    ) {
      return { ok: true, rawCells: state.scratchCopy!, cache: state.cache };
    }
    const curSeq = buffers.ctrl ? sabLoadSeq(buffers.ctrl) : buffers.fallbackRev ?? 0;
    const canReuseSnapshot =
      (!buffers.ctrl || (curSeq & 1) === 0) &&
      curSeq === state.cacheSeq &&
      hasValidCachedCopy;
    if (!canReuseSnapshot) {
      if (state.sharedSnapshot) {
        const shared = acquireSharedStableBoardSnapshot(
          state.sharedSnapshot,
          buffers,
          boardWidth,
          boardHeight,
          expectedBytes
        );
        if (!shared.ok) {
          if (minInterval > 0 && hasValidCachedCopy) {
            return { ok: true, rawCells: state.scratchCopy!, cache: state.cache };
          }
          state.cacheSeq = -1;
          return { ok: false };
        }
        state.scratchCopy = shared.data;
        state.capturedAtMs = nowMs;
        if (shared.seq !== state.cacheSeq) {
          clearEncirclementFactionCaches(state.cache);
          state.cacheSeq = shared.seq;
        }
      } else {
        const snapCopy = state.spareCopy?.length === expectedBytes
          ? state.spareCopy : new Uint8Array(expectedBytes);
        state.spareCopy = snapCopy;
        let capturedSeq = -1;
        const readRes = sabTrySnapshotRead(
          buffers.ctrl,
          () => {
            capturedSeq = buffers.ctrl ? sabLoadSeq(buffers.ctrl) : curSeq;
            snapCopy.set(buffers.rawCells.subarray(0, expectedBytes));
            return true;
          },
          4
        );
        if (!readRes.ok) {
          // 一括塗りスロットリング時は高負荷な連続書き込みで SeqLock が競合しても直近スナップショットへフォールバックする
          if (minInterval > 0 && hasValidCachedCopy) {
            return { ok: true, rawCells: state.scratchCopy!, cache: state.cache };
          }
          state.cacheSeq = -1;
          return { ok: false };
        }
        state.spareCopy = state.scratchCopy;
        state.scratchCopy = snapCopy;
        state.capturedAtMs = nowMs;
        if (capturedSeq !== state.cacheSeq) {
          clearEncirclementFactionCaches(state.cache);
          state.cacheSeq = capturedSeq;
        }
      }
    }
    return { ok: true, rawCells: state.scratchCopy!, cache: state.cache };
  }
  state.scratchCopy = undefined;
  const rev = buffers.fallbackRev ?? 0;
  if (rev !== state.cacheSeq) {
    clearEncirclementFactionCaches(state.cache);
    state.cacheSeq = rev;
  }
  return { ok: true, rawCells: buffers.rawCells, cache: state.cache };
}

/** 一括塗り実行直前のライブ盤面で指定セルが包囲中かを判定する（SAB時は同一seqのスナップショットを再利用） */
export function checkLiveCellEncircledForBatch(
  buffers: Pick<SharedBoardBuffers, 'rawCells' | 'ctrl' | 'fallbackRev' | 'terrainRev'>,
  boardWidth: number,
  x: number,
  y: number,
  warAdj: ReadonlyMap<number, ReadonlySet<number>>,
  state: BatchEncirclementCacheState,
  virtualOwned?: VirtualOwnedOverride,
  boardHeight = boardWidth,
  seaSupplySupport?: SeaSupplySupport
): { ok: true; encircled: boolean } | { ok: false } {
  const expectedBytes = boardWidth * boardHeight * CELL_BYTES;
  if (boardWidth <= 0 || boardHeight <= 0 || buffers.rawCells.length < expectedBytes) {
    return { ok: true, encircled: false };
  }
  const snap = acquireLiveEncirclementSnapshot(buffers, boardWidth, state, boardHeight);
  if (!snap.ok) return { ok: false };
  return {
    ok: true,
    encircled: isCellEncircled(
      snap.rawCells,
      boardWidth,
      x,
      y,
      warAdj,
      snap.cache,
      virtualOwned,
      boardHeight,
      seaSupplySupport
    ),
  };
}

/** ライブ盤面で指定セルへ同一海域の沿岸同士として海越え奪取できるか判定し、最寄り自領土沿岸情報も返す */
export function checkLiveOverseasCoastalAccessForBatch(
  buffers: Pick<SharedBoardBuffers, 'rawCells' | 'ctrl' | 'fallbackRev' | 'terrainRev'>,
  boardWidth: number,
  x: number,
  y: number,
  myFactionId: number,
  state: BatchEncirclementCacheState,
  extraOwnedKeys?: ReadonlySet<number>,
  boardHeight = boardWidth,
  allies?: number[],
  extraCoreKeys?: ReadonlySet<number>
):
  | { ok: true; accessible: false }
  | { ok: true; accessible: true; seaDist: number; ports: Array<{ x: number; y: number }> }
  | { ok: false } {
  const expectedBytes = boardWidth * boardHeight * CELL_BYTES;
  if (
    myFactionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    buffers.rawCells.length < expectedBytes
  ) {
    return { ok: true, accessible: false };
  }
  const snap = acquireLiveEncirclementSnapshot(buffers, boardWidth, state, boardHeight);
  if (!snap.ok) return { ok: false };
  let extraCoastalCellsBySea: Map<number, number[]> | undefined;
  if (extraOwnedKeys && extraOwnedKeys.size > 0) {
    // 仮取得した沿岸は「中核」または「中核連結領土と8近傍陸路で繋がるセル」だけを発進港として採用する
    const baseConnected = ensureFactionCoreConnectedCells(
      snap.rawCells,
      boardWidth,
      boardHeight,
      myFactionId,
      snap.cache
    );
    const connectedExtra = new Set<number>();
    const queue: number[] = [];
    for (const key of extraOwnedKeys) {
      if (extraCoreKeys?.has(key)) {
        connectedExtra.add(key);
        queue.push(key);
        continue;
      }
      const kx = key % boardWidth;
      const ky = (key - kx) / boardWidth;
      let touchesBase = false;
      for (let dy = -1; dy <= 1 && !touchesBase; dy++) {
        const ny = ky + dy;
        if (ny < 0 || ny >= boardHeight) continue;
        for (let dx = -1; dx <= 1; dx++) {
          if (dx === 0 && dy === 0) continue;
          const nx = kx + dx;
          if (nx < 0 || nx >= boardWidth) continue;
          const nKey = ny * boardWidth + nx;
          if (baseConnected.has(nKey) || extraCoreKeys?.has(nKey)) {
            touchesBase = true;
            break;
          }
        }
      }
      if (touchesBase) {
        connectedExtra.add(key);
        queue.push(key);
      }
    }
    let head = 0;
    while (head < queue.length) {
      const k = queue[head++];
      const kx = k % boardWidth;
      const ky = (k - kx) / boardWidth;
      for (let dy = -1; dy <= 1; dy++) {
        const ny = ky + dy;
        if (ny < 0 || ny >= boardHeight) continue;
        for (let dx = -1; dx <= 1; dx++) {
          if (dx === 0 && dy === 0) continue;
          const nx = kx + dx;
          if (nx < 0 || nx >= boardWidth) continue;
          const nKey = ny * boardWidth + nx;
          if (!extraOwnedKeys.has(nKey) || connectedExtra.has(nKey)) continue;
          connectedExtra.add(nKey);
          queue.push(nKey);
        }
      }
    }
    if (connectedExtra.size > 0) {
      extraCoastalCellsBySea = new Map<number, number[]>();
      for (const key of connectedExtra) {
        const kx = key % boardWidth;
        const ky = (key - kx) / boardWidth;
        addCoastalCellBySea(
          snap.rawCells,
          boardWidth,
          kx,
          ky,
          snap.cache,
          extraCoastalCellsBySea,
          boardHeight
        );
      }
    }
  }
  const found = findNearestOverseasCoastalCells(
    snap.rawCells,
    boardWidth,
    x,
    y,
    myFactionId,
    snap.cache,
    extraCoastalCellsBySea,
    boardHeight,
    allies
  );
  if (!found) {
    return { ok: true, accessible: false };
  }
  return {
    ok: true,
    accessible: true,
    seaDist: found.dist,
    ports: found.ports,
  };
}
