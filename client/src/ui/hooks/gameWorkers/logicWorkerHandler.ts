import { inspectContexts } from './inspectSync';
import { finishSnapshotLabels } from '../../../timelapse-standalone/playback';
import { Dispatch, StateUpdater } from 'preact/hooks';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { formatAp } from '../../../shared/apFormat';
import { MultiSelectPlan } from '../../../shared/multiPaint';
import { FactionClusterAnchor, HoverInfo } from '../../../shared/protocol';
import { PendingWarAction } from '../../appHelpers';
import { AddToastFn, RefBox } from '../useNotificationController';
import { TimelapseCacheEntry } from '../useTimelapseController';

export interface LogicWorkerHandlerDeps {
  renderer: BoardGLRenderer;
  logicWorkerRef: RefBox<Worker | null>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    selectedCell: { x: number; y: number } | null;
    diplomacy?: {
      wars?: ReadonlyArray<unknown>;
      protectorates?: ReadonlyArray<unknown>;
    };
  }>;
  unmountedRef: RefBox<boolean>;
  hoverInspectReqIdRef: RefBox<number>;
  hoverInspectFailedRef?: RefBox<boolean>;
  selectInspectReqIdRef: RefBox<number>;
  pendingWarInspectReqIdRef: RefBox<number>;
  pendingWarRef: RefBox<PendingWarAction | null>;
  hoverInfoRef: RefBox<HoverInfo | null>;
  selectedInfoRef: RefBox<HoverInfo | null>;
  refreshActiveInspectRef?: RefBox<(slot?: 'hover' | 'selected' | 'pendingWar') => void>;
  inspectFailRetryTimersRef?: RefBox<{ hover: number | null; selected: number | null }>;
  inspectFailRetryCountsRef?: RefBox<{ hover: number; selected: number }>;
  factionLabelsRef: RefBox<FactionClusterAnchor[]>;
  labelDirtyRef: RefBox<boolean>;
  labelGenRef: RefBox<number>;
  boardLabelVersionRef: RefBox<number>;
  inFlightLabelBoardVersionRef: RefBox<number>;
  acceptedLabelVersionRef: RefBox<number | null>;
  labelRecomputeInFlightRef: RefBox<boolean>;
  labelsStaleRef: RefBox<boolean>;
  labelFailRetryCountRef: RefBox<number>;
  recomputeTimerRef: RefBox<number | null>;
  recomputeFirstPendingAtRef: RefBox<number | null>;
  labelFailRetryTimerRef: RefBox<number | null>;
  pendingFocusFactionRef: RefBox<number | null>;
  focusFactionAnchorRef: RefBox<(fid: number) => void>;
  showFactionNamesRef: RefBox<boolean>;
  rendererRef?: RefBox<{ overlayMode: number } | null>;
  timelapseModeRef: RefBox<boolean>;
  timelapseCacheRef: RefBox<Map<number, TimelapseCacheEntry>>;
  lastTimelapseFrameIdRef: RefBox<number | null>;
  inFlightTimelapseLabelsRef: RefBox<
    Map<number, { frameId: number; deferApply: boolean }>
  >;
  applyMultiSelectPlanResult: (reqId: number, plan: MultiSelectPlan) => boolean;
  applyMultiSelectPlanFailed: (reqId: number) => boolean;
  resolveTimelapseLabelWaiter: (labelGen: number | undefined) => void;
  clearScheduledLabelRecompute: () => void;
  clearLabelFailRetry: () => void;
  notifyInspectListeners: () => void;
  setPendingWar: Dispatch<StateUpdater<PendingWarAction | null>>;
  addToast: AddToastFn;
}

const MAX_INSPECT_FAIL_RETRIES = 3;

/** 勢力名表示またはライブ保護国モード（表示する関係線の端点が必要）のいずれかでアンカー更新が要るか */
function needsLiveFactionAnchors(
  deps: Pick<LogicWorkerHandlerDeps, 'showFactionNamesRef' | 'rendererRef' | 'stateRef'>
): boolean {
  if (deps.showFactionNamesRef.current) return true;
  if (deps.rendererRef?.current?.overlayMode === 6) {
    const prots = deps.stateRef.current.diplomacy?.protectorates;
    // 未提供時は安全側で計算し、明示的に0件のときのみ全盤面中心計算を省略する
    return prots === undefined ? true : prots.length > 0;
  }
  return false;
}

