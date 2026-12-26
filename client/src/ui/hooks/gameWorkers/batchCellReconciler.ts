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
  appliedOwner?: number;
  appliedLayers?: number;
}

export interface BatchCellReconciler {
  /** 全量盤面到着時に snapshotGen / boardVersion / wsConnSeq / bufferGen を記録する */
  noteSnapshot: (
    snapshotGen?: number,
    boardVersion?: number,
    wsConnSeq?: number,
    bufferGen?: number,
    synced?: boolean
  ) => void;
  /** 保留差分再生完了後に盤面全量同期の照合可能状態を確定する */
  noteBoardReconcileReady: (
    bufferGen?: number,
    wsConnSeq?: number,
    boardVersion?: number
  ) => boolean;
  /** 開発度スナップショット到着時に現行の接続・バッファ世代と一致する場合のみ同期済みとして記録する */
  noteDevSnapshot: (bufferGen?: number, wsConnSeq?: number, version?: number | null) => boolean;
  noteDevDiff: (version: number) => void;
  invalidateDev: () => void;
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
    'wasBatch' | 'mode' | 'batchSelectionGen' | 'batchTargetLayer' | 'batchExpectedNextLayer' | 'batchMaxLayers' | 'batchExpectedOwner'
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
  const expectedOwner = sent.batchExpectedOwner ?? myFactionId;
  // 同盟国への1層取得は予定領有者の一致確認付き成功応答を反映待ちの盤面より優先する。
  // 自勢力の重ね塗り等は送信時の予測層数で完了確定せず、実際の盤面層数で目標到達を確認する。
  if (
    sent.batchExpectedOwner !== undefined &&
    sent.batchExpectedOwner !== myFactionId &&
    effTarget <= 1
  ) {
    return true;
  }
  if (!liveCell) {
    return false;
  }
  return liveCell.factionId === expectedOwner && liveCell.layers >= effTarget;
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
  let latestBufferGen: number | null = null;
  let boardSnapshotSynced = true;
  let devSnapshotSynced = false;
  let latestDevVersion: number | null = null;
  const invalidateDev = () => {
    latestDevVersion = null;
    devSnapshotSynced = false;
  };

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

  const noteSnapshot = (
    snapshotGen?: number,
    boardVersion?: number,
    wsConnSeq?: number,
    bufferGen?: number,
    synced = true
  ) => {
    if (typeof snapshotGen === 'number' && Number.isFinite(snapshotGen)) {
      if (snapshotGen > latestSnapshotGen) latestSnapshotGen = snapshotGen;
    }
    if (typeof bufferGen === 'number' && Number.isFinite(bufferGen)) {
      latestBufferGen = bufferGen;
    }
    boardSnapshotSynced = synced;
    // 新しい全量盤面到着後は、対応する正式な開発度スナップショット到着まで isDevelop の照合を保留する
    invalidateDev();
    noteBoardVersion(boardVersion, wsConnSeq, true);
  };

  const noteBoardReconcileReady = (
    bufferGen?: number,
    wsConnSeq?: number,
    boardVersion?: number
  ): boolean => {
    if (
      typeof bufferGen === 'number' &&
      Number.isFinite(bufferGen) &&
      latestBufferGen !== null &&
      bufferGen !== latestBufferGen
    ) {
      return false;
    }
    if (
      typeof wsConnSeq === 'number' &&
      Number.isFinite(wsConnSeq) &&
      latestWsConnSeq !== null &&
      wsConnSeq !== latestWsConnSeq
    ) {
      return false;
    }
    boardSnapshotSynced = true;
    noteBoardVersion(boardVersion);
    return true;
  };

  const noteDevSnapshot = (bufferGen?: number, wsConnSeq?: number, version?: number | null): boolean => {
    if (
      typeof bufferGen === 'number' &&
      Number.isFinite(bufferGen) &&
      latestBufferGen !== null &&
      bufferGen !== latestBufferGen
    ) {
      return false;
    }
    if (
      typeof wsConnSeq === 'number' &&
      Number.isFinite(wsConnSeq) &&
      latestWsConnSeq !== null &&
      wsConnSeq !== latestWsConnSeq
    ) {
      return false;
    }
    latestDevVersion = version ?? null;
    devSnapshotSynced = true;
    return true;
  };

