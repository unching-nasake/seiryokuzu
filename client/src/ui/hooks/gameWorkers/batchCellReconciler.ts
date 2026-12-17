import {
  CELL_BYTES,
  STATUS_ERROR,
  STATUS_OK,
  STATUS_WAR_CONFIRM,
} from '../../../shared/protocol';
import { sabTrySnapshotRead, SharedBoardBuffers } from '../../../shared/sab';
import type {
  SentBatchActionQueueItem,
  UnknownOutcomeBatchCell,
} from '../../useMultiSelectController';
import type { BatchCellReconcilerDeps } from './types';

export interface DelayedBatchActionResultInput {
  status: number;
  sent: SentBatchActionQueueItem;
  pendingCell: UnknownOutcomeBatchCell | undefined;
  buf: SharedBoardBuffers | null;
  snapshotGen?: number;
  boardVersion?: number;
  wsConnSeq?: number;
}

export interface BatchCellReconciler {
  /** 全量盤面到着時に snapshotGen / boardVersion / wsConnSeq を記録する */
  noteSnapshot: (snapshotGen?: number, boardVersion?: number, wsConnSeq?: number) => void;
  /** 差分盤面到着時に boardVersion を記録する */
  noteDiff: (boardVersion?: number) => void;
  /** 保留中の一括塗り結果不明セルを最新盤面と照合し、選択解除・復元・再試行を行う */
  reconcile: (buf: SharedBoardBuffers, full?: boolean) => void;
  /** タイムアウト済み・デタッチ済みの一括操作に対する遅延 actionResult を照合する */
  reconcileDelayedActionResult: (input: DelayedBatchActionResultInput) => void;
}

/** UseGameWorkersParams 等から結果照合に必要な最小限の依存だけを抽出する */
export function pickBatchCellReconcilerDeps(
  source: BatchCellReconcilerDeps
): BatchCellReconcilerDeps {
  return {
    buffersRef: source.buffersRef,
    bufferGenRef: source.bufferGenRef,
    wsGenRef: source.wsGenRef,
    unmountedRef: source.unmountedRef,
    timelapseModeRef: source.timelapseModeRef,
    stateRef: source.stateRef,
    unknownBatchCellsRef: source.unknownBatchCellsRef,
    multiSelectSelectionGenRef: source.multiSelectSelectionGenRef,
    removeMultiSelectCellsRef: source.removeMultiSelectCellsRef,
    restoreMultiSelectCellsRef: source.restoreMultiSelectCellsRef,
    scheduleMultiSelectPlanRef: source.scheduleMultiSelectPlanRef,
  };
}

/** タイムアウト後に遅れて成功した一括操作で、該当マスを選択から外してよいか判定する */
export function shouldRemoveTimedOutBatchCell(
  sent: Pick<
    SentBatchActionQueueItem,
    'wasBatch' | 'mode' | 'batchSelectionGen' | 'batchTargetLayer' | 'batchExpectedNextLayer' | 'batchMaxLayers'
  >,
  currentSelectionGen: number | undefined,
  myFactionId: number,
  liveCell: { factionId: number; layers: number } | null
): boolean {
  if (!sent.wasBatch) return false;
  if (
    sent.batchSelectionGen === undefined ||
    currentSelectionGen === undefined ||
    sent.batchSelectionGen !== currentSelectionGen
  ) {
    return false;
  }
  if (sent.mode === 1) {
    return true;
  }
  if (sent.batchTargetLayer === undefined) {
    return false;
  }
  if (sent.batchTargetLayer === null) {
    return true;
  }
  const effTarget = Math.min(sent.batchTargetLayer, sent.batchMaxLayers ?? sent.batchTargetLayer);
  if (sent.batchExpectedNextLayer === undefined || sent.batchExpectedNextLayer < effTarget) {
    return false;
  }
  if (!liveCell) {
    return false;
  }
  return liveCell.factionId === myFactionId && liveCell.layers >= effTarget;
}

/**
 * 全量盤面・差分・遅延 actionResult に分散していた一括塗りの結果照合を集約するコントローラを生成する。
 * 受け取る依存は BatchCellReconcilerDeps の最小限に限定する。
 */