/** Logic Worker のメッセージ受信ハンドラを生成する */
export function createLogicWorkerMessageHandler(
  deps: LogicWorkerHandlerDeps
): (ev: MessageEvent) => void {
  const { renderer } = deps;
  const fallbackRetryTimers = { hover: null as number | null, selected: null as number | null };
  const fallbackRetryCounts = { hover: 0, selected: 0 };
  const getRetryTimers = () => deps.inspectFailRetryTimersRef?.current ?? fallbackRetryTimers;
  const getRetryCounts = () => deps.inspectFailRetryCountsRef?.current ?? fallbackRetryCounts;

  const retryTargetKeys: { hover: string | null; selected: string | null } = {
    hover: null,
    selected: null,
  };
  const retryTimerReqIds: { hover: number | null; selected: number | null } = {
    hover: null,
    selected: null,
  };

  const getCurrentInspectTargetKey = (slot: 'hover' | 'selected'): string | null => {
    if (slot === 'selected') {
      const sel = deps.stateRef?.current?.selectedCell;
      return sel ? `${sel.x},${sel.y}` : null;
    }
    const r = deps.renderer as { hoverX?: number; hoverY?: number } | undefined;
    if (
      r &&
      typeof r.hoverX === 'number' &&
      typeof r.hoverY === 'number' &&
      r.hoverX >= 0 &&
      r.hoverY >= 0
    ) {
      return `${r.hoverX},${r.hoverY}`;
    }
    return null;
  };

  const clearInspectRetryTimer = (slot: 'hover' | 'selected') => {
    const timers = getRetryTimers();
    if (timers[slot] !== null) {
      window.clearTimeout(timers[slot]!);
      timers[slot] = null;
    }
    retryTimerReqIds[slot] = null;
  };

  const scheduleInspectRecovery = (slot: 'hover' | 'selected', expectedReqId: number) => {
    if (
      deps.unmountedRef?.current ||
      deps.timelapseModeRef?.current ||
      !deps.refreshActiveInspectRef?.current
    ) {
      return;
    }
    const timers = getRetryTimers();
    const counts = getRetryCounts();
    const targetKey = getCurrentInspectTargetKey(slot);
    if (targetKey !== null && retryTargetKeys[slot] !== null && retryTargetKeys[slot] !== targetKey) {
      // 別セルへ対象が変わった場合のみ再試行回数を初期化し、旧タイマーを破棄する
      clearInspectRetryTimer(slot);
      counts[slot] = 0;
    } else if (timers[slot] !== null && retryTimerReqIds[slot] !== expectedReqId) {
      // 同一スロットでより新しい要求が失敗した場合は旧要求のタイマーを置き換える（同一対象の回数は維持）
      clearInspectRetryTimer(slot);
    }
    if (targetKey !== null) {
      retryTargetKeys[slot] = targetKey;
    }
    if (timers[slot] !== null || counts[slot] >= MAX_INSPECT_FAIL_RETRIES) {
      return;
    }
    const delay = Math.min(2000, 200 * (1 << counts[slot]));
    counts[slot] += 1;
    retryTimerReqIds[slot] = expectedReqId;
    timers[slot] = window.setTimeout(() => {
      timers[slot] = null;
      retryTimerReqIds[slot] = null;
      if (deps.unmountedRef?.current || deps.timelapseModeRef?.current) return;
      const curReqId =
        slot === 'hover' ? deps.hoverInspectReqIdRef.current : deps.selectInspectReqIdRef.current;
      if (curReqId !== expectedReqId) return;
      deps.refreshActiveInspectRef?.current(slot);
    }, delay);
  };

  return (ev: MessageEvent) => {
    const msg = ev.data;
    if ((msg.type === 'inspectResult' || msg.type === 'inspectFailed') && msg.revision !== undefined) {
      const worker = deps.logicWorkerRef.current;
      if (!worker || inspectContexts.get(worker)?.revision !== msg.revision) return;
    }
    if (msg.type === 'inspectResult') {
      const info = msg.info as HoverInfo | null;
      if (msg.requestId === deps.hoverInspectReqIdRef.current) {
        clearInspectRetryTimer('hover');
        getRetryCounts().hover = 0;
        retryTargetKeys.hover = null;
        if (deps.hoverInspectFailedRef) deps.hoverInspectFailedRef.current = false;
        deps.hoverInfoRef.current = info;
        // 版付き要求では選択を独立に再照会するため、軽量なホバー結果で上書きしない。
        const sel = deps.stateRef.current.selectedCell;
        if (
          msg.revision === undefined &&
          sel &&
          info &&
          info.x === sel.x &&
          info.y === sel.y &&
          msg.requestId >= deps.selectInspectReqIdRef.current
        ) {
          deps.selectedInfoRef.current = info;
        }
        deps.notifyInspectListeners();
      } else if (msg.requestId === deps.selectInspectReqIdRef.current) {
        clearInspectRetryTimer('selected');
        getRetryCounts().selected = 0;
        retryTargetKeys.selected = null;
        deps.selectedInfoRef.current = info;
        deps.notifyInspectListeners();
      } else if (msg.requestId === deps.pendingWarInspectReqIdRef.current) {
        const pw = deps.pendingWarRef.current;
        if (!pw) return;
        if (info && (info.x !== pw.x || info.y !== pw.y)) return;
        if (!info || !info.canExecute || !info.needsWarConfirm || info.factionId !== pw.targetFactionId) {
          deps.setPendingWar(null);
          deps.addToast(
            info?.blockedReason
              ? `開戦確認をキャンセルしました: ${info.blockedReason}`
              : '対象マスの状態が変化したため開戦確認をキャンセルしました',
            'info'
          );
        } else if (info.costAp !== pw.costAp) {
          const prevCost = pw.costAp;
          deps.setPendingWar((prev) =>
            prev && prev.x === pw.x && prev.y === pw.y && prev.targetFactionId === pw.targetFactionId
              ? { ...prev, costAp: info.costAp }
              : prev
          );
          deps.addToast(
            `状態変化により必要APが ${formatAp(prevCost)} AP → ${formatAp(info.costAp)} AP に更新されました`,
            'info'
          );
        }
      }
    } else if (msg.type === 'inspectFailed') {
      const slot = msg.slot as 'hover' | 'selected' | 'pendingWar' | undefined;
      if (
        (slot === 'hover' || slot === undefined) &&
        msg.requestId === deps.hoverInspectReqIdRef.current
      ) {
        deps.hoverInfoRef.current = null;
        if (deps.hoverInspectFailedRef) deps.hoverInspectFailedRef.current = true;
        deps.notifyInspectListeners();
        scheduleInspectRecovery('hover', msg.requestId);
      } else if (slot === 'selected' && msg.requestId === deps.selectInspectReqIdRef.current) {
        deps.selectedInfoRef.current = null;
        deps.notifyInspectListeners();
        scheduleInspectRecovery('selected', msg.requestId);
      } else if (
        slot === 'pendingWar' &&
        msg.requestId === deps.pendingWarInspectReqIdRef.current
      ) {
        if (deps.pendingWarRef.current) {
          deps.setPendingWar(null);
          deps.addToast(
            '盤面の更新が集中しているため開戦確認をキャンセルしました。再度お試しください',
            'info'
          );
        }
      }
    } else if (msg.type === 'multiSelectPlanResult') {
      if (deps.applyMultiSelectPlanResult(msg.requestId, msg.plan as MultiSelectPlan)) {
        deps.labelDirtyRef.current = true;
        renderer.requestRender();
      }
    } else if (msg.type === 'multiSelectPlanFailed') {
      if (deps.applyMultiSelectPlanFailed(msg.requestId)) {
        deps.labelDirtyRef.current = true;
        renderer.requestRender();
      }
    } else if (msg.type === 'factionLabels') {
      const labels = msg.labels as FactionClusterAnchor[];
      const inFlightTl =
        msg.labelGen !== undefined
          ? deps.inFlightTimelapseLabelsRef.current.get(msg.labelGen)
          : undefined;
      // 再生中に到着した通常盤面や、期限切れの要求に対する応答は反映しない。
      if (deps.timelapseModeRef.current && !inFlightTl) return;
      if (msg.labelGen !== undefined) {
        finishSnapshotLabels(deps.inFlightTimelapseLabelsRef.current, msg.labelGen, deps.labelGenRef.current);
      }
      if (deps.timelapseModeRef.current && inFlightTl) {
        const entry = deps.timelapseCacheRef.current.get(inFlightTl.frameId);
        if (entry) {
          entry.labels = labels;
        }
      }
      if (msg.labelGen !== undefined && msg.labelGen !== deps.labelGenRef.current) return;
      deps.clearLabelFailRetry();
      deps.labelFailRetryCountRef.current = 0;
      deps.resolveTimelapseLabelWaiter(msg.labelGen);
      deps.labelRecomputeInFlightRef.current = false;
      if (inFlightTl?.deferApply) {
        // showTimelapseFrameAt が盤面アップロードと同時にラベルを反映するためここでは描画しない
        return;
      }
      if (
        deps.timelapseModeRef.current &&
        inFlightTl &&
        deps.lastTimelapseFrameIdRef.current !== null &&
        inFlightTl.frameId !== deps.lastTimelapseFrameIdRef.current
      ) {
        // 表示中のフレーム ID と一致しない応答はキャッシュのみ更新し画面表示は上書きしない
        return;
      }
      deps.factionLabelsRef.current = labels;
      // 要求中の版は次の再計算ですぐ更新されるため、実際に受理した版を別に保持する。
      if (deps.acceptedLabelVersionRef) {
        deps.acceptedLabelVersionRef.current = !deps.timelapseModeRef.current && !inFlightTl &&
          msg.labelGen !== undefined ? deps.inFlightLabelBoardVersionRef.current : null;
      }
      const hasNewerBoardChange =
        !deps.timelapseModeRef.current &&
        deps.inFlightLabelBoardVersionRef.current !== deps.boardLabelVersionRef.current;
      deps.labelsStaleRef.current = hasNewerBoardChange;
      deps.labelDirtyRef.current = true;
      renderer.requestRender();
      if (deps.pendingFocusFactionRef.current !== null && !deps.timelapseModeRef.current) {
        if (hasNewerBoardChange && deps.logicWorkerRef.current) {
          deps.clearScheduledLabelRecompute();
          deps.labelsStaleRef.current = false;
          deps.labelRecomputeInFlightRef.current = true;
          deps.inFlightLabelBoardVersionRef.current = deps.boardLabelVersionRef.current;
          const labelGen = ++deps.labelGenRef.current;
          deps.logicWorkerRef.current.postMessage({ type: 'recomputeLabels', labelGen });
        } else {
          const targetFid = deps.pendingFocusFactionRef.current;
          deps.pendingFocusFactionRef.current = null;
          deps.focusFactionAnchorRef.current(targetFid);
        }
      } else if (
        hasNewerBoardChange &&
        !deps.timelapseModeRef.current &&
        needsLiveFactionAnchors(deps) &&
        deps.recomputeTimerRef.current === null &&
        deps.logicWorkerRef.current
      ) {
        deps.labelsStaleRef.current = false;
        deps.labelRecomputeInFlightRef.current = true;
        deps.inFlightLabelBoardVersionRef.current = deps.boardLabelVersionRef.current;
        const labelGen = ++deps.labelGenRef.current;
        deps.logicWorkerRef.current.postMessage({ type: 'recomputeLabels', labelGen });
      }
    } else if (msg.type === 'factionLabelsFailed') {
      if (deps.timelapseModeRef.current &&
        (msg.labelGen === undefined || !deps.inFlightTimelapseLabelsRef.current.has(msg.labelGen))) return;
      if (msg.labelGen !== undefined) {
        finishSnapshotLabels(deps.inFlightTimelapseLabelsRef.current, msg.labelGen, deps.labelGenRef.current);
      }
      if (msg.labelGen !== undefined && msg.labelGen !== deps.labelGenRef.current) return;
      deps.resolveTimelapseLabelWaiter(msg.labelGen);
      deps.labelRecomputeInFlightRef.current = false;
      if (!deps.timelapseModeRef.current) {
        deps.labelsStaleRef.current = true;
        if (
          (needsLiveFactionAnchors(deps) || deps.factionLabelsRef.current.length === 0) &&
          deps.recomputeTimerRef.current === null &&
          deps.labelFailRetryTimerRef.current === null &&
          deps.labelFailRetryCountRef.current < 5 &&
          deps.logicWorkerRef.current
        ) {
          const retryDelay = Math.min(4000, 250 * (1 << deps.labelFailRetryCountRef.current));
          deps.labelFailRetryCountRef.current += 1;
          deps.labelFailRetryTimerRef.current = window.setTimeout(() => {
            deps.labelFailRetryTimerRef.current = null;
            if (
              deps.unmountedRef.current ||
              deps.timelapseModeRef.current ||
              deps.labelRecomputeInFlightRef.current ||
              (!needsLiveFactionAnchors(deps) && deps.factionLabelsRef.current.length > 0) ||
              !deps.logicWorkerRef.current
            ) {
              return;
            }
            deps.labelsStaleRef.current = false;
            deps.labelRecomputeInFlightRef.current = true;
            deps.inFlightLabelBoardVersionRef.current = deps.boardLabelVersionRef.current;
            const labelGen = ++deps.labelGenRef.current;
            deps.logicWorkerRef.current.postMessage({ type: 'recomputeLabels', labelGen });
          }, retryDelay);
        }
      }
      if (deps.pendingFocusFactionRef.current !== null) {
        const targetFid = deps.pendingFocusFactionRef.current;
        deps.pendingFocusFactionRef.current = null;
        if (!deps.timelapseModeRef.current) {
          deps.focusFactionAnchorRef.current(targetFid);
        }
      }
    }
  };
}

