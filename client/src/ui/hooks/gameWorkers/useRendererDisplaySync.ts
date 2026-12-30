import { Dispatch, StateUpdater, useEffect } from 'preact/hooks';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { AutoPaintEditTool } from '../../../shared/autoPaint';
import {
  AutoPaintDraft,
  CELL_BYTES,
  FactionClusterAnchor,
  FactionSummary,
  MAX_LAYERS,
  DEFAULT_MAX_DEVELOPMENT,
  OverlayMode,
  packAllCellsToRgba8ui,
  TimelapseFactionMeta,
  UserProfile,
} from '../../../shared/protocol';
import { isLiveBoardBufferReady, SharedBoardBuffers } from '../../../shared/sab';
import { resolveTimelapseFactionName } from '../../../shared/timelapse';
import { saveBoolPref } from '../../appHelpers';
import { RefBox } from '../useNotificationController';
import { TimelapseCacheEntry } from '../useTimelapseController';

const EMPTY_WAR_SET = new Set<number>();

/** ライブ/タイムラプス共通の勢力名マップ構築（録画ではフレーム時点の名前を優先する） */
export function buildFactionNamesMap(
  factions: ReadonlyArray<{ id: number; name: string }>,
  frameId?: number | null
): Map<number, string> {
  const namesMap = new Map<number, string>();
  for (const f of factions) {
    namesMap.set(
      f.id,
      frameId !== undefined
        ? (resolveTimelapseFactionName(f as TimelapseFactionMeta, frameId) ?? f.name)
        : f.name
    );
  }
  return namesMap;
}

/** 通常描画・フレーム適用・GL復旧で共通の勢力メタデータ更新経路 */
export function syncRendererFactionMetadata(
  renderer: Pick<BoardGLRenderer, 'updateFactionMetadata'> | null | undefined,
  params: {
    factions: Pick<FactionSummary, 'id' | 'color_id'>[];
    myFactionId: number;
    myWarSet: Set<number>;
    alliances: Parameters<BoardGLRenderer['updateFactionMetadata']>[3];
    myTruceSet?: ReadonlySet<number>;
    protectorates?: Parameters<BoardGLRenderer['updateFactionMetadata']>[5];
    factionNames?: Parameters<BoardGLRenderer['updateFactionMetadata']>[6];
  }
): void {
  renderer?.updateFactionMetadata(
    params.factions,
    params.myFactionId,
    params.myWarSet,
    params.alliances,
    params.myTruceSet,
    params.protectorates,
    params.factionNames
  );
}

/** 非SABのルール変更時に現行バッファがスナップショット受理済みなら再パック＋全量転送する */
export function syncNonSabDisplayRulesToBoard(
  curBuf: SharedBoardBuffers | null | undefined,
  renderer: BoardGLRenderer | null | undefined,
  timelapseMode: boolean,
  assimilationRequiredTicks: number,
  maxLayers: number
): boolean {
  if (
    !isLiveBoardBufferReady(curBuf) ||
    curBuf.sabEnabled ||
    curBuf.rawCells.byteLength !== curBuf.boardWidth * curBuf.boardHeight * CELL_BYTES
  ) {
    return false;
  }
  const curW = curBuf.boardWidth;
  const curH = curBuf.boardHeight;
  packAllCellsToRgba8ui(
    curBuf.rawCells,
    curBuf.gpuTex,
    curW,
    assimilationRequiredTicks,
    maxLayers,
    curH
  );
  if (!timelapseMode) {
    renderer?.uploadFullBoard(curBuf.gpuTex, curW, undefined, curH);
  }
  return true;
}

