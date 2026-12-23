import {
  computeOverlayBackingSize,
  computePinchState,
  movePinch,
  prepareOverlay,
  reconcilePinchOnPointerEnd,
  type PinchState,
} from '../shared/boardViewport';
import { createLabelQueue, needsLayerData, restoreFrame } from './playback';
import LabelWorker from './labels.worker?worker&inline';
import { render } from 'preact';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { BoardGLRenderer, subscribeReducedMotion } from '../renderer/glRenderer';
import {
  type ClusterScanScratch,
  computeFactionLabelAnchors,
  renderFactionLabels2d,
} from '../shared/factionLabels';
import {
  drawLayerHeatmapValuesFromRaw,
  LAYER_HEATMAP_VALUE_MIN_ZOOM,
} from '../shared/layerHeatmap';
import { renderProtectorateLines2d, renderTimelapseWarLines2d } from '../shared/timelapseWarLines';
import {
  DEFAULT_BOARD_SIZE,
  FactionClusterAnchor,
  packAllCellsToRgba8ui,
  PALETTE_HEX,
} from '../shared/protocol';
import {
  buildTimelapseEventFrameIdMap,
  buildTimelapseSeekbarEventMarkers,
  createTimelapseControls,
  findFrameIndexForEvent,
  findNextKeyframeIndex,
  getTimelapseCacheLimit,
  loadStandaloneTimelapseFromDocument,
  putTimelapseCacheEntry,
  touchTimelapseCacheEntry,
  resolveInitialActiveCompactPanel,
  resolveStandaloneOverlayMode,
  resolveTimelapseAlliancesForFrame,
  resolveTimelapseDiplomacyState,
  resolveTimelapseRankingAlliances,
  resolveTimelapseFactionsForFrame,
  resolveTimelapseFactionName,
  resolveTimelapseFrameEvents,
  resolveTimelapseFrameRenderRules,
  resolveTimelapseKeyAction,
  resolveTimelapseLeaderboardState,
  resolveTimelapsePanelVisibility,
  STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER,
  StandaloneOverlayMode,
  StandaloneTimelapseMeta,
  stepTimelapseSpeed,
  type TimelapseCompactPanel,
  TimelapseFrameReconstructor,
  TimelapseLeaderboardSnapshot,
  TimelapseLeaderboardState,
} from '../shared/timelapse';
import { computeWheelZoomFactor } from '../shared/wheelZoom';
import { BoardViewportOverlays, WebGlUnsupportedView } from '../ui/BoardViewportOverlays';
import { useTimelapseTimer } from '../ui/hooks/useTimelapseTimer';
import { TimelapseBar } from '../ui/TimelapseBar';
import { TimelapseEventFeed } from '../ui/TimelapseEventFeed';
import { TimelapseLeaderboard } from '../ui/TimelapseLeaderboard';
import { useCompactViewport } from '../ui/useCompactViewport';
import standaloneCss from './standalone.css?inline';

const MAX_LABEL_ANCHOR_CACHE_ENTRIES = 500;

interface StandaloneCacheEntry {
  gpu: Uint8Array;
  boardWidth: number;
  boardHeight: number;
  hasOldCore?: boolean;
}

function injectStandaloneStyles(): void {
  if (document.getElementById('seiryokuzu-timelapse-standalone-style')) return;
  const style = document.createElement('style');
  style.id = 'seiryokuzu-timelapse-standalone-style';
  style.dataset.timelapseViewerFormat = STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER;
  style.textContent = standaloneCss;
  document.head.appendChild(style);
}

function loadEmbeddedData(): { meta: StandaloneTimelapseMeta; frameBase64List: string[] } {
  return loadStandaloneTimelapseFromDocument(document);
}

function UnsupportedEnvironmentView({ message }: { message: string }) {
  return (
    <div class="admin-shell">
      <div class="admin-login-card" style={{ textAlign: 'center' }}>
        <h2 style={{ marginBottom: '12px', color: '#fca5a5' }}>タイムラプスを開けません</h2>
        <p style={{ fontSize: '13px', color: 'var(--text-muted)', lineHeight: 1.7, marginBottom: '16px' }}>
          {message}
        </p>
      </div>
    </div>
  );
}