/** 自動再試行の上限は維持し、保存操作から現行版だけを一度要求する。 */
export function retryMapLabels(deps: Pick<LogicWorkerHandlerDeps,
  'logicWorkerRef' | 'timelapseModeRef' | 'labelRecomputeInFlightRef' | 'labelFailRetryCountRef' |
  'boardLabelVersionRef' | 'acceptedLabelVersionRef' | 'inFlightLabelBoardVersionRef' |
  'labelGenRef' | 'labelsStaleRef' | 'clearScheduledLabelRecompute' | 'clearLabelFailRetry'>) {
  const worker = deps.logicWorkerRef.current;
  const version = deps.boardLabelVersionRef.current;
  if (!worker || deps.timelapseModeRef.current || deps.labelFailRetryCountRef.current < 5 ||
      deps.labelRecomputeInFlightRef.current || deps.acceptedLabelVersionRef.current === version) return;
  deps.clearScheduledLabelRecompute();
  deps.clearLabelFailRetry();
  deps.labelsStaleRef.current = false;
  deps.labelRecomputeInFlightRef.current = true;
  deps.inFlightLabelBoardVersionRef.current = version;
  worker.postMessage({ type: 'recomputeLabels', labelGen: ++deps.labelGenRef.current });
}

/** 盤面サイズに応じたデバウンス・最大待機時間付き勢力ラベル再計算スケジューラを生成する */
export function createScheduleLabelRecompute(
  logicWorker: Worker,
  deps: Pick<
    LogicWorkerHandlerDeps,
    | 'boardLabelVersionRef'
    | 'showFactionNamesRef'
    | 'rendererRef'
    | 'labelsStaleRef'
    | 'clearLabelFailRetry'
    | 'recomputeTimerRef'
    | 'recomputeFirstPendingAtRef'
    | 'stateRef'
    | 'timelapseModeRef'
    | 'labelRecomputeInFlightRef'
    | 'inFlightLabelBoardVersionRef'
    | 'labelGenRef'
  >
): () => void {
  return () => {
    deps.boardLabelVersionRef.current += 1;
    if (!needsLiveFactionAnchors(deps)) {
      deps.labelsStaleRef.current = true;
      return;
    }
    deps.clearLabelFailRetry();
    if (deps.recomputeTimerRef.current !== null) {
      window.clearTimeout(deps.recomputeTimerRef.current);
      deps.recomputeTimerRef.current = null;
    }
    const now = performance.now();
    if (deps.recomputeFirstPendingAtRef.current === null) {
      deps.recomputeFirstPendingAtRef.current = now;
    }
    const sz = Math.max(deps.stateRef.current.boardWidth, deps.stateRef.current.boardHeight);
    const delayMs = sz <= 250 ? 400 : sz <= 500 ? 800 : 1500;
    const maxWaitMs = sz <= 250 ? 1500 : sz <= 500 ? 2500 : 4000;
    const remainMax = Math.max(0, maxWaitMs - (now - deps.recomputeFirstPendingAtRef.current));
    const nextDelay = Math.min(delayMs, remainMax);
    deps.recomputeTimerRef.current = window.setTimeout(() => {
      deps.recomputeTimerRef.current = null;
      deps.recomputeFirstPendingAtRef.current = null;
      if (deps.timelapseModeRef.current || !needsLiveFactionAnchors(deps)) return;
      if (deps.labelRecomputeInFlightRef.current) {
        deps.labelsStaleRef.current = true;
        return;
      }
      deps.labelsStaleRef.current = false;
      deps.labelRecomputeInFlightRef.current = true;
      deps.inFlightLabelBoardVersionRef.current = deps.boardLabelVersionRef.current;
      const labelGen = ++deps.labelGenRef.current;
      logicWorker.postMessage({ type: 'recomputeLabels', labelGen });
    }, nextDelay);
  };
}