export interface UseRendererDisplaySyncParams {
  rendererRef: RefBox<BoardGLRenderer | null>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  netWorkerRef: RefBox<Worker | null>;
  logicWorkerRef: RefBox<Worker | null>;
  labelDirtyRef: RefBox<boolean>;
  labelsStaleRef: RefBox<boolean>;
  boardLabelVersionRef: RefBox<number>;
  inFlightLabelBoardVersionRef: RefBox<number>;
  labelRecomputeInFlightRef: RefBox<boolean>;
  labelFailRetryCountRef: RefBox<number>;
  labelGenRef: RefBox<number>;
  recomputeTimerRef: RefBox<number | null>;
  labelFailRetryTimerRef: RefBox<number | null>;
  factionLabelsRef: RefBox<FactionClusterAnchor[]>;
  timelapseModeRef: RefBox<boolean>;
  timelapseCacheRef: RefBox<Map<number, TimelapseCacheEntry>>;
  lastTimelapseFrameIdRef: RefBox<number | null>;
  lastTimelapseGpuRef: RefBox<{
    gpu: Uint8Array;
    raw?: Uint8Array;
    boardWidth: number;
    boardHeight: number;
  } | null>;
  effectiveFactionsForRender: Pick<FactionSummary, 'id' | 'color_id'>[];
  displayConfirmed?: boolean;
  factions: FactionSummary[];
  timelapseMode: boolean;
  user: UserProfile | null;
  myWarSet: Set<number>;
  myTruceSet?: ReadonlySet<number>;
  alliances?: import("../../../shared/protocol").Alliance[];
  protectorates?: ReadonlyArray<{ suzerain_faction_id: number; protectorate_faction_id: number }>;
  effectiveFactionNamesForRender?: ReadonlyMap<number, string>;
  pinnedFactionId: number;
  setPinnedFactionId: Dispatch<StateUpdater<number>>;
  modal: string | null;
  showFactionNames: boolean;
  effectiveOverlayMode: OverlayMode;
  showCoreMarker: boolean;
  showBorders: boolean;
  showGrid: boolean;
  showAutoPaintTargets: boolean;
  autoPaintEditActive: boolean;
  autoPaintEditTool: AutoPaintEditTool;
  autoPaintDraft: AutoPaintDraft | null;
  autoPaintSelectedRectIndex: number | null;
  highlightedLogArea: unknown;
  seasonMaxLayers?: number;
  seasonMaxDevelopment?: number;
  seasonAssimilationRequiredTicks?: number;
  clearScheduledLabelRecompute: () => void;
  clearLabelFailRetry: () => void;
  requestTimelapseLabels: (
    frameId: number,
    entry: TimelapseCacheEntry,
    waitMaxMs?: number
  ) => Promise<void>;
  requestOverlayRedraw: () => void;
}