function StandaloneTimelapseApp({
  meta,
  frameBase64List,
}: {
  meta: StandaloneTimelapseMeta;
  frameBase64List: string[];
}) {
  const safeInitialOverlay: StandaloneOverlayMode = resolveStandaloneOverlayMode(
    meta.initial_settings?.overlayMode
  );

  const [index, setIndex] = useState(0);
  const [displayedIndex, setDisplayedIndex] = useState<number | null>(null);
  const [overlayRefreshSeq, setOverlayRefreshSeq] = useState(0);
  const [playing, setPlaying] = useState(meta.frames.length > 1);
  const [speed, setSpeed] = useState(1);
  const [loading, setLoading] = useState(false);
  const [loadFailed, setLoadFailed] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [retrySeq, setRetrySeq] = useState(0);
  const [loadedState, setLoadedState] = useState<{ key: string; startedAt: number } | null>(null);

  const [overlayMode, setOverlayMode] = useState<StandaloneOverlayMode>(safeInitialOverlay);
  const [showFactionNames, setShowFactionNames] = useState<boolean>(
    meta.initial_settings?.showFactionNames ?? true
  );
  const { isMobile } = useCompactViewport();
  const [showLeaderboard, setShowLeaderboard] = useState<boolean>(
    meta.initial_settings?.showLeaderboard ??
      (typeof window !== 'undefined' ? window.innerWidth > 768 : true)
  );
  const [showEventLog, setShowEventLog] = useState<boolean>(
    meta.initial_settings?.showEventLog ??
      (typeof window !== 'undefined' ? window.innerWidth > 768 : true)
  );
  const [activeCompactPanel, setActiveCompactPanel] = useState<TimelapseCompactPanel>(() =>
    resolveInitialActiveCompactPanel(meta.initial_settings?.activeCompactPanel)
  );
  const { leaderboardVisible, eventLogVisible } = resolveTimelapsePanelVisibility({
    isCompact: isMobile,
    showLeaderboard,
    showEventLog,
    activeCompactPanel,
  });
  const handleToggleLeaderboard = useCallback(
    (checked: boolean) => {
      if (checked) {
        setActiveCompactPanel('leaderboard');
        setShowLeaderboard(true);
      } else {
        setShowLeaderboard(false);
        if (isMobile) setActiveCompactPanel(null);
      }
    },
    [isMobile]
  );
  const handleToggleEventLog = useCallback(
    (checked: boolean) => {
      if (checked) {
        setActiveCompactPanel('eventLog');
        setShowEventLog(true);
      } else {
        setShowEventLog(false);
        if (isMobile) setActiveCompactPanel(null);
      }
    },
    [isMobile]
  );
  const [showWarLines, setShowWarLines] = useState<boolean>(
    meta.initial_settings?.showWarLines ?? true
  );
  const hasDiplomacyData =
    (meta.diplomacy_snapshots?.length ?? 0) > 0 || (meta.events?.length ?? 0) > 0;
  const [shortcutsOpen, setShortcutsOpen] = useState<boolean>(false);
  const [leaderboardState, setLeaderboardState] = useState<TimelapseLeaderboardState | null>(null);
  const [glError, setGlError] = useState<string | null>(null);
  const [glContextStatus, setGlContextStatus] = useState<'ok' | 'lost' | 'failed'>('ok');
  const [glRenderReady, setGlRenderReady] = useState(true);
  const playbackGenRef = useRef(0);
  const invalidatePlayback = useCallback(() => {
    playbackGenRef.current += 1;
  }, []);
  const [isDragging, setIsDragging] = useState(false);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const labelCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const labelCtxRef = useRef<CanvasRenderingContext2D | null>(null);
  const rendererRef = useRef<BoardGLRenderer | null>(null);

  const frameCacheRef = useRef<Map<number, StandaloneCacheEntry>>(new Map());
  const leaderboardCacheRef = useRef<Map<number, TimelapseLeaderboardSnapshot>>(new Map());
  const showLeaderboardRef = useRef<boolean>(leaderboardVisible);
  showLeaderboardRef.current = leaderboardVisible;
  const labels = useMemo(() => createLabelQueue(() => new LabelWorker()), []);
  useLayoutEffect(() => () => labels.dispose(), [labels]);
  const labelAnchorsCacheRef = useRef<Map<number, FactionClusterAnchor[]>>(new Map());
  const labelScratchRef = useRef<ClusterScanScratch | null>(null);
  const getCachedLabelAnchors = (frameId: number) =>
    touchTimelapseCacheEntry(labelAnchorsCacheRef.current, frameId);
  const setCachedLabelAnchors = (frameId: number, anchors: FactionClusterAnchor[]) =>
    putTimelapseCacheEntry(labelAnchorsCacheRef.current, frameId, anchors, MAX_LABEL_ANCHOR_CACHE_ENTRIES);
  const computeAnchorsFromRaw = async (
    frameId: number,
    raw: Uint8Array,
    boardWidth: number,
    boardHeight = boardWidth
  ): Promise<FactionClusterAnchor[] | null> => {
    const total = boardWidth * boardHeight;
    if (total >= 250_000 && typeof Worker !== 'undefined') {
      const generation = loadGenRef.current;
      try {
        return await labels.run(raw, boardWidth, boardHeight, frameId);
      } catch {
        if (generation !== loadGenRef.current) return null;
        // Worker を使用できない環境では同期計算に戻す。
      }
    }
    let scratch = labelScratchRef.current;
    if (!scratch || scratch.visited.length !== total) {
      scratch = { visited: new Uint8Array(total), queue: new Int32Array(total) };
      labelScratchRef.current = scratch;
    }
    return computeFactionLabelAnchors(raw, boardWidth, scratch, undefined, boardHeight);
  };
  const currentFrameIdRef = useRef<number | null>(null);
  const currentGpuRef = useRef<StandaloneCacheEntry | null>(null);
  const currentAnchorsRef = useRef<FactionClusterAnchor[]>([]);
  const labelDirtyRef = useRef(true);
  const showFactionNamesRef = useRef(showFactionNames);
  showFactionNamesRef.current = showFactionNames;
  const showWarLinesRef = useRef(showWarLines);
  showWarLinesRef.current = showWarLines;
  const displayedFrameId = displayedIndex === null ? null : meta.frames[displayedIndex]?.id ?? null;
  const prevDisplayedFrameId =
    displayedIndex !== null && displayedIndex > 0 ? meta.frames[displayedIndex - 1]?.id ?? null : null;
  const hasAllianceData = useMemo(
    () =>
      (meta.alliance_history?.length ?? 0) > 0 ||
      (meta.diplomacy_snapshots?.some((s) => (s.state.alliances?.length ?? 0) > 0) ?? false),
    [meta.alliance_history, meta.diplomacy_snapshots]
  );
  const currentRankingAlliances = useMemo(
    () =>
      resolveTimelapseRankingAlliances(
        meta.alliance_history,
        meta.diplomacy_snapshots,
        displayedFrameId
      ),
    [meta.alliance_history, meta.diplomacy_snapshots, displayedFrameId]
  );
  const prevRankingAlliances = useMemo(
    () =>
      prevDisplayedFrameId !== null
        ? resolveTimelapseRankingAlliances(
            meta.alliance_history,
            meta.diplomacy_snapshots,
            prevDisplayedFrameId
          )
        : null,
    [meta.alliance_history, meta.diplomacy_snapshots, prevDisplayedFrameId]
  );
  const currentDiplomacySnapshot = useMemo(
    () => resolveTimelapseDiplomacyState(meta.diplomacy_snapshots, displayedFrameId),
    [meta.diplomacy_snapshots, displayedFrameId]
  );
  const currentWarsRef = useRef(currentDiplomacySnapshot?.wars ?? []);
  currentWarsRef.current = currentDiplomacySnapshot?.wars ?? [];
  const resolveProtectoratesForFrame = useCallback(
    (frameId: number | null) =>
      (resolveTimelapseDiplomacyState(meta.diplomacy_snapshots, frameId)?.protectorates ?? []).map(
        (p) => ({
          suzerain_faction_id: p.suzerain,
          protectorate_faction_id: p.protectorate,
        })
      ),
    [meta.diplomacy_snapshots]
  );
  const buildFrameFactionNames = useCallback(
    (frameFactions: ReadonlyArray<{ id: number }>, frameId: number | null): Map<number, string> => {
      const names = new Map<number, string>();
      for (const f of frameFactions) {
        const name = resolveTimelapseFactionName(factionMapRef.current.get(f.id), frameId);
        if (name) names.set(f.id, name);
      }
      return names;
    },
    []
  );
  const currentProtectorates = useMemo(
    () =>
      (currentDiplomacySnapshot?.protectorates ?? []).map((p) => ({
        suzerain_faction_id: p.suzerain,
        protectorate_faction_id: p.protectorate,
      })),
    [currentDiplomacySnapshot]
  );
  const currentProtectoratesRef = useRef(currentProtectorates);
  currentProtectoratesRef.current = currentProtectorates;
  const { frameEvents, cumulativeEvents } = useMemo(
    () =>
      displayedIndex === null
        ? { frameEvents: [], cumulativeEvents: [] }
        : resolveTimelapseFrameEvents(meta.events, meta.frames, displayedIndex),
    [meta.events, meta.frames, displayedIndex]
  );
  const eventMarkers = useMemo(
    () => buildTimelapseSeekbarEventMarkers(meta.events, meta.frames),
    [meta.events, meta.frames]
  );
  const eventFrameIdMap = useMemo(
    () => buildTimelapseEventFrameIdMap(meta.events, meta.frames),
    [meta.events, meta.frames]
  );
  const overlayModeRef = useRef<StandaloneOverlayMode>(overlayMode);
  overlayModeRef.current = overlayMode;
  const loadGenRef = useRef(0);
  const rawRetryFrameIdRef = useRef<number | null>(null);
  const isLoadingFrameRef = useRef(false);

  // 差分フレームの連続再生を O(変更セル数) に保つため、直前に復元した生盤面バッファを 1 枚のみ保持する
  const reconstructor = useMemo(
    () => new TimelapseFrameReconstructor(meta.frames, frameBase64List),
    [meta.frames, frameBase64List]
  );

  const factionMap = useMemo(
    () => new Map(meta.factions.map((f) => [f.id, f])),
    [meta.factions]
  );
  const factionMapRef = useRef(factionMap);
  factionMapRef.current = factionMap;

  // WebGL2 レンダラー & 2D 勢力名オーバーレイ初期化
  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const firstFrame = meta.frames[0];
    const initialWidth = firstFrame?.board_width || DEFAULT_BOARD_SIZE;
    const initialHeight = firstFrame?.board_height || DEFAULT_BOARD_SIZE;

    let renderer: BoardGLRenderer;
    try {
      renderer = new BoardGLRenderer(canvas, initialWidth, initialHeight);
    } catch (err) {
      setGlError(err instanceof Error ? err.message : 'お使いのブラウザは WebGL2 に対応していません');
      return;
    }
    rendererRef.current = renderer;
    renderer.showGrid = false;
    renderer.overlayMode = overlayMode;
    renderer.showCoreMarker = false;
    renderer.maxLayers = meta.max_layers;
    renderer.assimilationRequiredTicks = meta.assimilation_required_ticks;
    const initialFrameId = meta.frames[0]?.id ?? null;
    const initialFactions = resolveTimelapseFactionsForFrame(meta.factions, initialFrameId);
    const initialNames = buildFrameFactionNames(initialFactions, initialFrameId);
    renderer.updateFactionMetadata(
      initialFactions,
      0,
      new Set(),
      resolveTimelapseAlliancesForFrame(
        meta.alliance_history,
        initialFrameId,
        meta.diplomacy_snapshots
      ),
      undefined,
      resolveProtectoratesForFrame(initialFrameId),
      initialNames
    );
    const unsubscribeReducedMotion = subscribeReducedMotion((reduced) => {
      renderer.reducedMotion = reduced;
      labelDirtyRef.current = true;
    });

    let pendingRestoreRender = false;
    renderer.onContextLost = () => {
      pendingRestoreRender = false;
      playbackGenRef.current += 1;
      setGlRenderReady(false);
      setGlContextStatus('lost');
    };
    renderer.onContextRestoreFailed = () => {
      pendingRestoreRender = false;
      playbackGenRef.current += 1;
      setGlRenderReady(false);
      setGlContextStatus('failed');
    };
    renderer.onContextRestored = () => {
      setGlContextStatus('ok');
      const frameId = currentFrameIdRef.current;
      const resolvedFactions = resolveTimelapseFactionsForFrame(meta.factions, frameId);
      const resolvedAlliances = resolveTimelapseAlliancesForFrame(
        meta.alliance_history,
        frameId,
        meta.diplomacy_snapshots
      );
      const resolvedProtectorates = resolveProtectoratesForFrame(frameId);
      const resolvedNames = buildFrameFactionNames(resolvedFactions, frameId);
      restoreFrame(
        renderer,
        currentGpuRef.current,
        resolvedFactions,
        labelDirtyRef,
        resolvedAlliances,
        resolvedProtectorates,
        resolvedNames
      );
      pendingRestoreRender = true;
      renderer.requestRender();
    };

    const overlayCache = {
      lastCx: Number.NaN,
      lastCy: Number.NaN,
      lastZoom: Number.NaN,
      lastW: 0,
      lastH: 0,
      labelWidthCache: new Map<string, number>(),
    };

    renderer.onAfterRender = () => {
      if (pendingRestoreRender) {
        pendingRestoreRender = false;
        setGlRenderReady(true);
      }
      const overlayCanvas = labelCanvasRef.current;
      if (!overlayCanvas) return;
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const { width: rawW, height: rawH } = renderer.getCssSize();
      const cssW = Math.max(1, rawW);
      const cssH = Math.max(1, rawH);
      const cam = renderer.camera;

      const { width: targetW, height: targetH } = computeOverlayBackingSize(cssW, cssH, dpr);
      const resized = overlayCanvas.width !== targetW || overlayCanvas.height !== targetH;
      const camMoved =
        cam.cx !== overlayCache.lastCx ||
        cam.cy !== overlayCache.lastCy ||
        cam.zoom !== overlayCache.lastZoom;

      if (
        !resized &&
        !camMoved &&
        !labelDirtyRef.current &&
        cssW === overlayCache.lastW &&
        cssH === overlayCache.lastH
      ) {
        return;
      }
      labelDirtyRef.current = false;
      if (resized) {
        overlayCanvas.width = targetW;
        overlayCanvas.height = targetH;
      }
      overlayCache.lastCx = cam.cx;
      overlayCache.lastCy = cam.cy;
      overlayCache.lastZoom = cam.zoom;
      overlayCache.lastW = cssW;
      overlayCache.lastH = cssH;

      const ctx = prepareOverlay(overlayCanvas, labelCtxRef.current, dpr, cssW, cssH);
      labelCtxRef.current = ctx;
      if (!ctx) return;

      if (overlayModeRef.current === 2 && cam.zoom >= LAYER_HEATMAP_VALUE_MIN_ZOOM) {
        const curRaw = reconstructor.getCurrent();
        const curFrameId = currentFrameIdRef.current;
        if (curRaw && curRaw.frameId === curFrameId) {
          rawRetryFrameIdRef.current = null;
          drawLayerHeatmapValuesFromRaw(
            ctx,
            cam,
            cssW,
            cssH,
            curRaw.raw,
            curRaw.boardWidth,
            curRaw.boardHeight
          );
        } else if (
          curFrameId !== null &&
          !isLoadingFrameRef.current &&
          rawRetryFrameIdRef.current !== curFrameId
        ) {
          // ズームアウト中にキャッシュ表示したフレームへ拡大したときのみ生盤面を遅延復元する
          rawRetryFrameIdRef.current = curFrameId;
          setOverlayRefreshSeq((n) => n + 1);
        }
      }

      if (showWarLinesRef.current && currentWarsRef.current.length > 0) {
        renderTimelapseWarLines2d(ctx, {
          cam,
          cssW,
          cssH,
          anchors: currentAnchorsRef.current,
          wars: currentWarsRef.current,
        });
      }

      if (overlayModeRef.current === 6 && currentProtectoratesRef.current.length > 0) {
        const frameFactions = resolveTimelapseFactionsForFrame(meta.factions, currentFrameIdRef.current);
        const factionColorById = new Map<number, number>();
        for (const f of frameFactions) {
          factionColorById.set(f.id, f.color_id);
        }
        renderProtectorateLines2d(ctx, {
          cam,
          cssW,
          cssH,
          anchors: currentAnchorsRef.current,
          protectorates: currentProtectoratesRef.current,
          factionColorById,
        });
      }

      if (showFactionNamesRef.current) {
        renderFactionLabels2d({
          ctx,
          cam,
          cssW,
          cssH,
          anchors: currentAnchorsRef.current,
          resolveFactionName: (fid) =>
            resolveTimelapseFactionName(
              factionMapRef.current.get(fid),
              currentFrameIdRef.current
            ),
          overlayMode: overlayModeRef.current,
          labelWidthCache: overlayCache.labelWidthCache,
        });
      }
    };

    return () => {
      unsubscribeReducedMotion();
      renderer.dispose();
      rendererRef.current = null;
    };
    // 初期化はマウント時のみ
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    labelDirtyRef.current = true;
    const renderer = rendererRef.current;
    if (!renderer) return;
    renderer.overlayMode = overlayMode;
    if (overlayMode === 2 && renderer.camera.zoom >= LAYER_HEATMAP_VALUE_MIN_ZOOM) {
      const fid = currentFrameIdRef.current;
      if (fid !== null) {
        const curRaw = reconstructor.getCurrent();
        if (!curRaw || curRaw.frameId !== fid) {
          rawRetryFrameIdRef.current = fid;
          setOverlayRefreshSeq((n) => n + 1);
        }
      }
    }
    renderer.requestRender();
  }, [overlayMode, reconstructor]);

  useEffect(() => {
    labelDirtyRef.current = true;
    const renderer = rendererRef.current;
    if (!renderer) return;
    if (
      showFactionNames ||
      (hasDiplomacyData && showWarLines) ||
      (overlayMode === 6 && currentProtectorates.length > 0)
    ) {
      const fid = currentFrameIdRef.current;
      if (fid !== null) {
        const cachedAnchors = getCachedLabelAnchors(fid);
        if (cachedAnchors) {
          currentAnchorsRef.current = cachedAnchors;
        } else {
          setOverlayRefreshSeq((n) => n + 1);
        }
      }
    }
    renderer.requestRender();
  }, [reconstructor, showFactionNames, showWarLines, hasDiplomacyData, currentDiplomacySnapshot, overlayMode, currentProtectorates]);

  const showFrameAt = useCallback(
    async (idx: number, refreshOverlay = false): Promise<boolean> => {
      const frameMeta = meta.frames[idx];
      const renderer = rendererRef.current;
      if (!frameMeta || !renderer) return false;

      const gen = ++loadGenRef.current;
      const cancelled = () => gen !== loadGenRef.current;
      isLoadingFrameRef.current = true;
      try {
        const cache = frameCacheRef.current;
        let cached = refreshOverlay ? currentGpuRef.current : touchTimelapseCacheEntry(cache, frameMeta.id);
        let anchors = getCachedLabelAnchors(frameMeta.id);
        const frameProtectorates = resolveProtectoratesForFrame(frameMeta.id);
        const needAnchors =
          showFactionNamesRef.current ||
          (hasDiplomacyData && showWarLinesRef.current) ||
          (overlayModeRef.current === 6 && frameProtectorates.length > 0);
        const needRawForLabels = needAnchors && !anchors;
        const needRawForLayers = needsLayerData(
          overlayModeRef.current, renderer.camera.zoom, frameMeta.id, reconstructor.getCurrent()?.frameId
        );
        const rules = resolveTimelapseFrameRenderRules(frameMeta, meta);
        if (!cached || needRawForLabels || needRawForLayers) {
          if (!refreshOverlay) setLoading(true);
          const raw = await reconstructor.reconstructAt(idx, cancelled);
          if (!raw || cancelled()) return false;

          if (!cached) {
            const { board_width: boardWidth, board_height: boardHeight } = frameMeta;
            const gpu = new Uint8Array(boardWidth * boardHeight * 4);
            const hasOldCore = packAllCellsToRgba8ui(
              raw,
              gpu,
              boardWidth,
              rules.assimilationRequiredTicks,
              rules.maxLayers,
              boardHeight
            );
            cached = { gpu, boardWidth, boardHeight, hasOldCore };
            putTimelapseCacheEntry(cache, frameMeta.id, cached, getTimelapseCacheLimit(boardWidth, boardHeight));
          }
          if (!anchors && needAnchors) {
            const result = await computeAnchorsFromRaw(frameMeta.id, raw, cached.boardWidth, cached.boardHeight);
            if (!result || cancelled()) return false;
            anchors = result;
            setCachedLabelAnchors(frameMeta.id, anchors);
          }
        }
        currentAnchorsRef.current = needAnchors ? (anchors ?? []) : [];
        labelDirtyRef.current = true;
        if (refreshOverlay) {
          renderer.requestRender();
          return true;
        }

        const frameFactions = resolveTimelapseFactionsForFrame(meta.factions, frameMeta.id);
        const frameFactionNames = buildFrameFactionNames(frameFactions, frameMeta.id);
        renderer.maxLayers = rules.maxLayers;
        renderer.assimilationRequiredTicks = rules.assimilationRequiredTicks;
        renderer.updateFactionMetadata(
          frameFactions,
          0,
          new Set(),
          resolveTimelapseAlliancesForFrame(
            meta.alliance_history,
            frameMeta.id,
            meta.diplomacy_snapshots
          ),
          undefined,
          frameProtectorates,
          frameFactionNames
        );
        renderer.uploadFullBoard(
          cached.gpu,
          cached.boardWidth,
          undefined,
          cached.boardHeight,
          cached.hasOldCore
        );
        currentFrameIdRef.current = frameMeta.id;
        currentProtectoratesRef.current = frameProtectorates;
        currentGpuRef.current = cached;
        setDisplayedIndex(idx);
        if (showLeaderboardRef.current) {
          setLeaderboardState(resolveTimelapseLeaderboardState(
            leaderboardCacheRef.current, meta.frames, idx, cached.gpu, cached.boardWidth, cached.boardHeight
          ));
        }
        return true;
      } catch (err) {
        if (!cancelled() && !refreshOverlay) {
          const reason = err instanceof Error ? err.message : 'フレームの復元に失敗しました';
          setLoadError(`フレーム #${idx + 1}（Tick #${frameMeta.tick_number}）を表示できません。${reason}`);
        }
        return false;
      } finally {
        if (!cancelled()) {
          isLoadingFrameRef.current = false;
          if (!refreshOverlay) setLoading(false);
        }
      }
    },
    [meta, reconstructor]
  );

  // 新しいシークの反映から次の描画までに古い展開結果が届いても転送しない。
  useLayoutEffect(() => {
    const frameKey = `${meta.frames[index]?.id ?? 'none'}:${index}`;
    let cancelled = false;
    const startedAt = performance.now();
    setLoadedState(null);
    setLoadFailed(false);
    setLoadError(null);

    void (async () => {
      const ok = await showFrameAt(index);
      if (cancelled) return;
      if (!ok) {
        // 読込中に変更された勢力名・層数も、直前の盤面に反映する。
        setOverlayRefreshSeq(n => n + 1);
        setLoadFailed(true);
        setPlaying(false);
        return;
      }
      setLoadedState({ key: frameKey, startedAt });
    })();

    return () => {
      cancelled = true;
      loadGenRef.current++;
      labels.cancel();
    };
  }, [index, retrySeq, meta.frames, showFrameAt, labels]);

  // 勢力名や層数の再表示では、シーク失敗時も表示中の盤面だけを補う。
  useEffect(() => {
    if (overlayRefreshSeq === 0 || isLoadingFrameRef.current || displayedIndex === null ||
      currentFrameIdRef.current !== meta.frames[displayedIndex]?.id) return;
    void showFrameAt(displayedIndex, true);
  }, [overlayRefreshSeq]);

  // リーダーボードを非表示→表示へ切り替えた際、現在表示中フレームの集計を遅延反映する
  useEffect(() => {
    if (!leaderboardVisible) return;
    const gpuEntry = currentGpuRef.current;
    const frameId = currentFrameIdRef.current;
    if (!gpuEntry || frameId === null) return;
    const idx = meta.frames.findIndex((f) => f.id === frameId);
    if (idx < 0) return;
    setLeaderboardState(
      resolveTimelapseLeaderboardState(
        leaderboardCacheRef.current,
        meta.frames,
        idx,
        gpuEntry.gpu,
        gpuEntry.boardWidth,
        gpuEntry.boardHeight
      )
    );
  }, [leaderboardVisible, meta.frames]);

  useTimelapseTimer(
    playing && glContextStatus === 'ok' && glRenderReady,
    speed,
    meta.frames,
    index,
    loadedState,
    setPlaying,
    setIndex,
    playbackGenRef
  );

  const controls = useMemo(
    () => createTimelapseControls(
      meta.frames.length, displayedIndex ?? 0, playing, loadFailed, setIndex, setPlaying,
      () => setRetrySeq((n) => n + 1),
      invalidatePlayback
    ),
    [meta.frames.length, displayedIndex, playing, loadFailed, invalidatePlayback]
  );

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === 'Escape' && !e.ctrlKey && !e.metaKey && !e.altKey) {
        if (shortcutsOpen) {
          setShortcutsOpen(false);
        }
        return;
      }
      const targetEl = e.target as HTMLElement | null;
      if (e.key === ' ' && targetEl?.closest?.('button, [role="button"]')) return;
      const tag = targetEl?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || targetEl?.isContentEditable) return;

      const action = resolveTimelapseKeyAction(e, { standaloneMode: true });
      if (!action) return;
      if (controls.handleKey(action)) {
        e.preventDefault();
        return;
      }
      switch (action.type) {
        case 'stepSpeed':
          e.preventDefault();
          setSpeed((s) => stepTimelapseSpeed(s, action.delta));
          break;
        case 'toggleLeaderboard':
          e.preventDefault();
          handleToggleLeaderboard(!leaderboardVisible);
          break;
        case 'toggleEventLog':
          e.preventDefault();
          handleToggleEventLog(!eventLogVisible);
          break;
        case 'toggleFactionNames':
          e.preventDefault();
          setShowFactionNames((v) => !v);
          break;
        case 'toggleWarLines':
          if (hasDiplomacyData) {
            e.preventDefault();
            setShowWarLines((v) => !v);
          }
          break;
        case 'toggleShortcuts':
          e.preventDefault();
          setShortcutsOpen((v) => !v);
          break;
        case 'fitBoard':
          rendererRef.current?.fitBoard();
          break;
        case 'zoom':
          e.preventDefault();
          rendererRef.current?.zoomAt(window.innerWidth / 2, window.innerHeight / 2, action.factor);
          break;
        case 'selectOverlayMode':
          if (action.mode === 0 || action.mode === 1 || action.mode === 2 || action.mode === 4) {
            setOverlayMode(action.mode);
          }
          break;
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [controls, shortcutsOpen, hasDiplomacyData, handleToggleLeaderboard, leaderboardVisible, handleToggleEventLog, eventLogVisible]);

  // ポインタ / ピンチ / ホイールによるカメラ操作
  const activePointersRef = useRef<Map<number, { x: number; y: number }>>(new Map());
  const dragPointerRef = useRef<{ pointerId: number; lastX: number; lastY: number } | null>(null);
  const pinchRef = useRef<PinchState | null>(null);

  const handlePointerDown = (e: PointerEvent) => {
    if (e.pointerType === 'mouse' && e.button !== 0 && e.button !== 1) return;
    if (e.pointerType === 'mouse' && e.button === 1) {
      e.preventDefault();
    }
    try {
      (e.currentTarget as HTMLElement | null)?.setPointerCapture?.(e.pointerId);
    } catch {
      // ignore
    }
    const pointers = activePointersRef.current;
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.size === 2) {
      pinchRef.current = computePinchState(pointers);
      dragPointerRef.current = null;
      setIsDragging(true);
      return;
    }
    if (pointers.size === 1) {
      dragPointerRef.current = { pointerId: e.pointerId, lastX: e.clientX, lastY: e.clientY };
      setIsDragging(true);
    }
  };

  const handlePointerMove = (e: PointerEvent) => {
    const pointers = activePointersRef.current;
    if (!pointers.has(e.pointerId)) return;
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

    const renderer = rendererRef.current;
    if (!renderer) return;

    if (pointers.size >= 2 && pinchRef.current) {
      pinchRef.current = movePinch(renderer, pointers, pinchRef.current);
      return;
    }

    const drag = dragPointerRef.current;
    if (drag && drag.pointerId === e.pointerId) {
      renderer.panBy(e.clientX - drag.lastX, e.clientY - drag.lastY);
      drag.lastX = e.clientX;
      drag.lastY = e.clientY;
    }
  };

  const handlePointerEnd = (e: PointerEvent) => {
    const pointers = activePointersRef.current;
    const { hadPointer, nextPinch } = reconcilePinchOnPointerEnd(
      pointers,
      e.pointerId,
      pinchRef.current
    );
    if (!hadPointer) return;
    pinchRef.current = nextPinch;
    if (pointers.size === 1) {
      const [remainId, pt] = Array.from(pointers.entries())[0];
      dragPointerRef.current = { pointerId: remainId, lastX: pt.x, lastY: pt.y };
    } else if (pointers.size === 0) {
      dragPointerRef.current = null;
      setIsDragging(false);
    }
  };

  const handleWheel = (e: WheelEvent) => {
    e.preventDefault();
    const factor = computeWheelZoomFactor(e.deltaY, e.deltaMode, e.ctrlKey);
    if (factor === null) return;
    rendererRef.current?.zoomAt(e.clientX, e.clientY, factor);
  };

  if (glError) {
    return <WebGlUnsupportedView glError={glError} />;
  }

  return (
    <div class="viewport">
      <canvas
        ref={canvasRef}
        class={`board-canvas ${isDragging ? 'dragging' : ''}`}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerEnd}
        onPointerCancel={handlePointerEnd}
        onLostPointerCapture={handlePointerEnd}
        onWheel={handleWheel}
        onContextMenu={(e) => e.preventDefault()}
      />
      <canvas ref={labelCanvasRef} class="label-canvas" />
      <BoardViewportOverlays
        glContextStatus={glContextStatus}
        boardLoaded={true}
        timelapseMode={true}
        metadataError={loadError}
        allowToolbarInteraction={true}
        onRetryMetadata={() => setRetrySeq((n) => n + 1)}
        onSkipToNextKeyframe={(() => {
          const nextKf = loadError ? findNextKeyframeIndex(meta.frames, index) : null;
          return nextKf !== null
            ? () => {
                setLoadError(null);
                controls.bar.onSeekIndex(nextKf);
              }
            : null;
        })()}
      />

      {overlayMode === 2 && (
        <div class="standalone-overlay-legend" aria-label="重ね塗り層数凡例">
          <span class="legend-title">層数:</span>
          <span>
            <span class="color-dot" style={{ background: '#33b87a' }} /> 1層 →{' '}
            <span class="color-dot" style={{ background: '#f5d633' }} /> 中間 →{' '}
            <span class="color-dot" style={{ background: '#e6145c' }} /> 最大層
          </span>
        </div>
      )}

      {overlayMode === 4 && (
        <div class="standalone-overlay-legend alliance-legend" aria-label="同盟凡例">
          <span class="legend-title">同盟</span>
          {resolveTimelapseAlliancesForFrame(
            meta.alliance_history,
            displayedIndex === null ? null : meta.frames[displayedIndex].id,
            meta.diplomacy_snapshots
          ).map((a) => (
            <span key={a.id}>
              <span class="color-dot" style={{ background: PALETTE_HEX[a.color_id] }} /> {a.name}（{a.members.length}）
            </span>
          ))}
          <span>未加盟は暗い勢力色</span>
        </div>
      )}

      {overlayMode === 6 && (
        <div class="standalone-overlay-legend" aria-label="保護国凡例">
          <span class="legend-title">保護国</span>
          <span>宗主国＝実色</span>
          <span>保護国＝宗主国色の斜線＋接続線</span>
          <span>無関係な勢力＝暗色</span>
        </div>
      )}

      {eventLogVisible && (
        <TimelapseEventFeed
          standaloneMode={true}
          displayedFrameId={displayedFrameId}
          factionMap={factionMap}
          frameEvents={frameEvents}
          cumulativeEvents={cumulativeEvents}
          eventFrameIdMap={eventFrameIdMap}
          hasAnyEvents={(meta.events?.length ?? 0) > 0}
          onSeekToEvent={(eventId) => {
            const targetIdx = findFrameIndexForEvent(meta.frames, eventId);
            if (targetIdx !== null) {
              controls.bar.onSeekIndex(targetIdx);
            }
          }}
          onClose={() => handleToggleEventLog(false)}
        />
      )}

      {leaderboardVisible && (
        <TimelapseLeaderboard
          standaloneMode={true}
          state={leaderboardState}
          displayedFrameId={displayedFrameId}
          factionMap={factionMap}
          diplomacySnapshot={currentDiplomacySnapshot}
          hasDiplomacyData={hasDiplomacyData}
          alliances={currentRankingAlliances}
          prevAlliances={prevRankingAlliances}
          hasAllianceData={hasAllianceData}
          frameEvents={frameEvents}
          cumulativeEvents={cumulativeEvents}
          eventFrameIdMap={eventFrameIdMap}
          onSeekToEvent={(eventId) => {
            const targetIdx = findFrameIndexForEvent(meta.frames, eventId);
            if (targetIdx !== null) {
              controls.bar.onSeekIndex(targetIdx);
            }
          }}
          onClose={() => handleToggleLeaderboard(false)}
        />
      )}

      <TimelapseBar
        standaloneMode={true}
        seasonId={meta.season_number ?? meta.season_id}
        timelapseFrames={meta.frames}
        timelapseIndex={displayedIndex ?? 0}
        hasDisplayedFrame={displayedIndex !== null}
        timelapsePlaying={playing}
        timelapseSpeed={speed}
        timelapseLoading={loading}
        timelapseLoadFailed={loadFailed}
        {...controls.bar}
        overlayMode={overlayMode}
        showFactionNames={showFactionNames}
        showLeaderboard={leaderboardVisible}
        showEventLog={eventLogVisible}
        showWarLines={showWarLines}
        hasDiplomacyData={hasDiplomacyData}
        eventMarkers={eventMarkers}
        shortcutsOpen={shortcutsOpen}
        onSelectOverlayMode={(mode) => setOverlayMode(mode)}
        onToggleShowFactionNames={setShowFactionNames}
        onToggleShowLeaderboard={handleToggleLeaderboard}
        onToggleShowEventLog={handleToggleEventLog}
        onToggleShowWarLines={setShowWarLines}
        onToggleShortcuts={setShortcutsOpen}
        onFitBoard={() => rendererRef.current?.fitBoard()}
        onSelectSpeed={setSpeed}
      />
    </div>
  );
}

function bootstrap() {
  injectStandaloneStyles();
  const root = document.getElementById('app');
  if (!root) return;

  if (typeof DecompressionStream === 'undefined') {
    render(
      <UnsupportedEnvironmentView message="このタイムラプスの再生には DecompressionStream (gzip) に対応したモダンブラウザ（Chrome / Edge / Firefox / Safari の最新版）が必要です。" />,
      root
    );
    return;
  }

  try {
    const { meta, frameBase64List } = loadEmbeddedData();
    render(<StandaloneTimelapseApp meta={meta} frameBase64List={frameBase64List} />, root);
  } catch (err) {
    render(
      <UnsupportedEnvironmentView
        message={err instanceof Error ? err.message : 'タイムラプスデータの読み込みに失敗しました'}
      />,
      root
    );
  }
}

bootstrap();