export function createBatchCellReconciler(deps: BatchCellReconcilerDeps): BatchCellReconciler {
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  let retryDelay = 32;
  let latestSnapshotGen = 0;
  let latestBoardVersion: number | null = null;
  let latestWsConnSeq: number | null = null;

  const noteBoardVersion = (boardVersion?: number, wsConnSeq?: number, isSnapshot = false) => {
    if (isSnapshot && typeof wsConnSeq === 'number' && Number.isFinite(wsConnSeq)) {
      if (latestWsConnSeq !== wsConnSeq) {
        latestWsConnSeq = wsConnSeq;
        latestBoardVersion = null;
      }
    }
    if (typeof boardVersion === 'number' && Number.isFinite(boardVersion)) {
      if (latestBoardVersion === null || boardVersion > latestBoardVersion) {
        latestBoardVersion = boardVersion;
      }
    }
  };

  const noteSnapshot = (snapshotGen?: number, boardVersion?: number, wsConnSeq?: number) => {
    if (typeof snapshotGen === 'number' && Number.isFinite(snapshotGen)) {
      if (snapshotGen > latestSnapshotGen) latestSnapshotGen = snapshotGen;
    }
    noteBoardVersion(boardVersion, wsConnSeq, true);
  };

  const noteDiff = (boardVersion?: number) => {
    noteBoardVersion(boardVersion);
  };

  const matchesEntryIdentity = (
    entry: UnknownOutcomeBatchCell,
    curUser: { id?: number; logout_id?: string; faction_id: number } | null
  ): boolean => {
    if (entry.wsGen !== deps.wsGenRef.current) return false;
    if (!curUser || curUser.faction_id <= 0) return false;
    if (entry.userId !== undefined && curUser.id !== entry.userId) return false;
    if (entry.logoutId !== undefined && curUser.logout_id !== entry.logoutId) return false;
    if (entry.factionId !== undefined && curUser.faction_id !== entry.factionId) return false;
    return true;
  };

  const reconcile = (buf: SharedBoardBuffers, full = false) => {
    const pending = deps.unknownBatchCellsRef?.current;
    if (full && retryTimer !== undefined) {
      clearTimeout(retryTimer);
      retryTimer = undefined;
      retryDelay = 32;
    }
    if (!pending?.size || deps.timelapseModeRef.current) return;
    const curUser = deps.stateRef.current.user;
    const myFid = curUser?.faction_id ?? 0;
    const remove: Array<{ x: number; y: number }> = [];
    const restore: Array<{ x: number; y: number; colorId?: number | null }> = [];
    let retry = false;
    for (const [key, entry] of pending) {
      if (!matchesEntryIdentity(entry, curUser)) {
        pending.delete(key);
        continue;
      }
      if (full) entry.recheck ??= 'snapshot';
      if (!entry.recheck || myFid <= 0) continue;
      const { x, y, colorId, expectedNextLayer, targetLayer } = entry;
      if (x < 0 || y < 0 || x >= buf.boardWidth || y >= buf.boardHeight) continue;
      const off = (y * buf.boardWidth + x) * CELL_BYTES;
      if (off + CELL_BYTES > buf.rawCells.length || (buf.sabEnabled && !buf.ctrl)) continue;
      const snap = sabTrySnapshotRead(
        buf.ctrl,
        () => ({
          factionId: buf.rawCells[off + 4] | (buf.rawCells[off + 5] << 8),
          layers: buf.rawCells[off + 2],
        }),
        1
      );
      if (!snap.ok) {
        retry = true;
        continue;
      }
      const { factionId, layers } = snap.value;
      const applied = factionId === myFid && layers >= (expectedNextLayer ?? 1);
      const confirmedByPostSuccessSnapshot =
        entry.successSnapshotGen !== undefined && latestSnapshotGen > entry.successSnapshotGen;
      const confirmedByBoardVersion =
        entry.successBoardVersion !== undefined &&
        latestBoardVersion !== null &&
        (entry.successWsConnSeq === undefined || entry.successWsConnSeq === latestWsConnSeq) &&
        latestBoardVersion >= entry.successBoardVersion;
      // 成功応答に盤面差分が追いつくまでは次の層も計画しない。
      // ただし成功応答後に取得開始した全盤面または確定版以上の盤面なら現在の所有者・層数で確定する。
      if (
        !applied &&
        entry.recheck === 'success' &&
        !confirmedByPostSuccessSnapshot &&
        !confirmedByBoardVersion
      ) {
        continue;
      }
      const remaining =
        applied &&
        targetLayer != null &&
        layers < Math.min(targetLayer, entry.maxLayers ?? targetLayer);
      pending.delete(key);
      if (
        entry.selectionGen === undefined ||
        entry.selectionGen !== deps.multiSelectSelectionGenRef?.current
      ) {
        continue;
      }
      if (!applied || remaining) {
        restore.push({ x, y, ...(colorId !== undefined ? { colorId } : {}) });
      } else {
        remove.push({ x, y });
      }
    }
    if (remove.length) deps.removeMultiSelectCellsRef.current(remove);
    if (restore.length) deps.restoreMultiSelectCellsRef?.current(restore);
    if (!retry) retryDelay = 32;
    if (retry && retryTimer === undefined) {
      const gen = deps.bufferGenRef.current;
      const ws = deps.wsGenRef.current;
      retryTimer = setTimeout(() => {
        retryTimer = undefined;
        if (
          deps.unmountedRef?.current ||
          buf !== deps.buffersRef.current ||
          gen !== deps.bufferGenRef.current ||
          ws !== deps.wsGenRef.current ||
          deps.timelapseModeRef.current
        ) {
          return;
        }
        const before = pending.size;
        reconcile(buf);
        if (pending.size !== before) deps.scheduleMultiSelectPlanRef.current();
      }, retryDelay);
      retryDelay = Math.min(retryDelay * 2, 1000);
    }
  };

  const reconcileDelayedActionResult = (input: DelayedBatchActionResultInput) => {
    const { status, sent, pendingCell: matchedUnknown, buf, snapshotGen, boardVersion, wsConnSeq } =
      input;
    const coordKey = `${sent.x},${sent.y}`;

    if (matchedUnknown && !matchesEntryIdentity(matchedUnknown, deps.stateRef.current.user)) {
      deps.unknownBatchCellsRef?.current.delete(coordKey);
      return;
    }

    if (matchedUnknown && status !== STATUS_OK) {
      if (
        matchedUnknown.recheck === 'success' ||
        (status !== STATUS_ERROR && status !== STATUS_WAR_CONFIRM)
      ) {
        return;
      }
      deps.unknownBatchCellsRef?.current.delete(coordKey);
    }

    if (status === STATUS_OK) {
      if (!sent.wasBatch) return;
      if (matchedUnknown) {
        const target = matchedUnknown.targetLayer;
        if (
          target == null ||
          (matchedUnknown.expectedNextLayer ?? 0) >=
            Math.min(target, matchedUnknown.maxLayers ?? target)
        ) {
          deps.unknownBatchCellsRef?.current.delete(coordKey);
          if (
            matchedUnknown.selectionGen !== undefined &&
            matchedUnknown.selectionGen === deps.multiSelectSelectionGenRef?.current
          ) {
            deps.removeMultiSelectCellsRef.current([{ x: sent.x, y: sent.y }]);
          }
        } else {
          matchedUnknown.recheck = 'success';
          matchedUnknown.successSnapshotGen =
            typeof snapshotGen === 'number' && Number.isFinite(snapshotGen)
              ? snapshotGen
              : latestSnapshotGen;
          if (typeof boardVersion === 'number' && Number.isFinite(boardVersion)) {
            matchedUnknown.successBoardVersion = boardVersion;
            matchedUnknown.successWsConnSeq =
              typeof wsConnSeq === 'number' && Number.isFinite(wsConnSeq)
                ? wsConnSeq
                : (latestWsConnSeq ?? undefined);
          }
          if (buf) reconcile(buf);
        }
        deps.scheduleMultiSelectPlanRef.current();
        return;
      }

      const myFid = deps.stateRef.current.user?.faction_id ?? 0;
      let liveCell: { factionId: number; layers: number } | null = null;
      if (
        buf &&
        sent.x >= 0 &&
        sent.y >= 0 &&
        sent.x < buf.boardWidth &&
        sent.y < buf.boardHeight
      ) {
        const off = (sent.y * buf.boardWidth + sent.x) * CELL_BYTES;
        if (off + CELL_BYTES <= buf.rawCells.length) {
          const snap = sabTrySnapshotRead(buf.ctrl, () => ({
            factionId: buf.rawCells[off + 4] | (buf.rawCells[off + 5] << 8),
            layers: buf.rawCells[off + 2],
          }));
          if (snap.ok) {
            liveCell = snap.value;
          }
        }
      }
      if (
        shouldRemoveTimedOutBatchCell(
          sent,
          deps.multiSelectSelectionGenRef?.current,
          myFid,
          liveCell
        )
      ) {
        deps.removeMultiSelectCellsRef.current([{ x: sent.x, y: sent.y }]);
      }
      deps.scheduleMultiSelectPlanRef.current();
      return;
    }

    if (
      sent.wasBatch &&
      matchedUnknown &&
      matchedUnknown.selectionGen !== undefined &&
      matchedUnknown.selectionGen === deps.multiSelectSelectionGenRef?.current
    ) {
      // サーバー側で失敗・拒否が確定したマスは AP 未消費のため再実行候補へ戻す
      deps.restoreMultiSelectCellsRef?.current([
        {
          x: matchedUnknown.x,
          y: matchedUnknown.y,
          ...(matchedUnknown.colorId !== undefined ? { colorId: matchedUnknown.colorId } : {}),
        },
      ]);
      deps.scheduleMultiSelectPlanRef.current();
    }
  };

  return {
    noteSnapshot,
    noteDiff,
    reconcile,
    reconcileDelayedActionResult,
  };
}
