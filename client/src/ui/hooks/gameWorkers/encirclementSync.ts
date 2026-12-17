import type { SeaSupplySupport } from '../../../shared/diplomacy';
import {
  buildEncirclementTicksMap,
  EncirclementTicksMap,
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
 * 1,024 マス超の SAB 大差分（dirtyCells 省略）時は古い包囲経過 Tick を破棄し、再同期要求フラグを返す。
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
  boardVersion?: number
): {
  nextTicksMap: EncirclementTicksMap;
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
      needsEncirclementRefresh: false,
      logicMessage: sabEnabled && writtenSeq !== undefined ? { type: 'repackOnly', writtenSeq } : null,
    };
  }
  let nextTicksMap = encirclementTicksMap;
  let needsEncirclementRefresh = false;
  if (!preserveEncirclementTicks && encirclementTicksMap.size > 0) {
    if (dirtyCells instanceof ArrayBuffer) {
      const dirtyBytes = new Uint8Array(dirtyCells);
      const dirtyCount = Math.floor(dirtyBytes.byteLength / 12);
      const dirtyView = new DataView(dirtyCells);
      for (let i = 0; i < dirtyCount; i++) {
        const recOff = i * 12;
        const x = dirtyView.getUint16(recOff, true);
        const y = dirtyView.getUint16(recOff + 2, true);
        if (x >= boardWidth || y >= boardHeight) continue;
        pruneEncirclementTicksOnCellBytes(
          encirclementTicksMap,
          y * boardWidth + x,
          dirtyBytes,
          recOff + 4
        );
      }
    } else if (sabEnabled) {
      nextTicksMap = new Map();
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
    return { nextTicksMap, needsEncirclementRefresh, logicMessage: patchMsg };
  }
  if (sabEnabled) {
    return {
      nextTicksMap,
      needsEncirclementRefresh,
      logicMessage: {
        type: 'invalidateSabCache',
        clearEncirclementTicks: !preserveEncirclementTicks,
      },
    };
  }
  return { nextTicksMap, needsEncirclementRefresh, logicMessage: null };
}

export interface EncirclementSyncDeps {
  encirclementTicksMapRef: RefBox<EncirclementTicksMap>;
  logicWorkerRef: RefBox<Worker | null>;
  refreshActiveInspectRef: RefBox<() => void>;
  scheduleMultiSelectPlanRef: RefBox<() => void>;
  unmountedRef: RefBox<boolean>;
}

const MAX_TRACKED_INVALIDATED_CELLS = 4096;

/** `/api/board/encirclement` の再取得およびジッター付き統合スケジュール管理を生成する */
export function createEncirclementSyncController(deps: EncirclementSyncDeps) {
  let timerId: number | null = null;
  let gen = 0;
  let lastAcceptedWsConnSeq: number | null = null;
  let lastAcceptedBufferGen: number | null = null;
  let adoptedHttpBoardVersion: number | null = null;
  let fullInvalidatedBoardVersion = -1;
  const cellInvalidatedBoardVersion = new Map<number, number>();
  const inFlightInvalidatedCells = new Set<number>();
  let inFlightOverflow = false;
  let hasInFlight = false;

  const clearScheduledEncirclementRefresh = () => {
    if (timerId !== null) {
      window.clearTimeout(timerId);
      timerId = null;
    }
  };

  /** 盤面交換時に物理接続・盤面世代の基準を初期化する */
  const resetForBoardSwap = (bufferGen?: number) => {
    if (typeof bufferGen === 'number' && Number.isFinite(bufferGen)) {
      lastAcceptedBufferGen = bufferGen;
    }
    adoptedHttpBoardVersion = null;
    gen += 1;
    hasInFlight = false;
    inFlightOverflow = false;
    inFlightInvalidatedCells.clear();
    cellInvalidatedBoardVersion.clear();
    fullInvalidatedBoardVersion = -1;
  };

  /** WS 切断時に採用済み HTTP 基準版を初期化する */
  const resetAdoptedBoardVersion = () => {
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
    adoptedHttpBoardVersion = null;
    if (isNewPhysicalConn || isNewBufferGen || isVersionRollback) {
      // 新しい物理接続・盤面世代で受理された初回フル盤面、または版が下がる復元時は旧HTTP要求と旧版情報を失効させる
      gen += 1;
      hasInFlight = false;
      inFlightOverflow = false;
      inFlightInvalidatedCells.clear();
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
    if (overflow) {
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
    if (hasInFlight) {
      for (let i = 0; i < invalidatedCells.length; i++) {
        inFlightInvalidatedCells.add(invalidatedCells[i]);
      }
    }
    if (typeof boardVersion !== 'number' || !Number.isFinite(boardVersion)) return;
    for (let i = 0; i < invalidatedCells.length; i++) {
      const idx = invalidatedCells[i];
      const prev = cellInvalidatedBoardVersion.get(idx);
      if (prev === undefined || boardVersion > prev) {
        cellInvalidatedBoardVersion.set(idx, boardVersion);
      }
    }
    if (cellInvalidatedBoardVersion.size > MAX_TRACKED_INVALIDATED_CELLS) {
      let maxVer = fullInvalidatedBoardVersion;
      for (const v of cellInvalidatedBoardVersion.values()) {
        if (v > maxVer) maxVer = v;
      }
      fullInvalidatedBoardVersion = maxVer;
      cellInvalidatedBoardVersion.clear();
    }
  };

  const refreshEncirclementTicks = async () => {
    clearScheduledEncirclementRefresh();
    const myGen = ++gen;
    hasInFlight = true;
    inFlightOverflow = false;
    inFlightInvalidatedCells.clear();
    try {
      const res = await fetch('/api/board/encirclement', { cache: 'no-store' });
      if (!res.ok || deps.unmountedRef.current || myGen !== gen) return;
      const data = (await res.json()) as {
        board_version?: number;
        cells?: Array<[number, number, number]>;
      };
      if (deps.unmountedRef.current || myGen !== gen) return;
      const rawCells = Array.isArray(data?.cells) ? data.cells : [];
      const respVer =
        typeof data?.board_version === 'number' && Number.isFinite(data.board_version)
          ? data.board_version
          : null;

      let cells: Array<[number, number, number]>;
      if (respVer !== null) {
        // WS で受領済みの全盤面無効化・スナップショットより古い応答は破棄し再取得する
        if (respVer < fullInvalidatedBoardVersion) {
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
      }

      adoptedHttpBoardVersion = respVer;
      deps.encirclementTicksMapRef.current = buildEncirclementTicksMap(cells);
      deps.logicWorkerRef.current?.postMessage({
        type: 'setEncirclementTicks',
        cells,
        ...(respVer !== null ? { boardVersion: respVer } : {}),
      });
      deps.refreshActiveInspectRef.current();
      deps.scheduleMultiSelectPlanRef.current();
    } catch {
      // ネットワーク一時エラー時は次回リシンクまたは定期Tickで再同期される
    } finally {
      if (myGen === gen) {
        hasInFlight = false;
        inFlightOverflow = false;
        inFlightInvalidatedCells.clear();
      }
    }
  };

  // 定期 Tick 時の Thundering Herd を防ぐため 0〜2,000ms のジッター付きで 1 回に統合して再取得する
  const scheduleJitteredEncirclementTicksRefresh = (reset = false) => {
    if (reset) gen++;
    if (timerId !== null) return;
    const delay = Math.floor(Math.random() * 2000);
    timerId = window.setTimeout(() => {
      timerId = null;
      if (deps.unmountedRef.current) return;
      void refreshEncirclementTicks();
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
    noteDiffBoardVersion,
  };
}
