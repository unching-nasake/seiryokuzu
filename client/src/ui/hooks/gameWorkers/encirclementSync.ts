import { registerSupplyShape } from '../../siegeEffects';
import type { SeaSupplySupport } from '../../../shared/diplomacy';
import type { EncirclementActiveMap, EncirclementTicksMap } from '../../../shared/encirclement';
import {
  buildEncirclementActiveMap,
  buildEncirclementTicksMap,
  pruneEncirclementActiveOnCellBytes,
  pruneEncirclementTicksOnCellBytes,
} from '../../../shared/encirclement';
import { buildSabDirtyPatchMessage } from '../../appHelpers';
import { RefBox } from '../useNotificationController';

const sentSupply = new WeakMap<Worker, SeaSupplySupport>();

// inspect と一括計画で送信履歴を共有し、同じ Worker の要求より先に変更だけを送る。
export function syncSeaSupplySupport(worker: Worker, support: SeaSupplySupport | undefined) {
  if (sentSupply.get(worker) === support) return;
  worker.postMessage({ type: 'setSeaSupplySupport', support });
  if (support) sentSupply.set(worker, support);
  else sentSupply.delete(worker);
}

/**
 * SAB の dirtyRect 受信時に、メインスレッドの包囲経過 Tick マップと LogicWorker へ送るパッチを整合させる純粋ヘルパ。
 * 4,096 マス超の SAB 大差分（dirtyCells 省略）時は古い包囲経過 Tick を破棄し、再同期要求フラグを返す。
 */
export function reconcileSabDirtyRectEncirclement(
  encirclementTicksMap: EncirclementTicksMap,
  sabEnabled: boolean,
  boardWidth: number,
  dirtyCells: ArrayBuffer | undefined,
  writtenSeq: number | undefined,
  repackOnly = false,
  boardHeight = boardWidth,
  preserveEncirclementTicks = false,
  boardVersion?: number,
  encirclementActiveMap?: EncirclementActiveMap
): {
  nextTicksMap: EncirclementTicksMap;
  nextActiveMap: EncirclementActiveMap | undefined;
  activeMapChanged: boolean;
  needsEncirclementRefresh: boolean;
  logicMessage:
    | ReturnType<typeof buildSabDirtyPatchMessage>
    | { type: 'invalidateSabCache'; clearEncirclementTicks: boolean }
    | { type: 'repackOnly'; writtenSeq: number }
    | null;
} {
  // ルール変更に伴う gpuTex のみの再パック時は rawCells 不変のため包囲キャッシュや logicWorker 状態を破棄しない
  if (repackOnly) {
    return {
      nextTicksMap: encirclementTicksMap,
      nextActiveMap: encirclementActiveMap,
      activeMapChanged: false,
      needsEncirclementRefresh: false,
      logicMessage: sabEnabled && writtenSeq !== undefined ? { type: 'repackOnly', writtenSeq } : null,
    };
  }
  let nextTicksMap = encirclementTicksMap;
  let nextActiveMap = encirclementActiveMap;
  let activeMapChanged = false;
  let needsEncirclementRefresh = false;
  if (
    !preserveEncirclementTicks &&
    (encirclementTicksMap.size > 0 || (encirclementActiveMap?.size ?? 0) > 0)
  ) {
    if (dirtyCells instanceof ArrayBuffer) {
      const dirtyBytes = new Uint8Array(dirtyCells);
      const dirtyCount = Math.floor(dirtyBytes.byteLength / 12);
      const dirtyView = new DataView(dirtyCells);
      for (let i = 0; i < dirtyCount; i++) {
        const recOff = i * 12;
        const x = dirtyView.getUint16(recOff, true);
        const y = dirtyView.getUint16(recOff + 2, true);
        if (x >= boardWidth || y >= boardHeight) continue;
        const idx = y * boardWidth + x;
        if (encirclementTicksMap.size > 0) {
          pruneEncirclementTicksOnCellBytes(
            encirclementTicksMap,
            idx,
            dirtyBytes,
            recOff + 4
          );
        }
        if (encirclementActiveMap && encirclementActiveMap.size > 0) {
          if (pruneEncirclementActiveOnCellBytes(encirclementActiveMap, idx, dirtyBytes, recOff + 4)) {
            activeMapChanged = true;
          }
        }
      }
    } else if (sabEnabled) {
      nextTicksMap = new Map();
      if (encirclementActiveMap && encirclementActiveMap.size > 0) {
        nextActiveMap = new Map();
        activeMapChanged = true;
      }
      needsEncirclementRefresh = true;
    }
  }
  const patchMsg = buildSabDirtyPatchMessage(
    sabEnabled,
    boardWidth,
    dirtyCells,
    writtenSeq,
    boardHeight
  );
  if (patchMsg) {
    if (boardVersion !== undefined) patchMsg.boardVersion = boardVersion;
    if (preserveEncirclementTicks) patchMsg.preserveEncirclementTicks = true;
    return { nextTicksMap, nextActiveMap, activeMapChanged, needsEncirclementRefresh, logicMessage: patchMsg };
  }
  if (sabEnabled) {
    return {
      nextTicksMap,
      nextActiveMap,
      activeMapChanged,
      needsEncirclementRefresh,
      logicMessage: {
        type: 'invalidateSabCache',
        clearEncirclementTicks: !preserveEncirclementTicks,
      },
    };
  }
  return { nextTicksMap, nextActiveMap, activeMapChanged, needsEncirclementRefresh, logicMessage: null };
}