  const noteDiff = (boardVersion?: number) => {
    noteBoardVersion(boardVersion);
  };

  const matchesEntryIdentity = (
    entry: NonNullable<SentBatchActionQueueItem['batchActor']>,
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
      if (full && boardSnapshotSynced && (!entry.isDevelop || devSnapshotSynced)) {
        entry.recheck ??= 'snapshot';
      }
      if (!boardSnapshotSynced && entry.recheck === 'snapshot') continue;
      if (entry.isDevelop && (!boardSnapshotSynced || !devSnapshotSynced)) continue;
      if (!entry.recheck || myFid <= 0) continue;
      const { x, y, colorId, expectedNextLayer, targetLayer } = entry;
      if (x < 0 || y < 0 || x >= buf.boardWidth || y >= buf.boardHeight) continue;
      const off = (y * buf.boardWidth + x) * CELL_BYTES;
      if (off + CELL_BYTES > buf.rawCells.length || (buf.sabEnabled && !buf.ctrl)) continue;
      const snap = sabTrySnapshotRead(
        buf.ctrl,
        () => ({
          factionId: buf.rawCells[off + 4] | (buf.rawCells[off + 5] << 8),
          layers: entry.isDevelop
            ? (buf.devCells?.[y * buf.boardWidth + x] ?? 0)
            : buf.rawCells[off + 2],
        }),
        1
      );
      if (!snap.ok) {
        retry = true;
        continue;
      }
      const { factionId, layers } = snap.value;
      const applied = factionId === (entry.expectedOwner ?? myFid) && layers >= (expectedNextLayer ?? 1);
      const hasSuccessVersionGate = entry.successBoardVersion !== undefined;
      const hasSuccessSnapshotGate =
        entry.successSnapshotGen !== undefined && entry.successSnapshotGen > 0;
      const confirmedByPostSuccessSnapshot =
        entry.successSnapshotGen !== undefined && latestSnapshotGen > entry.successSnapshotGen;
      const version = entry.isDevelop ? latestDevVersion : latestBoardVersion;
      const confirmedByBoardVersion =
        entry.successBoardVersion !== undefined &&
        version !== null &&
        (entry.successWsConnSeq === undefined || entry.successWsConnSeq === latestWsConnSeq) &&
        version >= entry.successBoardVersion;
      // 成功応答に盤面差分が追いつくまでは、操作反映前の盤面が目標層に見えていても確定しない。
      // 成功応答後に取得開始した全盤面または確定版以上の盤面なら現在の所有者・層数で確定する。
      // ただし版・snapshotGen ともに未設定の旧形式テスト/応答は full スナップショット到着時に判定する。
      if (
        entry.recheck === 'success' &&
        !confirmedByPostSuccessSnapshot &&
        !confirmedByBoardVersion &&
        (hasSuccessVersionGate || hasSuccessSnapshotGate || !full)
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
    const {
      status,
      sent,
      pendingCell: matchedUnknown,
      buf,
      snapshotGen,
      boardVersion,
      wsConnSeq,
      appliedOwner,
      appliedLayers,
    } = input;
    const coordKey = `${sent.x},${sent.y}`;

    if (sent.batchActor && !matchesEntryIdentity(sent.batchActor, deps.stateRef.current.user)) return;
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
      const myFid = deps.stateRef.current.user?.faction_id ?? 0;
      const hasConfirmedCell =
        typeof appliedOwner === 'number' &&
        Number.isFinite(appliedOwner) &&
        typeof appliedLayers === 'number' &&
        Number.isFinite(appliedLayers);

      // サーバー確定時の領有者・層数がある場合は、古い盤面や全量同期待ちに頼らず即座に判定する
      if (hasConfirmedCell) {
        const expectedOwner =
          matchedUnknown?.expectedOwner ?? sent.batchExpectedOwner ?? myFid;
        const target = matchedUnknown?.targetLayer ?? sent.batchTargetLayer;
        const maxLayers = matchedUnknown?.maxLayers ?? sent.batchMaxLayers;
        const selectionGen = matchedUnknown?.selectionGen ?? sent.batchSelectionGen;
        const colorId = matchedUnknown?.colorId ?? sent.colorId;
        const effTarget =
          target != null ? Math.min(target, maxLayers ?? target) : null;
        const ownerOk = appliedOwner === expectedOwner;
        const layerOk =
          sent.mode === 1 || effTarget === null || appliedLayers >= effTarget;

        deps.unknownBatchCellsRef?.current.delete(coordKey);
        if (
          selectionGen !== undefined &&
          selectionGen === deps.multiSelectSelectionGenRef?.current
        ) {
          if (ownerOk && layerOk) {
            deps.removeMultiSelectCellsRef.current([{ x: sent.x, y: sent.y }]);
          } else {
            deps.restoreMultiSelectCellsRef?.current([
              {
                x: sent.x,
                y: sent.y,
                ...(colorId !== undefined ? { colorId } : {}),
              },
            ]);
          }
        }
        deps.scheduleMultiSelectPlanRef.current();
        return;
      }

      const hasBoardVersion =
        typeof boardVersion === 'number' && Number.isFinite(boardVersion);
      if (matchedUnknown) {
        const target = matchedUnknown.targetLayer;
        const effTarget =
          target != null ? Math.min(target, matchedUnknown.maxLayers ?? target) : null;
        const isLegacyAllySingleLayerCapture =
          !hasBoardVersion &&
          matchedUnknown.expectedOwner !== undefined &&
          matchedUnknown.expectedOwner !== myFid &&
          effTarget !== null &&
          effTarget <= 1;
        const isStaleSelectionImmediateComplete =
          matchedUnknown.selectionGen !== deps.multiSelectSelectionGenRef?.current &&
          effTarget !== null &&
          (matchedUnknown.expectedNextLayer ?? 0) >= effTarget;
        if (
          target == null ||
          isLegacyAllySingleLayerCapture ||
          isStaleSelectionImmediateComplete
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
          if (hasBoardVersion) {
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

      // 版番号が応答にあるのに pendingCell がない場合は、操作反映前の盤面で誤解除しないよう版到達まで保留する
      if (hasBoardVersion) {
        const effectiveConnSeq =
          typeof wsConnSeq === 'number' && Number.isFinite(wsConnSeq)
            ? wsConnSeq
            : (latestWsConnSeq ?? undefined);
        const version = sent.mode === 3 ? latestDevVersion : latestBoardVersion;
        const alreadyConfirmedByVersion =
          version !== null &&
          (effectiveConnSeq === undefined || effectiveConnSeq === latestWsConnSeq) &&
          version >= boardVersion;
        if (!alreadyConfirmedByVersion) {
          deps.unknownBatchCellsRef?.current.set(coordKey, {
            recheck: 'success',
            successSnapshotGen:
              typeof snapshotGen === 'number' && Number.isFinite(snapshotGen)
                ? snapshotGen
                : latestSnapshotGen,
            successBoardVersion: boardVersion,
            successWsConnSeq: effectiveConnSeq,
            actionId: sent.id,
            wsGen: sent.batchActor?.wsGen ?? deps.wsGenRef.current,
            userId: sent.batchActor?.userId,
            logoutId: sent.batchActor?.logoutId,
            factionId: sent.batchActor?.factionId,
            expectedOwner: sent.batchExpectedOwner,
            x: sent.x,
            y: sent.y,
            colorId: sent.colorId,
            selectionGen: sent.batchSelectionGen,
            targetLayer: sent.batchTargetLayer,
            expectedNextLayer: sent.batchExpectedNextLayer,
            maxLayers: sent.batchMaxLayers,
            ...(sent.mode === 3 ? { isDevelop: true } : {}),
          });
          deps.scheduleMultiSelectPlanRef.current();
          return;
        }
      }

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
            layers: sent.mode === 3
              ? (devSnapshotSynced && boardSnapshotSynced ? buf.devCells?.[off / CELL_BYTES] ?? 0 : 0)
              : buf.rawCells[off + 2],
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
    noteBoardReconcileReady,
    noteDevSnapshot,
    invalidateDev,
    noteDevDiff(version) {
      if (devSnapshotSynced && Number.isFinite(version)) latestDevVersion = Math.max(latestDevVersion ?? 0, version);
    },
    noteDiff,
    reconcile,
    reconcileDelayedActionResult,
  };
}