/** 勢力メタデータ・表示設定・ラベル再計算・ルール変更時の非 SAB 再パックをレンダラーへ同期する */
export function useRendererDisplaySync({
  rendererRef,
  buffersRef,
  netWorkerRef,
  logicWorkerRef,
  labelDirtyRef,
  labelsStaleRef,
  boardLabelVersionRef,
  inFlightLabelBoardVersionRef,
  labelRecomputeInFlightRef,
  labelFailRetryCountRef,
  labelGenRef,
  recomputeTimerRef,
  labelFailRetryTimerRef,
  factionLabelsRef,
  timelapseModeRef,
  timelapseCacheRef,
  lastTimelapseFrameIdRef,
  lastTimelapseGpuRef,
  effectiveFactionsForRender,
  factions,
  displayConfirmed,
  timelapseMode,
  user,
  myWarSet,
  myTruceSet,
  alliances,
  protectorates,
  effectiveFactionNamesForRender,
  pinnedFactionId,
  setPinnedFactionId,
  modal,
  showFactionNames,
  effectiveOverlayMode,
  showCoreMarker,
  showBorders,
  showGrid,
  showAutoPaintTargets,
  autoPaintEditActive,
  autoPaintEditTool,
  autoPaintDraft,
  autoPaintSelectedRectIndex,
  highlightedLogArea,
  seasonMaxLayers,
  seasonMaxDevelopment,
  seasonAssimilationRequiredTicks,
  clearScheduledLabelRecompute,
  clearLabelFailRetry,
  requestTimelapseLabels,
  requestOverlayRedraw,
}: UseRendererDisplaySyncParams): void {
  useEffect(() => {
    const namesMap =
      effectiveFactionNamesForRender ?? buildFactionNamesMap(factions);
    syncRendererFactionMetadata(rendererRef.current, {
      factions: effectiveFactionsForRender,
      myFactionId: timelapseMode ? 0 : (user?.faction_id ?? 0),
      myWarSet: timelapseMode ? EMPTY_WAR_SET : myWarSet,
      alliances,
      myTruceSet: timelapseMode ? undefined : myTruceSet,
      protectorates,
      factionNames: namesMap,
    });
    labelDirtyRef.current = true;
    rendererRef.current?.requestRender();
    // 勢力削除後などに存在しない勢力のハイライトが残らないようクリアする（タイムラプス再生中は維持）
    if (!timelapseMode && displayConfirmed && pinnedFactionId > 0 && !effectiveFactionsForRender.some((f) => f.id === pinnedFactionId)) {
      setPinnedFactionId(0);
    }
  }, [
    effectiveFactionsForRender,
    effectiveFactionNamesForRender,
    factions,
    displayConfirmed,
    timelapseMode,
    user?.faction_id,
    myWarSet,
    myTruceSet,
    alliances,
    protectorates,
    pinnedFactionId,
    labelDirtyRef,
    rendererRef,
    setPinnedFactionId,
  ]);

  useEffect(() => {
    saveBoolPref('seiryokuzu_show_faction_names', showFactionNames);
    labelDirtyRef.current = true;
    rendererRef.current?.requestRender();
    if (!showFactionNames) {
      // ライブ保護国モード中は関係線の端点更新が必要なため再計算を中止しない
      const needAnchors =
        !timelapseModeRef.current && rendererRef.current?.overlayMode === 6;
      if (needAnchors) return;
      if (recomputeTimerRef.current !== null) {
        clearScheduledLabelRecompute();
        labelsStaleRef.current = true;
      }
      if (factionLabelsRef.current.length > 0 && labelFailRetryTimerRef.current !== null) {
        clearLabelFailRetry();
        labelsStaleRef.current = true;
      }
      return;
    }
    if (timelapseModeRef.current) {
      const frameId = lastTimelapseFrameIdRef.current;
      const entry =
        frameId !== null
          ? (timelapseCacheRef.current.get(frameId) ?? lastTimelapseGpuRef.current)
          : null;
      if (frameId !== null && entry) {
        void requestTimelapseLabels(frameId, entry, 0);
      }
      return;
    }
    if (labelsStaleRef.current && logicWorkerRef.current) {
      clearScheduledLabelRecompute();
      clearLabelFailRetry();
      labelFailRetryCountRef.current = 0;
      labelsStaleRef.current = false;
      labelRecomputeInFlightRef.current = true;
      inFlightLabelBoardVersionRef.current = boardLabelVersionRef.current;
      const labelGen = ++labelGenRef.current;
      logicWorkerRef.current.postMessage({ type: 'recomputeLabels', labelGen });
    }
  }, [
    showFactionNames,
    boardLabelVersionRef,
    clearLabelFailRetry,
    clearScheduledLabelRecompute,
    factionLabelsRef,
    inFlightLabelBoardVersionRef,
    labelDirtyRef,
    labelFailRetryCountRef,
    labelFailRetryTimerRef,
    labelGenRef,
    labelRecomputeInFlightRef,
    labelsStaleRef,
    lastTimelapseFrameIdRef,
    lastTimelapseGpuRef,
    logicWorkerRef,
    recomputeTimerRef,
    rendererRef,
    requestTimelapseLabels,
    timelapseCacheRef,
    timelapseModeRef,
  ]);

  useEffect(() => {
    if (
      modal === 'ranking' &&
      labelsStaleRef.current &&
      !timelapseModeRef.current &&
      logicWorkerRef.current
    ) {
      clearScheduledLabelRecompute();
      clearLabelFailRetry();
      labelFailRetryCountRef.current = 0;
      labelsStaleRef.current = false;
      labelRecomputeInFlightRef.current = true;
      inFlightLabelBoardVersionRef.current = boardLabelVersionRef.current;
      const labelGen = ++labelGenRef.current;
      logicWorkerRef.current.postMessage({ type: 'recomputeLabels', labelGen });
    }
  }, [
    modal,
    boardLabelVersionRef,
    clearLabelFailRetry,
    clearScheduledLabelRecompute,
    inFlightLabelBoardVersionRef,
    labelFailRetryCountRef,
    labelGenRef,
    labelRecomputeInFlightRef,
    labelsStaleRef,
    logicWorkerRef,
    timelapseModeRef,
  ]);

  const hasProtectorates = (protectorates?.length ?? 0) > 0;
  useEffect(() => {
    if (rendererRef.current) {
      rendererRef.current.overlayMode = effectiveOverlayMode;
      labelDirtyRef.current = true;
      rendererRef.current.requestRender();
      if (
        effectiveOverlayMode === 6 &&
        hasProtectorates &&
        !timelapseModeRef.current &&
        labelsStaleRef.current &&
        !labelRecomputeInFlightRef.current &&
        logicWorkerRef.current
      ) {
        clearScheduledLabelRecompute();
        clearLabelFailRetry();
        labelFailRetryCountRef.current = 0;
        labelsStaleRef.current = false;
        labelRecomputeInFlightRef.current = true;
        inFlightLabelBoardVersionRef.current = boardLabelVersionRef.current;
        const labelGen = ++labelGenRef.current;
        logicWorkerRef.current.postMessage({ type: 'recomputeLabels', labelGen });
      }
    }
  }, [
    effectiveOverlayMode,
    hasProtectorates,
    boardLabelVersionRef,
    clearLabelFailRetry,
    clearScheduledLabelRecompute,
    inFlightLabelBoardVersionRef,
    labelDirtyRef,
    labelFailRetryCountRef,
    labelGenRef,
    labelRecomputeInFlightRef,
    labelsStaleRef,
    logicWorkerRef,
    rendererRef,
    timelapseModeRef,
  ]);

  useEffect(() => {
    saveBoolPref('seiryokuzu_show_core_marker', showCoreMarker);
    if (rendererRef.current) {
      rendererRef.current.showCoreMarker = showCoreMarker;
    }
  }, [showCoreMarker, rendererRef]);

  useEffect(() => {
    saveBoolPref('seiryokuzu_show_borders', showBorders);
    if (rendererRef.current) {
      rendererRef.current.showBorders = showBorders;
    }
  }, [showBorders, rendererRef]);

  useEffect(() => {
    saveBoolPref('seiryokuzu_show_grid', showGrid);
  }, [showGrid]);

  useEffect(() => {
    if (rendererRef.current) {
      rendererRef.current.showGrid = showGrid && !timelapseMode;
    }
  }, [showGrid, timelapseMode, rendererRef]);

  useEffect(() => {
    saveBoolPref('seiryokuzu_show_auto_paint_targets', showAutoPaintTargets);
    requestOverlayRedraw();
  }, [showAutoPaintTargets, requestOverlayRedraw]);

  useEffect(() => {
    requestOverlayRedraw();
  }, [
    autoPaintEditActive,
    autoPaintEditTool,
    autoPaintDraft,
    autoPaintSelectedRectIndex,
    user?.auto_paint_enabled,
    user?.auto_paint_mode,
    user?.auto_paint_targets,
    user?.faction_id,
    user?.faction_allow_auto_paint,
    requestOverlayRedraw,
  ]);

  useEffect(() => {
    requestOverlayRedraw();
  }, [highlightedLogArea, requestOverlayRedraw]);

  useEffect(() => {
    if (rendererRef.current && !timelapseMode) {
      rendererRef.current.maxLayers = seasonMaxLayers ?? MAX_LAYERS;
      rendererRef.current.maxDevelopment = seasonMaxDevelopment ?? DEFAULT_MAX_DEVELOPMENT;
      rendererRef.current.assimilationRequiredTicks = seasonAssimilationRequiredTicks ?? 10;
    }
  }, [rendererRef, timelapseMode, seasonMaxLayers, seasonMaxDevelopment, seasonAssimilationRequiredTicks]);

  useEffect(() => {
    const nextReq = seasonAssimilationRequiredTicks ?? 10;
    const nextMaxLayers = seasonMaxLayers ?? MAX_LAYERS;
    netWorkerRef.current?.postMessage({
      type: 'setAssimilationReq',
      assimilationRequiredTicks: nextReq,
      maxLayers: nextMaxLayers,
    });
    if (!timelapseModeRef.current) timelapseCacheRef.current.clear();
    syncNonSabDisplayRulesToBoard(
      buffersRef.current,
      rendererRef.current,
      timelapseModeRef.current,
      nextReq,
      nextMaxLayers
    );
  }, [
    seasonMaxLayers,
    seasonAssimilationRequiredTicks,
    buffersRef,
    netWorkerRef,
    rendererRef,
    timelapseCacheRef,
    timelapseModeRef,
  ]);
}