export interface EncirclementSyncDeps {
  encirclementTicksMapRef: RefBox<EncirclementTicksMap>;
  supplyCutTicksMapRef?: RefBox<EncirclementTicksMap>;
  supplyCutAbandonTicksRef?: RefBox<number>;
  encirclementActiveMapRef?: RefBox<EncirclementActiveMap>;
  encirclementVersionRef?: RefBox<number>;
  logicWorkerRef: RefBox<Worker | null>;
  refreshActiveInspectRef: RefBox<() => void>;
  scheduleMultiSelectPlanRef: RefBox<() => void>;
  ownsSupplyCell?: (idx: number, owner: number) => boolean;
  onSupplyRestored?: (prev: EncirclementTicksMap, next: EncirclementTicksMap, showLabel: boolean) => void;
  onEncirclementUpdated?: (
    prevMap: EncirclementTicksMap,
    nextMap: EncirclementTicksMap,
    isTransition: boolean,
    prevActiveMap?: EncirclementActiveMap,
    nextActiveMap?: EncirclementActiveMap
  ) => void;
  unmountedRef: RefBox<boolean>;
}

let nextContentId = 0;
const MAX_TRACKED_INVALIDATED_CELLS = 4096;
const FETCH_TIMEOUT_MS = 15_000;

/** `/api/board/encirclement` の再取得およびジッター付き統合スケジュール管理を生成する */
export function createEncirclementSyncController(deps: EncirclementSyncDeps) {
  let timerId: ReturnType<typeof setTimeout> | null = null;
  let gen = 0;
  let lastAcceptedWsConnSeq: number | null = null;
  let lastAcceptedBufferGen: number | null = null;
  let adoptedHttpBoardVersion: number | null = null;
  let fullInvalidatedBoardVersion = -1;
  const cellInvalidatedBoardVersion = new Map<number, number>();
  const inFlightInvalidatedCells = new Set<number>();
  let inFlightOverflow = false;
  let unknownDiff = false;
  let hasInFlight = false;
  let followUp = false;
  let urgentFollowUp = false;
  let urgentTimer = false;
  let urgentRequest = false;
  let diplomacyRevision = 0;
  let appliedBoardVersion = -1;
  // HTTP が複数版先行しても、未演出の起点と最新の分類だけを保持する。
  let pendingSiege: {
    version: number;
    prev: EncirclementTicksMap;
    prevActive?: EncirclementActiveMap;
    next: EncirclementTicksMap;
    active: EncirclementActiveMap;
  } | undefined;
  const flushSiege = () => {
    const pending = pendingSiege;
    if (!pending || pending.version > appliedBoardVersion) return;
    pendingSiege = undefined;
    if (deps.unmountedRef.current || awaitingBaseline || pending.version < fullInvalidatedBoardVersion ||
        deps.encirclementTicksMapRef.current !== pending.next ||
        (deps.encirclementActiveMapRef && deps.encirclementActiveMapRef.current !== pending.active)) return;
    deps.onEncirclementUpdated?.(pending.prev, pending.next, true, pending.prevActive, pending.active);
  };
  const pendingRestorations = new Map<number, EncirclementTicksMap>();
  // 中核昇格を先に描画した版は、後着の HTTP では追加セルの波紋だけを出す。
  const coreLabels = new Set<number>();
  const noteCoreLabel = (version?: number) => {
    if (version !== undefined && Number.isSafeInteger(version)) coreLabels.add(version);
  };
  const playRestoration = (cells: EncirclementTicksMap, next: EncirclementTicksMap, version: number | null) => {
    for (const [idx, entry] of cells) {
      if (next.has(idx) || deps.encirclementTicksMapRef.current.has(idx) ||
          deps.encirclementActiveMapRef?.current.has(idx) ||
          (deps.ownsSupplyCell && !deps.ownsSupplyCell(idx, entry.ownerFactionId))) {
        cells.delete(idx);
      }
    }
    if (cells.size) deps.onSupplyRestored?.(cells, next, version === null || !coreLabels.has(version));
  };
  let activeRequest: AbortController | null = null;
  let retryDelay = 0;
  const invalidateRequest = (keepScheduled = false) => {
    gen++;
    if (!keepScheduled || retryDelay > 0) clearScheduledEncirclementRefresh();
    retryDelay = 0;
    activeRequest?.abort();
    activeRequest = null;
    hasInFlight = false;
    followUp = false;
    urgentFollowUp = false;
    inFlightOverflow = false;
    inFlightInvalidatedCells.clear();
  };
  // 初回同期・全量再同期・再接続の基準HTTP応答では既存包囲を新規発生扱いしない
  let awaitingBaseline = true;

  let retained: {
    worker: Worker;
    contentId: number;
    map: EncirclementTicksMap;
    size: number;
    ready: boolean;
  } | null = null;

  const forgetTicks = () => {
    retained?.worker.removeEventListener?.('message', handleTicksReply);
    retained = null;
  };

  function handleTicksReply({ data, currentTarget }: MessageEvent) {
    if (!retained || currentTarget !== retained.worker || data?.contentId !== retained.contentId ||
        deps.unmountedRef.current || deps.logicWorkerRef.current !== retained.worker) return;
    if (data.type === 'encirclementTicksReady') {
      retained.ready = true;
    } else if (data.type === 'encirclementTicksMissing') {
      // 確認後に Worker 独自の破棄が起きた。遅着した応答時にも枝刈り済みの現行値を使う。
      const map = deps.encirclementTicksMapRef.current;
      sendFull(retained.worker, map, Array.from(map, ([idx, entry]) =>
        [idx, entry.ownerFactionId, entry.ticks]), adoptedHttpBoardVersion);
      deps.refreshActiveInspectRef.current();
      deps.scheduleMultiSelectPlanRef.current();
    }
  }

  function sendFull(worker: Worker, map: EncirclementTicksMap,
                    cells: Array<[number, number, number]>, version: number | null) {
    forgetTicks();
    const contentId = ++nextContentId;
    retained = { worker, contentId, map, size: map.size, ready: false };
    worker.addEventListener?.('message', handleTicksReply);
    worker.postMessage({
      type: 'setEncirclementTicks', cells, contentId,
      ...(version !== null ? { boardVersion: version } : {}),
    });
  }

  const clearScheduledEncirclementRefresh = () => {
    if (timerId !== null) {
      clearTimeout(timerId);
      timerId = null;
    }
  };

  /** 盤面交換時に物理接続・盤面世代の基準と旧盤面の補給切れ表示を初期化する */
  const resetForBoardSwap = (bufferGen?: number) => {
    if (typeof bufferGen === 'number' && Number.isFinite(bufferGen)) {
      lastAcceptedBufferGen = bufferGen;
    }
    forgetTicks();
    pendingSiege = undefined;
    pendingRestorations.clear();
    coreLabels.clear();
    appliedBoardVersion = -1;
    adoptedHttpBoardVersion = null;
    awaitingBaseline = true;
    invalidateRequest();
    cellInvalidatedBoardVersion.clear();
    fullInvalidatedBoardVersion = -1;
    if (deps.supplyCutTicksMapRef && deps.supplyCutTicksMapRef.current.size > 0) {
      deps.supplyCutTicksMapRef.current = new Map();
      if (deps.encirclementVersionRef) {
        deps.encirclementVersionRef.current += 1;
      }
    }
  };

  /** WS 切断時に採用済み HTTP 基準版を初期化する */
  const resetAdoptedBoardVersion = () => {
    invalidateRequest();
    forgetTicks();
    pendingSiege = undefined;
    pendingRestorations.clear();
    coreLabels.clear();
    appliedBoardVersion = -1;
    adoptedHttpBoardVersion = null;
  };

  /** HTTP で採用した盤面版以下の WS 差分なら包囲経過の削除・全破棄を抑止する */
  const shouldSkipEncirclementPruning = (diffBoardVersion?: number): boolean => {
    if (adoptedHttpBoardVersion === null) return false;
    if (typeof diffBoardVersion !== 'number' || !Number.isFinite(diffBoardVersion)) return false;
    return diffBoardVersion <= adoptedHttpBoardVersion;
  };

  const noteSnapshotBoardVersion = (
    boardVersion?: number,
    wsConnSeq?: number,
    authoritativeOrBufferGen: boolean | number = true,
    bufferGenArg?: number
  ) => {
    const authoritative =
      typeof authoritativeOrBufferGen === 'boolean' ? authoritativeOrBufferGen : true;
    const bufferGen =
      typeof authoritativeOrBufferGen === 'number' ? authoritativeOrBufferGen : bufferGenArg;
    if (!authoritative) {
      // 初回Tick前の暫定盤面では包囲情報の基準を更新しない
      return;
    }
    const hasConnSeq = typeof wsConnSeq === 'number' && Number.isFinite(wsConnSeq);
    const hasBoardVer = typeof boardVersion === 'number' && Number.isFinite(boardVersion);
    const hasBufferGen = typeof bufferGen === 'number' && Number.isFinite(bufferGen);
    const isNewPhysicalConn =
      hasConnSeq && lastAcceptedWsConnSeq !== null && wsConnSeq !== lastAcceptedWsConnSeq;
    const isNewBufferGen =
      hasBufferGen && lastAcceptedBufferGen !== null && bufferGen !== lastAcceptedBufferGen;
    // バックアップ復元等で盤面バージョンが下がった場合も基準をリセットして新しい版を受理可能にする
    const isVersionRollback =
      hasBoardVer && fullInvalidatedBoardVersion >= 0 && boardVersion < fullInvalidatedBoardVersion;
    if (hasConnSeq) {
      lastAcceptedWsConnSeq = wsConnSeq;
    }
    if (hasBufferGen) {
      lastAcceptedBufferGen = bufferGen;
    }
    forgetTicks();
    pendingSiege = undefined;
    pendingRestorations.clear();
    coreLabels.clear();
    appliedBoardVersion = -1;
    adoptedHttpBoardVersion = null;
    if (hasBoardVer) appliedBoardVersion = boardVersion;
    // 全量盤面受理後は一時的に空へクリアされるため、次の有効HTTP応答を新しい基準にする
    awaitingBaseline = true;
    if (isNewPhysicalConn || isNewBufferGen || isVersionRollback) {
      // 新しい物理接続・盤面世代で受理された初回フル盤面、または版が下がる復元時は旧HTTP要求と旧版情報を失効させる
      invalidateRequest();
      cellInvalidatedBoardVersion.clear();
      fullInvalidatedBoardVersion = hasBoardVer ? boardVersion : -1;
      return;
    }
    cellInvalidatedBoardVersion.clear();
    if (hasBoardVer) {
      if (boardVersion > fullInvalidatedBoardVersion) {
        fullInvalidatedBoardVersion = boardVersion;
      }
    }
    if (hasInFlight) {
      inFlightOverflow = true;
    }
  };

  const noteDiffBoardVersion = (
    boardVersion?: number,
    invalidatedCells?: number[],
    overflow = false
  ) => {
    // HTTP分類は先に採用し、演出だけを同じ盤面版の適用まで保留する。
    if (typeof boardVersion === 'number' && Number.isFinite(boardVersion)) {
      appliedBoardVersion = Math.max(appliedBoardVersion, boardVersion);
      flushSiege();
      for (const [version, cells] of pendingRestorations) {
        if (version > appliedBoardVersion) continue;
        pendingRestorations.delete(version);
        playRestoration(cells, deps.supplyCutTicksMapRef?.current ?? new Map(), version);
      }
    }
    if (hasInFlight && (overflow || invalidatedCells?.length) &&
        (typeof boardVersion !== 'number' || !Number.isFinite(boardVersion))) {
      unknownDiff = true;
    }
    if (overflow) {
      forgetTicks();
      if (typeof boardVersion === 'number' && Number.isFinite(boardVersion)) {
        if (boardVersion > fullInvalidatedBoardVersion) {
          fullInvalidatedBoardVersion = boardVersion;
        }
      }
      cellInvalidatedBoardVersion.clear();
      if (hasInFlight) {
        inFlightOverflow = true;
      }
      return;
    }
    if (!invalidatedCells || invalidatedCells.length === 0) return;
    if (typeof boardVersion !== 'number' || !Number.isFinite(boardVersion)) return;
    for (let i = 0; i < invalidatedCells.length; i++) {
      const idx = invalidatedCells[i];
      if (hasInFlight && !inFlightOverflow) {
        if (inFlightInvalidatedCells.size === MAX_TRACKED_INVALIDATED_CELLS &&
            !inFlightInvalidatedCells.has(idx)) {
          inFlightOverflow = true;
          inFlightInvalidatedCells.clear();
        } else {
          inFlightInvalidatedCells.add(idx);
        }
      }
      const prev = cellInvalidatedBoardVersion.get(idx);
      if (prev === undefined && cellInvalidatedBoardVersion.size === MAX_TRACKED_INVALIDATED_CELLS) {
        // 同じ差分の残りもこの版で無効化し、全量応答の下限を失わない。
        fullInvalidatedBoardVersion = Math.max(fullInvalidatedBoardVersion, boardVersion);
        for (const v of cellInvalidatedBoardVersion.values()) {
          fullInvalidatedBoardVersion = Math.max(fullInvalidatedBoardVersion, v);
        }
        cellInvalidatedBoardVersion.clear();
        if (hasInFlight) {
          inFlightOverflow = true;
          inFlightInvalidatedCells.clear();
        }
        return;
      }
      if (prev === undefined || boardVersion > prev) {
        cellInvalidatedBoardVersion.set(idx, boardVersion);
      }
    }
  };

  const refreshEncirclementTicks = async (urgent = false) => {
    clearScheduledEncirclementRefresh();
    if (hasInFlight) {
      followUp = true;
      return;
    }
    const myGen = ++gen;
    const requestedRevision = diplomacyRevision;
    const request = new AbortController();
    activeRequest = request;
    hasInFlight = true;
    urgentRequest = urgent;
    unknownDiff = false;
    inFlightOverflow = false;
    inFlightInvalidatedCells.clear();
    // ヘッダと本文で期限を共有し、abort に応じない読み取りも待ち続けない。
    const deadline = setTimeout(() => request.abort(), FETCH_TIMEOUT_MS);
    const aborted = new Promise<never>((_, reject) => {
      request.signal.addEventListener('abort', () => reject(request.signal.reason), { once: true });
    });
    let receiving = true;
    let accepted = false;
    let retryAfter = 0;
    try {
      const res = await Promise.race([
        fetch('/api/board/encirclement', { cache: 'no-store', signal: request.signal }), aborted,
      ]);
      if (deps.unmountedRef.current || myGen !== gen) return;
      if (!res.ok) {
        if ([408, 429, 500, 502, 503, 504].includes(res.status)) {
          followUp = true;
          const raw = res.headers?.get('Retry-After')?.trim();
          if (raw) {
            const delay = /^\d+$/.test(raw) ? Number(raw) * 1000 : Date.parse(raw) - Date.now();
            if (delay > 0) retryAfter = Math.min(delay, 2_147_480_000);
          }
        }
        return;
      }
      const data = (await Promise.race([res.json(), aborted])) as {
        board_version?: number;
        cells?: Array<[number, number, number]>;
        supply_cut_cells?: Array<[number, number, number]>;
        supply_cut_abandon_ticks?: number;
        active_cells?: Array<[number, number]>;
      };
      if (deps.unmountedRef.current || myGen !== gen) return;
      receiving = false;
      // 盤面版を進めない外交変更では、変更前に開始した本文を適用しない。
      if (requestedRevision !== diplomacyRevision) {
        urgentFollowUp = followUp = true;
        accepted = true; // 通信障害のバックオフ対象外
        return;
      }
      const rawCells = Array.isArray(data?.cells) ? data.cells : [];
      const rawSupplyCutCells = Array.isArray(data?.supply_cut_cells) ? data.supply_cut_cells : [];
      const rawActiveCells = Array.isArray(data?.active_cells) ? data.active_cells : [];
      const respSupplyCutAbandonTicks =
        typeof data?.supply_cut_abandon_ticks === 'number' &&
        Number.isFinite(data.supply_cut_abandon_ticks)
          ? Math.max(0, Math.trunc(data.supply_cut_abandon_ticks))
          : null;
      const respVer =
        typeof data?.board_version === 'number' && Number.isFinite(data.board_version)
          ? data.board_version
          : null;

      let cells: Array<[number, number, number]>;
      let supplyCutCells: Array<[number, number, number]>;
      let activeCells: Array<[number, number]>;
      if (unknownDiff || (inFlightOverflow && (respVer === null || fullInvalidatedBoardVersion < 0)) ||
          (respVer === null && (adoptedHttpBoardVersion !== null || fullInvalidatedBoardVersion >= 0))) {
        followUp = true;
        return;
      }
      if (respVer !== null) {
        // WS で受領済みの全盤面無効化・スナップショット・既採用HTTP応答より古い応答は破棄し再取得する
        if (
          respVer < fullInvalidatedBoardVersion ||
          (adoptedHttpBoardVersion !== null && respVer < adoptedHttpBoardVersion)
        ) {
          scheduleJitteredEncirclementTicksRefresh();
          return;
        }
        cells =
          cellInvalidatedBoardVersion.size > 0
            ? rawCells.filter(([cellIdx]) => {
                const modVer = cellInvalidatedBoardVersion.get(cellIdx);
                return modVer === undefined || modVer <= respVer;
              })
            : rawCells;
        supplyCutCells =
          cellInvalidatedBoardVersion.size > 0
            ? rawSupplyCutCells.filter(([cellIdx]) => {
                const modVer = cellInvalidatedBoardVersion.get(cellIdx);
                return modVer === undefined || modVer <= respVer;
              })
            : rawSupplyCutCells;
        activeCells =
          cellInvalidatedBoardVersion.size > 0
            ? rawActiveCells.filter(([cellIdx]) => {
                const modVer = cellInvalidatedBoardVersion.get(cellIdx);
                return modVer === undefined || modVer <= respVer;
              })
            : rawActiveCells;
        for (const [idx, ver] of cellInvalidatedBoardVersion.entries()) {
          if (ver <= respVer) {
            cellInvalidatedBoardVersion.delete(idx);
          }
        }
      } else {
        if (inFlightOverflow) {
          scheduleJitteredEncirclementTicksRefresh();
          return;
        }
        cells =
          inFlightInvalidatedCells.size > 0
            ? rawCells.filter(([cellIdx]) => !inFlightInvalidatedCells.has(cellIdx))
            : rawCells;
        supplyCutCells =
          inFlightInvalidatedCells.size > 0
            ? rawSupplyCutCells.filter(([cellIdx]) => !inFlightInvalidatedCells.has(cellIdx))
            : rawSupplyCutCells;
        activeCells =
          inFlightInvalidatedCells.size > 0
            ? rawActiveCells.filter(([cellIdx]) => !inFlightInvalidatedCells.has(cellIdx))
            : rawActiveCells;
      }

      adoptedHttpBoardVersion = respVer;
      accepted = true;
      retryDelay = 0;
      const prevMap = deps.encirclementTicksMapRef.current;
      const nextMap = buildEncirclementTicksMap(cells);
      const prevSupplyCutMap = deps.supplyCutTicksMapRef?.current;
      const nextSupplyCutMap = buildEncirclementTicksMap(supplyCutCells);
      const prevActiveMap = deps.encirclementActiveMapRef?.current;
      const nextActiveMap = buildEncirclementActiveMap(activeCells);
      const isTransition = !awaitingBaseline;
      awaitingBaseline = false;

      let ticksEqual = prevMap.size === nextMap.size;
      if (ticksEqual) {
        for (const [idx, nextEntry] of nextMap) {
          const prev = prevMap.get(idx);
          if (
            !prev ||
            prev.ownerFactionId !== nextEntry.ownerFactionId ||
            prev.ticks !== nextEntry.ticks
          ) {
            ticksEqual = false;
            break;
          }
        }
      }
      let supplyCutEqual = (prevSupplyCutMap?.size ?? 0) === nextSupplyCutMap.size;
      let sameShape = supplyCutEqual && !!prevSupplyCutMap;
      if (sameShape && prevSupplyCutMap) {
        for (const [idx, nextEntry] of nextSupplyCutMap) {
          const prev = prevSupplyCutMap.get(idx);
          if (!prev || prev.ownerFactionId !== nextEntry.ownerFactionId) {
            sameShape = supplyCutEqual = false;
            break;
          }
          if (prev.ticks !== nextEntry.ticks) supplyCutEqual = false;
        }
      }
      if (!supplyCutEqual) registerSupplyShape(nextSupplyCutMap, sameShape ? prevSupplyCutMap : undefined);
      let activeEqual = (prevActiveMap?.size ?? 0) === nextActiveMap.size;
      if (activeEqual && prevActiveMap) {
        for (const [idx, owner] of nextActiveMap) {
          if (prevActiveMap.get(idx) !== owner) {
            activeEqual = false;
            break;
          }
        }
      } else if (activeEqual && nextActiveMap.size > 0) {
        activeEqual = false;
      }

      const thresholdChanged =
        deps.supplyCutAbandonTicksRef !== undefined &&
        respSupplyCutAbandonTicks !== null &&
        deps.supplyCutAbandonTicksRef.current !== respSupplyCutAbandonTicks;

      const worker = deps.logicWorkerRef.current;
      if (worker && respVer !== null && ticksEqual && retained?.ready &&
          retained.worker === worker && retained.map === prevMap && retained.size === prevMap.size) {
        worker.postMessage({
          type: 'advanceEncirclementTicks', contentId: retained.contentId, boardVersion: respVer,
        });
      } else if (worker) {
        sendFull(worker, ticksEqual ? prevMap : nextMap, cells, respVer);
      } else {
        forgetTicks();
      }

      if (!ticksEqual || !supplyCutEqual || !activeEqual || thresholdChanged) {
        deps.encirclementTicksMapRef.current = ticksEqual ? prevMap : nextMap;
        if (deps.supplyCutTicksMapRef) {
          deps.supplyCutTicksMapRef.current =
            supplyCutEqual && prevSupplyCutMap ? prevSupplyCutMap : nextSupplyCutMap;
        }
        if (deps.supplyCutAbandonTicksRef && respSupplyCutAbandonTicks !== null) {
          deps.supplyCutAbandonTicksRef.current = respSupplyCutAbandonTicks;
        }
        if (deps.encirclementActiveMapRef) {
          deps.encirclementActiveMapRef.current =
            activeEqual && prevActiveMap ? prevActiveMap : nextActiveMap;
        }
        if (deps.encirclementVersionRef) {
          deps.encirclementVersionRef.current += 1;
        }
        if (isTransition && prevSupplyCutMap && !supplyCutEqual &&
            Array.isArray(data?.supply_cut_cells) && supplyCutCells.length === rawSupplyCutCells.length &&
            !thresholdChanged && deps.onSupplyRestored) {
          // 包囲への移行では無補給が続く。実際に復旧した候補だけを演出に渡す。
          const restored: EncirclementTicksMap = new Map();
          for (const [idx, entry] of prevSupplyCutMap) {
            if (!nextSupplyCutMap.has(idx) && !nextMap.has(idx) && !nextActiveMap.has(idx)) {
              restored.set(idx, entry);
            }
          }
          if (restored.size && respVer !== null && respVer > appliedBoardVersion) {
            const pending = pendingRestorations.get(respVer);
            if (pending) restored.forEach((entry, idx) => pending.set(idx, entry));
            else pendingRestorations.set(respVer, restored);
          } else if (restored.size) {
            playRestoration(restored, nextSupplyCutMap, respVer);
          }
        }
        const next = deps.encirclementTicksMapRef.current;
        const active = deps.encirclementActiveMapRef?.current ?? nextActiveMap;
        const changed = !ticksEqual || !activeEqual;
        if (changed && isTransition && respVer !== null && respVer > appliedBoardVersion &&
            (next.size || active.size)) {
          pendingSiege = { version: respVer, prev: pendingSiege?.prev ?? prevMap,
            prevActive: pendingSiege?.prevActive ?? prevActiveMap, next, active };
          deps.onEncirclementUpdated?.(prevMap, next, false, prevActiveMap, active);
        } else {
          if (changed) pendingSiege = undefined;
          deps.onEncirclementUpdated?.(prevMap, next, isTransition && changed, prevActiveMap, active);
        }
        deps.refreshActiveInspectRef.current();
        deps.scheduleMultiSelectPlanRef.current();
      }
      if (respVer !== null) {
        for (const version of coreLabels) if (version <= respVer) coreLabels.delete(version);
      }
    } catch {
      if (receiving && myGen === gen) followUp = true;
    } finally {
      clearTimeout(deadline);
      if (myGen === gen) {
        activeRequest = null;
        hasInFlight = false;
        if (followUp && !deps.unmountedRef.current) {
          followUp = false;
          scheduleJitteredEncirclementTicksRefresh(false, urgentFollowUp, undefined, retryAfter);
          urgentFollowUp = false;
          // 初回は通常のジッターだけで追従し、連続棄却・通信失敗時は次回から間隔を広げる。
          if (!accepted) retryDelay = Math.min(30_000, retryDelay * 2 || 1000);
        }
        inFlightOverflow = false;
        inFlightInvalidatedCells.clear();
      }
    }
  };

  // 定期 Tick 時の Thundering Herd を防ぐため 0〜2,000ms のジッター付きで 1 回に統合して再取得する
  const scheduleJitteredEncirclementTicksRefresh = (
    reset = false, urgent = false, boardVersion?: number, minimumDelay = 0
  ) => {
    if (boardVersion !== undefined && Number.isSafeInteger(boardVersion)) {
      fullInvalidatedBoardVersion = Math.max(fullInvalidatedBoardVersion, boardVersion);
    }
    // 同世代の外交変更は取得を中断せず、本文の採用だけを失効させる。
    if (reset && urgent) {
      diplomacyRevision++;
      pendingSiege = undefined;
    }
    else if (reset || (urgent && hasInFlight && !urgentRequest && boardVersion === undefined)) {
      invalidateRequest(true);
    }
    if (hasInFlight) {
      urgentFollowUp ||= urgent;
      followUp = true;
      return;
    }
    // 解囲通知は定期取得を前倒しし、連続した塗りを短い窓でまとめる。再試行待ちは守る。
    if (timerId !== null) {
      if (!urgent || urgentTimer || retryDelay > 0) return;
      clearScheduledEncirclementRefresh();
    }
    urgentTimer = urgent;
    const delay = Math.max(minimumDelay, retryDelay) +
      (urgent ? 50 + Math.floor(Math.random() * 100) : Math.floor(Math.random() * 2000));
    timerId = setTimeout(() => {
      timerId = null;
      if (deps.unmountedRef.current) return;
      void refreshEncirclementTicks(urgent);
    }, delay);
  };

  return {
    clearScheduledEncirclementRefresh,
    scheduleJitteredEncirclementTicksRefresh,
    refreshEncirclementTicks,
    resetForBoardSwap,
    resetAdoptedBoardVersion,
    shouldSkipEncirclementPruning,
    noteSnapshotBoardVersion,
    noteCoreLabel,
    noteDiffBoardVersion,
  };
}
