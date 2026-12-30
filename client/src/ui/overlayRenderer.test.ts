import { useMemo } from 'preact/hooks';
import { handleLifecycleNotificationServerEvent } from './hooks/serverEvent/lifecycleEvents';
import { api, ApiError } from '../shared/api';
import { useMetadataSync } from './hooks/useMetadataSync';
import { createLogicWorkerMessageHandler } from './hooks/gameWorkers/logicWorkerHandler';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { FakeDocument } from './testFakeDom';
import { attachOverlayBridge, type OverlayBridgeDeps } from './hooks/gameWorkers/overlayBridge';
import { useRendererDisplaySync, type UseRendererDisplaySyncParams } from './hooks/gameWorkers/useRendererDisplaySync';
import { BoardGLRenderer } from '../renderer/glRenderer';
import { CELL_BYTES, GPU_SEA_FACTION_ID, packCellToRgba8ui } from '../shared/protocol';
import { SharedBoardBuffers } from '../shared/sab';
import {
  drawAutoPaintDragPreview,
  drawAutoPaintOverlay,
  drawLayerHeatmapValues,
  drawLogHighlightOverlay,
  renderOverlayFrame,
  visibleSpanView, visibleCessionCores,
  type OverlayRenderParams,
} from './overlayRenderer';
import {
  createSiegeClusterCacheStats,
  diffEncirclementTransitions,
  getCachedActiveSiegeClusters,
  getCachedSiegeClusters,
  resetSiegeClusterGeometryCache,
  resolveVisibleOngoingSiege,
  type SiegeClusterVisibilityCache,
} from './siegeEffects';

function createBuffers(boardSize: number, seq: number): SharedBoardBuffers {
  const total = boardSize * boardSize;
  const rawCellsBuffer = new ArrayBuffer(total * CELL_BYTES);
  const gpuTexBuffer = new ArrayBuffer(total * 4);
  const ctrl = new Int32Array(new ArrayBuffer(16));
  ctrl[0] = seq;
  return {
    boardWidth: boardSize, boardHeight: boardSize,
    sabEnabled: true,
    rawCellsBuffer,
    gpuTexBuffer,
    rawCells: new Uint8Array(rawCellsBuffer),
    gpuTex: new Uint8Array(gpuTexBuffer),
    ctrl,
  };
}

function createMockCtx(pattern?: CanvasPattern | null) {
  const strokeCalls: Array<{ strokeStyle: string | CanvasGradient | CanvasPattern; lineWidth: number }> = [];
  const strokeRectCalls: Array<{
    args: [number, number, number, number];
    strokeStyle: string | CanvasGradient | CanvasPattern;
    lineWidth: number;
  }> = [];
  const fillRectCalls: Array<{
    args: [number, number, number, number];
    fillStyle: string | CanvasGradient | CanvasPattern;
    globalAlpha: number;
  }> = [];

  const ctx = {
    clearRect: vi.fn(),
    strokeText: vi.fn(),
    fillText: vi.fn(),
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    setLineDash: vi.fn(),
    createPattern: vi.fn(() => pattern ?? null),
    fillRect: vi.fn(function (this: typeof ctx, x: number, y: number, w: number, h: number) {
      fillRectCalls.push({
        args: [x, y, w, h],
        fillStyle: this.fillStyle,
        globalAlpha: this.globalAlpha,
      });
    }),
    stroke: vi.fn(function (this: typeof ctx) {
      strokeCalls.push({
        strokeStyle: this.strokeStyle,
        lineWidth: this.lineWidth,
      });
    }),
    strokeRect: vi.fn(function (this: typeof ctx, x: number, y: number, w: number, h: number) {
      strokeRectCalls.push({
        args: [x, y, w, h],
        strokeStyle: this.strokeStyle,
        lineWidth: this.lineWidth,
      });
    }),
    textAlign: 'left',
    textBaseline: 'alphabetic',
    lineJoin: 'miter',
    lineCap: 'butt',
    font: '',
    lineWidth: 1,
    globalAlpha: 1,
    strokeStyle: '' as string | CanvasGradient | CanvasPattern,
    fillStyle: '' as string | CanvasGradient | CanvasPattern,
  };

  return {
    ctx: ctx as unknown as CanvasRenderingContext2D,
    strokeCalls,
    strokeRectCalls,
    fillRectCalls,
  };
}

/** activeAllianceLabels の本番経路を検証するための最小限の BoardGLRenderer を生成する */
function createAllianceRenderer(boardSize: number): BoardGLRenderer {
  const gl = {
    NO_ERROR: 0,
    MAX_TEXTURE_SIZE: 0x0d33,
    VERTEX_SHADER: 0x8b31,
    FRAGMENT_SHADER: 0x8b30,
    COMPILE_STATUS: 0x8b81,
    LINK_STATUS: 0x8b82,
    TEXTURE0: 0x84c0,
    TEXTURE1: 0x84c1,
    TEXTURE2: 0x84c2,
    TEXTURE_2D: 0x0de1,
    TEXTURE_MIN_FILTER: 0x2801,
    TEXTURE_MAG_FILTER: 0x2800,
    TEXTURE_WRAP_S: 0x2802,
    TEXTURE_WRAP_T: 0x2803,
    NEAREST: 0x2600,
    CLAMP_TO_EDGE: 0x812f,
    UNPACK_ALIGNMENT: 0x0cf5,
    RGBA8UI: 0x8d7c,
    RGBA8: 0x8058,
    RGBA: 0x1908,
    RGBA_INTEGER: 0x8d99,
    UNSIGNED_BYTE: 0x1401,
    getParameter: () => 2048,
    createShader: () => ({}),
    shaderSource: () => {},
    compileShader: () => {},
    getShaderParameter: () => true,
    getShaderInfoLog: () => '',
    deleteShader: () => {},
    createProgram: () => ({}),
    attachShader: () => {},
    linkProgram: () => {},
    getProgramParameter: () => true,
    getProgramInfoLog: () => '',
    useProgram: () => {},
    createVertexArray: () => ({}),
    bindVertexArray: () => {},
    createTexture: () => ({}),
    bindTexture: () => {},
    activeTexture: () => {},
    texParameteri: () => {},
    pixelStorei: () => {},
    texImage2D: () => {},
    texSubImage2D: () => {},
    deleteTexture: () => {},
    deleteVertexArray: () => {},
    deleteProgram: () => {},
    getUniformLocation: (_prog: unknown, name: string) => name,
    uniform1i: () => {},
    uniform1ui: () => {},
    uniform1f: () => {},
    uniform2f: () => {},
    uniform2i: () => {},
    uniform3f: () => {},
    uniform3fv: () => {},
    viewport: () => {},
    drawArrays: () => {},
    getError: () => 0,
    isContextLost: () => false,
  } as unknown as WebGL2RenderingContext;
  const glCanvas = {
    width: 0,
    height: 0,
    getContext: () => gl,
    getBoundingClientRect: () => ({ width: 800, height: 600, left: 0, top: 0 }),
    addEventListener: () => {},
    removeEventListener: () => {},
  } as unknown as HTMLCanvasElement;
  return new BoardGLRenderer(glCanvas, boardSize);
}

describe('renderOverlayFrame', () => {
  function setupOverlay(mode: 0 | 1) {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', { devicePixelRatio: 1 });
    vi.stubGlobal('ResizeObserver', undefined);
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => frames.push(cb));
    vi.stubGlobal('cancelAnimationFrame', () => {});
    const renderer = createAllianceRenderer(100);
    const dispose = () => {
      act(() => render(null, root));
      renderer.dispose();
      vi.unstubAllGlobals();
      vi.restoreAllMocks();
    };
    try {
      const requested = vi.spyOn(renderer, 'requestRender');
      renderer.camera = { cx: 50, cy: 50, zoom: 8 };
      const { ctx } = createMockCtx();
      const canvas = { width: 800, height: 600 } as HTMLCanvasElement;
      Object.assign(ctx, { canvas, setTransform: vi.fn(), measureText: () => ({ width: 40 }) });
      const colors = new Map<string, typeof ctx.fillStyle>();
      vi.mocked(ctx.fillText).mockImplementation(name => { colors.set(name, ctx.fillStyle); });
      const ref = <T>(current: T) => ({ current });
      const factions = [1, 2, 3].map(id => ({
        id, name: 'ABC'[id - 1], color_id: id, leader_user_id: id, leader_name: '代表',
        initial_core_used: 0, territory_count: 400, core_count: 0, member_count: 1,
      }));
      const user = (faction_id: number) => ({ faction_id }) as OverlayRenderParams['user'];
      const bridge: OverlayBridgeDeps = {
        renderer, labelCanvasRef: ref(canvas), labelCtxRef: ref(ctx), labelDirtyRef: ref(false),
        stateRef: ref({ boardWidth: 100, boardHeight: 100, user: user(1), actionMode: 0,
          selectedColorId: 0, paintColorId: null, pinnedFactionId: 0 }),
        buffersRef: ref(null), timelapseModeRef: ref(false), reducedMotionRef: ref(true),
        showFactionNamesRef: ref(true), factionMapRef: ref(new Map(factions.map(f => [f.id, f]))),
        factionLabelsRef: ref(factions.map(({ id }) => ({
          factionId: id, centerX: id * 25, centerY: 50, cellCount: 400, spanW: 20, spanH: 20, isPrimary: true,
        }))),
        timelapseFactionMapRef: ref(new Map()), lastTimelapseFrameIdRef: ref(null), lastTimelapseGpuRef: ref(null),
        showAutoPaintTargetsRef: ref(false), autoPaintEditActiveRef: ref(false), autoPaintEditToolRef: ref('pan'),
        autoPaintDraftRef: ref(null), autoPaintBrushColorRef: ref(null), autoPaintSelectedRectIndexRef: ref(null),
        autoPaintRectTransformRef: ref(null), autoPaintRectDragRef: ref(null), multiSelectActiveRef: ref(false),
        multiSelectCellsRef: ref(new Map()), multiSelectPlanRef: ref(null), multiSelectCurrentCellRef: ref(null),
        multiSelectRectDragRef: ref(null), highlightedLogAreaRef: ref(null), cessionEditActiveRef: ref(false),
        cessionEditDirectionRef: ref('offer'), cessionTargetFactionIdRef: ref(0), cessionSelectedSpansRef: ref([]),
        cessionIsAnnexationRef: ref(false), cessionRectDragRef: ref(null), cessionPreviewRef: ref(null),
        fxListRef: ref([]), siegeFxListRef: ref([]), encirclementTicksMapRef: ref(new Map()), encirclementVersionRef: ref(0),
      };
      attachOverlayBridge(bridge);
      // 依存の参照を固定し、外交以外の effect による再描画で失効漏れを隠さない。
      const base: Omit<UseRendererDisplaySyncParams, 'user' | 'timelapseMode'> = {
        ...bridge, rendererRef: ref(renderer), netWorkerRef: ref(null), logicWorkerRef: ref(null),
        boardLabelVersionRef: ref(0), inFlightLabelBoardVersionRef: ref(0), labelRecomputeInFlightRef: ref(false),
        labelFailRetryCountRef: ref(0), labelGenRef: ref(0), recomputeTimerRef: ref(null), labelFailRetryTimerRef: ref(null),
        setPinnedFactionId: vi.fn(), modal: null, showCoreMarker: true, showBorders: true, showGrid: false,
        showAutoPaintTargets: false, autoPaintEditActive: false, autoPaintEditTool: 'pan',
        autoPaintDraft: null, autoPaintSelectedRectIndex: null, highlightedLogArea: null,
        clearScheduledLabelRecompute: vi.fn(), clearLabelFailRetry: vi.fn(), requestTimelapseLabels: vi.fn(),
        labelsStaleRef: ref(false), timelapseCacheRef: ref(new Map()), showFactionNames: true,
        factions, effectiveFactionsForRender: factions, alliances: [], pinnedFactionId: 0,
        requestOverlayRedraw: vi.fn(), effectiveOverlayMode: mode, myWarSet: new Set<number>(),
        myTruceSet: new Set<number>(),
      };
      return { renderer, bridge, base, factions, user, ref, requested, root, colors, frames, dispose, ctx };
    } catch (error) {
      dispose();
      throw error;
    }
  }

  it.each(['再取得中', '再確保失敗'])('開発度%sではRAFが停止し最新世代の転送で起床する', reason => {
    const { renderer, bridge, frames, dispose } = setupOverlay(0);
    try {
      const draw = vi.spyOn((renderer as unknown as { gl: WebGL2RenderingContext }).gl, 'drawArrays');
      const cells = new Uint8Array(10000).fill(2);
      bridge.buffersRef.current = { boardWidth: 100, boardHeight: 100, devCells: cells,
        rawCells: new Uint8Array(80000) } as NonNullable<typeof bridge.buffersRef.current>;
      bridge.bufferGenRef = { current: 2 };
      renderer.overlayMode = 7;
      renderer.camera.zoom = 24;
      if (reason === '再確保失敗') renderer.uploadDevFull(cells, 100, 100, 1);
      const drain = () => {
        for (let i = 0; frames.length && i < 10; i++) frames.shift()!(16 * (i + 1));
        expect(frames).toHaveLength(0);
      };
      drain();
      expect(draw).toHaveBeenCalledOnce();
      renderer.uploadDevFull(cells, 100, 100, 2);
      drain();
      expect(draw).toHaveBeenCalledTimes(2);
      renderer.panBy(10, 0);
      drain();
      expect(draw).toHaveBeenCalledTimes(3);
    } finally { dispose(); }
  });

  it.each(['名称先着', '座標先着', '通知欠落'])('静止画面で後着側が予約したRAFに初回名を描く（%s）', async order => {
    const namesFirst = order === '名称先着';
    vi.useFakeTimers();
    const { bridge, base, ref, root, frames, requested, dispose, ctx } = setupOverlay(0);
    const anchors = bridge.factionLabelsRef.current;
    bridge.factionLabelsRef.current = [];
    bridge.stateRef.current.user = null;
    const stateRef = ref({ user: null, factions: [], season: { season_id: 2, map_generation: 3 } });
    const params = {
      stateRef, resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
      authGenRef: ref(0), userInitializedRef: ref(true), unmountedRef: ref(false), apVersionRef: ref(0),
      autoPaintVersionRef: ref(0), notifSeqRef: ref(0),
    } as unknown as Parameters<typeof useMetadataSync>[0];
    let sync!: ReturnType<typeof useMetadataSync>;
    let release!: (value: Awaited<ReturnType<typeof api.listFactionDisplay>>) => void;
    vi.spyOn(api, 'listFactionDisplay').mockImplementation(() => new Promise(r => { release = r; }));
    vi.spyOn(api, 'getSeasonStatus').mockImplementation(() => new Promise(() => {}));
    vi.spyOn(api, 'getDiplomacy').mockImplementation(() => new Promise(() => {}));
    const economy = vi.spyOn(api, 'listFactions');
    if (order !== '座標先着') economy.mockRejectedValue(new ApiError(503, 'busy'));
    else economy.mockImplementation(() => new Promise(() => {}));
    function Host() {
      sync = useMetadataSync(params);
      const rows = sync.displayFactions ?? stateRef.current.factions;
      const names = useMemo(() => new Map(rows.map(f => [f.id, f.name])), [rows]);
      bridge.factionMapRef.current = new Map(rows.map(f => [f.id, f]));
      useRendererDisplaySync({ ...base, user: null, timelapseMode: false, factions: stateRef.current.factions,
        effectiveFactionsForRender: rows, effectiveFactionNamesForRender: names });
      return null;
    }
    const handle = createLogicWorkerMessageHandler({
      ...base, ...bridge, labelGenRef: ref(2), inFlightTimelapseLabelsRef: ref(new Map()),
      resolveTimelapseLabelWaiter: vi.fn(), pendingFocusFactionRef: ref(null),
    } as unknown as Parameters<typeof createLogicWorkerMessageHandler>[0]);
    const labels = (labelGen = 2) => handle(new MessageEvent('message', {
      data: { type: 'factionLabels', labels: anchors, labelGen },
    }));
    const names = () => act(async () => {
      release({ generation: '2:3', rows: [{ id: 1, name: '初回名', color_id: 2 }] });
      await Promise.resolve();
    });
    const frame = () => {
      expect(frames).toHaveLength(1);
      frames.shift()!(performance.now());
      expect(frames).toHaveLength(0);
    };
    try {
      act(() => render(h(Host, {}), root));
      await act(async () => {
        sync.noteFactionBoard('2:3');
        void sync.refreshMetadata();
        await Promise.resolve();
      });
      expect(economy).toHaveBeenCalledOnce();
      frame();
      labels(1);
      expect(frames).toHaveLength(0);
      if (namesFirst) await names();
      else labels();
      frame();
      expect(ctx.fillText).not.toHaveBeenCalled();
      if (order === '通知欠落') {
        handleLifecycleNotificationServerEvent({ type: 'metadata_resync_required' }, {
          ...sync, onlineCountFromWsRef: ref(false), scheduleJitteredMetadataRefresh: vi.fn(),
          setFactionRefreshSeq: vi.fn(), scheduleNotifReconnectFetch: vi.fn(),
        } as never);
        await act(async () => {
          release({ generation: '2:3', rows: [{ id: 1, name: '欠落前', color_id: 7 }] });
          await vi.advanceTimersByTimeAsync(100);
        });
        expect(frames).toHaveLength(0);
        expect(api.listFactionDisplay).toHaveBeenCalledTimes(2);
      }
      requested.mockClear();
      if (namesFirst) labels();
      else await names();
      expect(requested).toHaveBeenCalled();
      frame();
      expect(ctx.fillText).toHaveBeenCalledWith('初回名', expect.any(Number), expect.any(Number));
    } finally {
      sync?.cleanupMetadataRetryTimer();
      vi.useRealTimers();
      dispose();
    }
  });

  it.each([0, 1] as const)('静止中のモード%dで表示同期から描画まで外交色と所属を更新する', mode => {
    const { renderer, bridge, base, factions, user, requested, root, colors, dispose } = setupOverlay(mode);
    try {
      function Host(props: Partial<UseRendererDisplaySyncParams>) {
        useRendererDisplaySync({ ...base, user: bridge.stateRef.current.user,
          timelapseMode: bridge.timelapseModeRef.current, ...props });
        return null;
      }
      const draw = () => {
        colors.clear();
        renderer.onAfterRender!();
        return Object.fromEntries(colors);
      };
      const sync = (props: Partial<UseRendererDisplaySyncParams> = {}) => {
        requested.mockClear();
        act(() => render(h(Host, props), root));
        expect(requested).toHaveBeenCalled();
        return draw();
      };
      const white = '#f8fafc', gold = '#ffe48a', red = '#ff8585';
      const neutral = { A: white, B: white, C: white };
      const live = { '⚑ A': gold, B: white, C: white };
      const war = { myWarSet: new Set([3]) };
      // 詳細一覧が未着でも、表示用の3項目だけで描画し同じ座標の改名を反映する。
      const display = factions.map(({ id, name, color_id }) => ({ id, name, color_id }));
      const drawDisplay = (rows: typeof display) => {
        bridge.factionMapRef.current = new Map(rows.map(f => [f.id, f]));
        return sync({ factions: [], effectiveFactionsForRender: rows,
          effectiveFactionNamesForRender: new Map(rows.map(f => [f.id, f.name])) });
      };
      expect(drawDisplay(display)).toEqual(live);
      expect(drawDisplay(display.map(f => f.id === 2 ? { ...f, name: '新名' } : f)))
        .toEqual({ '⚑ A': gold, 新名: white, C: white });
      bridge.factionMapRef.current = new Map(factions.map(f => [f.id, f]));
      expect(sync()).toEqual(live);
      expect(draw()).toEqual({});
      expect(sync(war)).toEqual({ ...live, C: red });
      expect(sync({ myTruceSet: new Set([3]) })).toEqual({ ...live, C: '#ffaf61' });
      expect(sync()).toEqual(live);
      expect(sync({ ...war, effectiveOverlayMode: 5 })).toEqual(live);
      expect(sync(war)).toEqual({ ...live, C: red });
      bridge.stateRef.current.user = user(2);
      expect(draw()).toEqual({ A: white, '⚑ B': gold, C: white });
      const nextWar = { myWarSet: new Set([1]) };
      expect(sync(nextWar)).toEqual({ A: red, '⚑ B': gold, C: white });
      bridge.timelapseModeRef.current = true;
      expect(sync(nextWar)).toEqual(neutral);
      bridge.timelapseModeRef.current = false;
      expect(sync(nextWar)).toEqual({ A: red, '⚑ B': gold, C: white });
      bridge.stateRef.current.user = null;
      expect(draw()).toEqual(neutral);
      expect(sync()).toEqual(neutral);
    } finally {
      dispose();
    }
  });

  it('同盟モード(4)では activeAllianceLabels で同盟名を優先し未加盟勢力は勢力名を描画し、外交モード(5)では勢力名、タイムラプスでは当時の勢力名を優先する', () => {
    const { ctx } = createMockCtx();
    const canvas = { width: 800, height: 600 } as HTMLCanvasElement;
    Object.assign(ctx, { canvas, setTransform: vi.fn(), arc: vi.fn(), measureText: () => ({ width: 60 }) });
    const faction = {
      color_id: 1, leader_user_id: 1, leader_name: '代表', initial_core_used: 0,
      territory_count: 400, core_count: 0, member_count: 1,
    };
    vi.stubGlobal('document', {
      hidden: false,
      addEventListener: () => {},
      removeEventListener: () => {},
    });
    vi.stubGlobal('window', { devicePixelRatio: 1 });
    vi.stubGlobal('ResizeObserver', undefined);
    vi.stubGlobal('requestAnimationFrame', () => 0);
    vi.stubGlobal('cancelAnimationFrame', () => {});
    let renderer: BoardGLRenderer | null = null;
    let pulseBase: OverlayRenderParams;
    try {
      renderer = createAllianceRenderer(100);
      renderer.updateFactionMetadata(
        [
          { id: 1, color_id: 1 },
          { id: 2, color_id: 2 },
        ],
        1,
        new Set(),
        [{ id: 1, name: '同盟名', members: [1], color_id: 3 }]
      );
      renderer.overlayMode = 4;
      const params: OverlayRenderParams = {
        canvas, ctx, dpr: 1, cssW: 800, cssH: 600,
        cam: { cx: 50, cy: 50, zoom: 8 }, boardWidth: 100, boardHeight: 100,
        overlayMode: renderer.overlayMode, timelapseMode: false, showFactionNames: true,
        factionLabels: [1, 2].map(factionId => ({
          factionId, centerX: factionId === 1 ? 25 : 75, centerY: 50,
          cellCount: 400, spanW: 20, spanH: 20, isPrimary: true,
        })),
        factionMap: new Map([
          [1, { ...faction, id: 1, name: '加盟勢力' }],
          [2, { ...faction, id: 2, name: '未加盟勢力' }],
        ]),
        allianceLabels: renderer.activeAllianceLabels,
        timelapseFactionMap: new Map([[1, { id: 1, name: '当時の勢力名', color_id: 1 }]]),
        user: null, actionMode: 0, selectedColorId: 0, paintColorId: null, pinnedFactionId: 0,
        showAutoPaintTargets: false, autoPaintEditActive: false, autoPaintDraft: null,
        autoPaintBrushColor: null, autoPaintSelectedRectIndex: null,
        autoPaintRectTransform: null, autoPaintRectDrag: null,
        multiSelectActive: false, multiSelectCells: new Map(), multiSelectPlan: null,
        multiSelectCurrentCell: null, multiSelectRectDrag: null,
        highlightedLogCells: null, reducedMotion: true, buffers: null,
        fxList: [], now: 0, labelDirty: true,
        cache: {
          lastCx: 0, lastCy: 0, lastZoom: 0, lastW: 0, lastH: 0,
          hadActiveFx: false, hadLogHighlight: false, labelWidthCache: new Map(),
        },
      };
      const fillText = vi.mocked(ctx.fillText);
      expect(renderer.activeAllianceLabels?.get(1)).toBe('同盟名');
      expect(renderer.activeAllianceLabels?.get(2)).toBeUndefined();
      renderOverlayFrame(params);
      expect(fillText.mock.calls.map(([name]) => name).sort()).toEqual(['同盟名', '未加盟勢力']);

      fillText.mockClear();
      renderer.overlayMode = 5;
      expect(renderer.activeAllianceLabels).toBeUndefined();
      renderOverlayFrame({
        ...params,
        overlayMode: renderer.overlayMode,
        allianceLabels: renderer.activeAllianceLabels,
      });
      expect(fillText.mock.calls.map(([name]) => name).sort()).toEqual(['加盟勢力', '未加盟勢力']);

      fillText.mockClear();
      renderer.overlayMode = 4;
      renderOverlayFrame({
        ...params,
        overlayMode: renderer.overlayMode,
        allianceLabels: renderer.activeAllianceLabels,
        timelapseMode: true,
      });
      expect(fillText.mock.calls.map(([name]) => name).sort()).toEqual(['当時の勢力名', '未加盟勢力']);

      // 同じ配置のまま外交情報が更新されても、ライブの標準・勢力カラー表示だけに反映する。
      const colors = new Map<string, typeof ctx.fillStyle>();
      fillText.mockImplementation(name => { colors.set(name, ctx.fillStyle); });
      const live = {
        ...params, allianceLabels: undefined, getFactionRelation: renderer.getFactionRelation,
        relationViewerFactionId: renderer.relationViewerFactionId,
        user: { faction_id: 1 } as OverlayRenderParams['user'],
      };
      const labelColor = (overlayMode: OverlayRenderParams['overlayMode'], timelapseMode = false) => {
        colors.clear();
        renderOverlayFrame({ ...live, overlayMode, timelapseMode });
        return colors.get('未加盟勢力');
      };
      const factions = [...params.factionMap.values()];
      expect(labelColor(0)).toBe('#f8fafc');
      expect(colors.get('⚑ 加盟勢力')).toBe('#ffe48a');
      renderer.updateFactionMetadata(factions, 1, new Set([2]));
      expect(labelColor(0)).toBe('#ff8585');
      const switched = {
        ...live, overlayMode: 0 as const, labelDirty: false,
        user: { faction_id: 3 } as OverlayRenderParams['user'],
      };
      colors.clear();
      renderOverlayFrame(switched);
      expect(colors.get('加盟勢力')).toBe('#f8fafc');
      expect(colors.get('未加盟勢力')).toBe('#f8fafc');
      renderer.updateFactionMetadata(factions, 3, new Set([1]));
      colors.clear();
      renderOverlayFrame({ ...switched, relationViewerFactionId: renderer.relationViewerFactionId });
      expect(colors.get('加盟勢力')).toBe('#ff8585');
      expect(colors.get('未加盟勢力')).toBe('#f8fafc');
      renderer.updateFactionMetadata(factions, 1, new Set([2]));
      expect(labelColor(1)).toBe('#ff8585');
      expect(labelColor(5)).toBe('#f8fafc');
      expect(labelColor(0, true)).toBe('#f8fafc');
      renderer.updateFactionMetadata(factions, 1, new Set(), [], new Set([2]));
      expect(labelColor(0)).toBe('#ffaf61');
      renderer.updateFactionMetadata(factions, 1, new Set(), [
        { id: 1, name: '同盟名', members: [1, 2], color_id: 3 },
      ]);
      expect(labelColor(1)).toBe('#80baff');
      for (const [suzerain, subject, expected] of [[1, 2, '#70e9ff'], [2, 1, '#d0a1ff']] as const) {
        renderer.updateFactionMetadata(factions, 1, new Set(), [], undefined, [
          { suzerain_faction_id: suzerain, protectorate_faction_id: subject },
        ]);
        expect(labelColor(0)).toBe(expected);
      }
      pulseBase = params;
    } finally {
      renderer?.dispose();
      vi.unstubAllGlobals();
    }

    const liveFrame = { ...pulseBase, fullBoardRevision: 1, visibleLayerRevision: 0, labelDirty: false };
    renderOverlayFrame(liveFrame);
    const original = liveFrame.cache.placedLabels;
    vi.mocked(ctx.fillText).mockClear();
    for (let seq = 2; seq <= 200; seq += 2) {
      renderOverlayFrame({ ...liveFrame, committedSabSeq: seq, boardRevision: seq });
    }
    expect(ctx.fillText).not.toHaveBeenCalled();
    renderOverlayFrame({ ...liveFrame, labelDirty: true, relationViewerFactionId: 2 });
    expect(liveFrame.cache.placedLabels).toBe(original);
    expect(ctx.fillText).toHaveBeenCalled();
    renderOverlayFrame({ ...liveFrame, fullBoardRevision: 2 });
    expect(liveFrame.cache.placedLabels).not.toBe(original);
    const afterReset = liveFrame.cache.placedLabels;
    renderOverlayFrame({ ...liveFrame, fullBoardRevision: 2, cam: { ...liveFrame.cam, cx: 60 } });
    expect(liveFrame.cache.placedLabels).not.toBe(afterReset);

    const pulse = {
      ...pulseBase,
      labelDirty: false,
      reducedMotion: false,
      highlightedLogCells: [[1, 1] as [number, number]],
    };
    renderOverlayFrame({ ...pulse, now: 100 });
    vi.mocked(ctx.fillText).mockClear();
    renderOverlayFrame({ ...pulse, now: 116 });
    expect(ctx.fillText).not.toHaveBeenCalled();
    const placed = pulse.cache.placedLabels;
    expect(placed).toHaveLength(2);
    renderOverlayFrame({ ...pulse, now: 150 });
    expect(pulse.cache.placedLabels).toBe(placed);
    renderOverlayFrame({ ...pulse, now: 200, labelDirty: true });
    expect(pulse.cache.placedLabels).not.toBe(placed);
    expect(ctx.fillText).toHaveBeenCalled();
  });

  it('timelapseMode ではライブ盤面の包囲・陥落一時演出を描画せず破棄する', () => {
    const { ctx } = createMockCtx();
    const canvas = { width: 400, height: 300 } as HTMLCanvasElement;
    Object.assign(ctx, { canvas, setTransform: vi.fn(), arc: vi.fn(), measureText: () => ({ width: 60 }) });
    const siegeFx = [
      {
        kind: 'collapse' as const,
        startedAt: 1000,
        durationMs: 1400,
        spans: [[10, 10, 11] as [number, number, number]],
        minX: 10,
        minY: 10,
        maxX: 11,
        maxY: 10,
        centerX: 11,
        centerY: 10.5,
        radiusCells: 2,
        color: '#ef4444',
        accentColor: '#fecaca',
        label: '包囲陥落 -2',
        isVictim: true,
        seed: 1,
      },
    ];
    const baseParams: OverlayRenderParams = {
      canvas, ctx, dpr: 1, cssW: 400, cssH: 300,
      cam: { cx: 11, cy: 10.5, zoom: 16 }, boardWidth: 32, boardHeight: 32,
      overlayMode: 0, timelapseMode: true, showFactionNames: false,
      factionLabels: [], factionMap: new Map(), allianceLabels: undefined,
      timelapseFactionMap: new Map(), user: null, actionMode: 0, selectedColorId: 0,
      paintColorId: null, pinnedFactionId: 0, showAutoPaintTargets: false,
      autoPaintEditActive: false, autoPaintDraft: null, autoPaintBrushColor: null,
      autoPaintSelectedRectIndex: null, autoPaintRectTransform: null, autoPaintRectDrag: null,
      multiSelectActive: false, multiSelectCells: new Map(), multiSelectPlan: null,
      multiSelectCurrentCell: null, multiSelectRectDrag: null,
      highlightedLogCells: null, reducedMotion: false, buffers: null,
      fxList: [], siegeFxList: siegeFx, now: 1200, labelDirty: true,
      cache: {
        lastCx: 0, lastCy: 0, lastZoom: 0, lastW: 0, lastH: 0,
        hadActiveFx: false, hadActiveSiegeFx: false, hadLogHighlight: false,
        labelWidthCache: new Map(),
      },
    };
    const fillText = vi.mocked(ctx.fillText);
    const tlRes = renderOverlayFrame(baseParams);
    expect(tlRes.nextSiegeFxList).toEqual([]);
    expect(fillText).not.toHaveBeenCalled();

    // ライブ復帰後の新規イベントのみ描画される
    const liveRes = renderOverlayFrame({
      ...baseParams,
      timelapseMode: false,
      siegeFxList: [{ ...siegeFx[0], label: '包囲陥落! +3' }],
      now: 1250,
    });
    expect(liveRes.nextSiegeFxList).toHaveLength(1);
    expect(fillText.mock.calls.map(([t]) => t)).toContain('包囲陥落! +3');
  });
});

describe('drawLayerHeatmapValues', () => {
  it('整合スナップショットが読めた場合は方式3Aの色ID(bit6=0含む)でも可視範囲の層数を描画し海・無所属を除外して false を返す', () => {
    const buf = createBuffers(8, 2);
    // (4,4): colorId=5 (bit6=0), layers=3, fid=5 の陸地セル
    const cellIdx = 4 * 8 + 4;
    const rawOff = cellIdx * CELL_BYTES;
    buf.rawCells[rawOff] = 1; // land
    buf.rawCells[rawOff + 1] = 5; // colorId (0..63)
    buf.rawCells[rawOff + 2] = 3; // layers = 3
    buf.rawCells[rawOff + 4] = 5; // fid = 5
    packCellToRgba8ui(buf.rawCells, cellIdx, buf.gpuTex);

    // (4,5): 16層超の高層セル (layers=30) も rawCells から実数値そのまま描画されること
    const highIdx = 5 * 8 + 4;
    const highRawOff = highIdx * CELL_BYTES;
    buf.rawCells[highRawOff] = 1;
    buf.rawCells[highRawOff + 1] = 8;
    buf.rawCells[highRawOff + 2] = 30;
    buf.rawCells[highRawOff + 4] = 5;
    packCellToRgba8ui(buf.rawCells, highIdx, buf.gpuTex, 10, 30);

    // (3,4): 海マス (terrain=0) は layers / factionId にゴミが入っていても描画されないこと
    const seaRawOff = (4 * 8 + 3) * CELL_BYTES;
    buf.rawCells[seaRawOff] = 0; // sea
    buf.rawCells[seaRawOff + 2] = 4;
    buf.rawCells[seaRawOff + 4] = GPU_SEA_FACTION_ID & 0xff;
    buf.rawCells[seaRawOff + 5] = GPU_SEA_FACTION_ID >> 8;

    // (5,4): 無所属陸地 (fid=0) は描画されないこと
    const neutralRawOff = (4 * 8 + 5) * CELL_BYTES;
    buf.rawCells[neutralRawOff] = 1;
    buf.rawCells[neutralRawOff + 2] = 2;
    buf.rawCells[neutralRawOff + 4] = 0;
    buf.rawCells[neutralRawOff + 5] = 0;

    const { ctx } = createMockCtx();
    const retry = drawLayerHeatmapValues(
      ctx,
      { cx: 4, cy: 4, zoom: 20 },
      200,
      200,
      buf
    );

    expect(retry).toBe(false);
    expect(ctx.strokeText).toHaveBeenCalledTimes(2);
    expect(ctx.fillText).toHaveBeenCalledTimes(2);
    const rendered = (ctx.fillText as ReturnType<typeof vi.fn>).mock.calls.map((c) => c[0]);
    expect(rendered).toEqual(['3', '30']);
    expect(ctx.clearRect).not.toHaveBeenCalled();
  });

  it('SeqLock 競合時は他オーバーレイを守るため clearRect を呼ばずリトライ要求(true)のみ返す', () => {
    const buf = createBuffers(8, 1); // 奇数: 書き込み中
    const off = (4 * 8 + 4) * CELL_BYTES;
    buf.rawCells[off] = 1;
    buf.rawCells[off + 2] = 4;
    buf.rawCells[off + 4] = 2;

    const { ctx } = createMockCtx();
    const retry = drawLayerHeatmapValues(
      ctx,
      { cx: 4, cy: 4, zoom: 20 },
      200,
      200,
      buf
    );

    expect(retry).toBe(true);
    expect(ctx.clearRect).not.toHaveBeenCalled();
    expect(ctx.strokeText).not.toHaveBeenCalled();
    expect(ctx.fillText).not.toHaveBeenCalled();
  });
});

describe('drawLogHighlightOverlay', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('途切れた隣接行と画面端でも露出した境界だけを描く', () => {
    const { ctx } = createMockCtx();
    drawLogHighlightOverlay(ctx, { cx: 4, cy: 4, zoom: 10 }, 80, 80, 8, null,
      [[0, 0, 7], [1, 0, 1], [1, 3, 4], [1, 6, 7]], 0, true, 'default');
    expect(ctx.moveTo).toHaveBeenCalledWith(20, 10);
    expect(ctx.lineTo).toHaveBeenCalledWith(30, 10);
    expect(ctx.moveTo).toHaveBeenCalledWith(50, 10);
    expect(ctx.lineTo).toHaveBeenCalledWith(60, 10);
    expect(ctx.lineTo).toHaveBeenCalledTimes(14);
  });

  it('spans入力＋defaultトーンでシアン半透明塗りと暗色下地付き発光輪郭線を描画する', () => {
    const { ctx, fillRectCalls, strokeCalls } = createMockCtx();
    drawLogHighlightOverlay(
      ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      null,
      [[4, 4, 5]],
      0,
      true,
      'default'
    );

    expect(fillRectCalls).toHaveLength(1);
    expect(fillRectCalls[0]?.fillStyle).toBe('#38bdf8');
    expect(fillRectCalls[0]?.globalAlpha).toBeCloseTo(0.34 + 0.65 * 0.16, 4);
    expect(ctx.globalAlpha).toBe(1);
    expect(strokeCalls).toHaveLength(2);
    expect(strokeCalls[0]?.strokeStyle).toBe('rgba(9, 14, 26, 0.82)');
    expect(strokeCalls[1]?.strokeStyle).toContain('rgba(253, 224, 71');
    expect(strokeCalls[0]!.lineWidth).toBeGreaterThan(strokeCalls[1]!.lineWidth);
  });

  it('広域ズームアウト時(zoom < 3)は暗色下地＋破線バウンディングボックス枠を描画する', () => {
    const { ctx, fillRectCalls, strokeRectCalls } = createMockCtx();
    drawLogHighlightOverlay(
      ctx,
      { cx: 5, cy: 5, zoom: 2 },
      200,
      200,
      16,
      [[4, 4]],
      null,
      0,
      true,
      'danger'
    );

    expect(fillRectCalls).toHaveLength(1);
    expect(fillRectCalls[0]?.fillStyle).toBe('#ef4444');
    expect(ctx.setLineDash).toHaveBeenCalledWith([6, 4]);
    expect(ctx.setLineDash).toHaveBeenCalledWith([]);
    expect(strokeRectCalls).toHaveLength(2);
    expect(strokeRectCalls[0]).toMatchObject({
      strokeStyle: 'rgba(9, 14, 26, 0.82)',
      lineWidth: 4.2,
    });
    expect(strokeRectCalls[1]).toMatchObject({
      strokeStyle: '#f87171',
      lineWidth: 2.2,
    });
  });

  it('空配列または盤面範囲外座標のみの場合は描画せず終了する', () => {
    const { ctx, fillRectCalls, strokeCalls, strokeRectCalls } = createMockCtx();
    drawLogHighlightOverlay(
      ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      [
        [-1, 2],
        [16, 3],
      ],
      [],
      0,
      true,
      'danger'
    );

    expect(fillRectCalls).toHaveLength(0);
    expect(strokeCalls).toHaveLength(0);
    expect(strokeRectCalls).toHaveLength(0);
  });

  it('cells入力＋dangerトーンでスパン集約・赤塗り・白斜線ハッチング・暗色下地付き輪郭線を描画する', () => {
    const fakeHatch = { kind: 'hatch' } as unknown as CanvasPattern;
    const fakeTileCtx = {
      fillStyle: '',
      strokeStyle: '',
      lineWidth: 0,
      fillRect: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      stroke: vi.fn(),
    };
    const fakeTile = {
      width: 0,
      height: 0,
      getContext: vi.fn(() => fakeTileCtx),
    };
    vi.stubGlobal('document', {
      createElement: vi.fn(() => fakeTile),
    });

    const { ctx, fillRectCalls, strokeCalls } = createMockCtx(fakeHatch);
    drawLogHighlightOverlay(
      ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      [
        [4, 4],
        [5, 4],
      ],
      null,
      0,
      true,
      'danger'
    );

    // 連続2マスが1スパンに集約されるため、ベース塗り1回＋斜線ハッチング1回の計2回になる
    expect(fillRectCalls).toHaveLength(2);
    expect(fillRectCalls[0]?.fillStyle).toBe('#ef4444');
    expect(fillRectCalls[1]?.fillStyle).toBe(fakeHatch);
    expect(fillRectCalls[1]?.globalAlpha).toBe(1);
    expect(strokeCalls).toHaveLength(2);
    expect(strokeCalls[0]?.strokeStyle).toBe('rgba(9, 14, 26, 0.82)');
    expect(strokeCalls[1]?.strokeStyle).toContain('rgba(253, 224, 71');
  });

  it('異なるCanvasRenderingContext2D間で斜線パターンキャッシュを共有しない', () => {
    const fakeHatch = { kind: 'hatch' } as unknown as CanvasPattern;
    const fakeTileCtx = {
      fillStyle: '',
      strokeStyle: '',
      lineWidth: 0,
      fillRect: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      stroke: vi.fn(),
    };
    const fakeTile = {
      width: 0,
      height: 0,
      getContext: vi.fn(() => fakeTileCtx),
    };
    vi.stubGlobal('document', {
      createElement: vi.fn(() => fakeTile),
    });

    const first = createMockCtx(fakeHatch);
    drawLogHighlightOverlay(
      first.ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      null,
      [[4, 4, 5]],
      0,
      true,
      'default'
    );
    expect(first.fillRectCalls).toHaveLength(2);
    expect(first.fillRectCalls[1]?.fillStyle).toBe(fakeHatch);

    vi.unstubAllGlobals();
    const second = createMockCtx();
    drawLogHighlightOverlay(
      second.ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      null,
      [[4, 4, 5]],
      0,
      true,
      'default'
    );
    expect(second.fillRectCalls).toHaveLength(1);
    expect(second.fillRectCalls[0]?.fillStyle).toBe('#38bdf8');
  });
});

describe('drawAutoPaintDragPreview', () => {
  it('盤面外のみのドラッグ座標ではプレビューを描画しない', () => {
    const { ctx, fillRectCalls, strokeRectCalls } = createMockCtx();
    drawAutoPaintDragPreview(
      ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: -5, startY: -5, curX: -1, curY: -1 },
      null,
      null,
      null,
      1,
      8
    );
    expect(fillRectCalls).toHaveLength(0);
    expect(strokeRectCalls).toHaveLength(0);
  });

  it('キャプチャプレビューで boardSize 不一致時は走査せず、一致時は同一 seq でキャッシュを使い seq 更新で再集計する', () => {
    const buf = createBuffers(8, 2);
    const setOwned = (x: number, y: number, fid: number) => {
      const off = (y * 8 + x) * CELL_BYTES;
      buf.rawCells[off] = 1;
      buf.rawCells[off + 4] = fid & 0xff;
      buf.rawCells[off + 5] = (fid >> 8) & 0xff;
    };
    setOwned(1, 1, 3);
    setOwned(2, 1, 3);

    // boardSize 不一致時はカウントせずラベルに自領土数が出ない
    const mismatch = createMockCtx();
    drawAutoPaintDragPreview(
      mismatch.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 3, curY: 3 },
      null,
      null,
      buf,
      3,
      16
    );
    expect((mismatch.ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 4×4'
    );

    // 初回集計: 2マス
    const first = createMockCtx();
    drawAutoPaintDragPreview(
      first.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 3, curY: 3 },
      null,
      null,
      buf,
      3,
      8
    );
    expect((first.ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 4×4 (自領土 2マス)'
    );

    // rawCells を増やしても seq が同じならキャッシュ値(2マス)が返る
    setOwned(3, 1, 3);
    const cached = createMockCtx();
    drawAutoPaintDragPreview(
      cached.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 3, curY: 3 },
      null,
      null,
      buf,
      3,
      8
    );
    expect((cached.ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 4×4 (自領土 2マス)'
    );

    // seq 更新後は再集計され 3マスになる
    buf.ctrl![0] = 4;
    const refreshed = createMockCtx();
    drawAutoPaintDragPreview(
      refreshed.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 3, curY: 3 },
      null,
      null,
      buf,
      3,
      8
    );
    expect((refreshed.ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 4×4 (自領土 3マス)'
    );
  });

  it('広域(50,000マス超)のキャプチャプレビュー時は集計省略ラベルを表示する', () => {
    const { ctx } = createMockCtx();
    drawAutoPaintDragPreview(
      ctx,
      { cx: 200, cy: 200, zoom: 1 },
      400,
      400,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 299, curY: 299 },
      null,
      null,
      null,
      1,
      512
    );
    expect((ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 300×300 (広域のため集計省略)'
    );
  });
});

describe('drawAutoPaintOverlay', () => {
  it('選択中矩形の四隅リサイズハンドルは showResizeHandles=true の時のみ描画する', () => {
    const targets = {
      rects: [{ x1: 2, y1: 2, x2: 5, y2: 5 }],
      cells: [],
    };

    const withHandles = createMockCtx();
    drawAutoPaintOverlay(
      withHandles.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      targets,
      true,
      false,
      null,
      0,
      true
    );
    const whiteHandlesOn = withHandles.fillRectCalls.filter(
      (c) => c.fillStyle === '#ffffff' && c.args[2] === 8 && c.args[3] === 8
    );
    expect(whiteHandlesOn).toHaveLength(4);
    expect(withHandles.strokeRectCalls.some((c) => c.strokeStyle === '#facc15')).toBe(true);

    const withoutHandles = createMockCtx();
    drawAutoPaintOverlay(
      withoutHandles.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      targets,
      true,
      false,
      null,
      0,
      false
    );
    const whiteHandlesOff = withoutHandles.fillRectCalls.filter(
      (c) => c.fillStyle === '#ffffff' && c.args[2] === 8 && c.args[3] === 8
    );
    expect(whiteHandlesOff).toHaveLength(0);
    expect(withoutHandles.strokeRectCalls.some((c) => c.strokeStyle === '#facc15')).toBe(true);
  });

  it('非正方形盤面 (1000×500) のログハイライトで y>=500 の範囲外セルを除外する', () => {
    const { ctx, fillRectCalls, strokeCalls, strokeRectCalls } = createMockCtx();
    drawLogHighlightOverlay(
      ctx,
      { cx: 500, cy: 250, zoom: 10 },
      400,
      400,
      1000,
      [
        [100, 500],
        [100, 750],
      ],
      null,
      0,
      true,
      'default',
      500
    );

    expect(fillRectCalls).toHaveLength(0);
    expect(strokeCalls).toHaveLength(0);
    expect(strokeRectCalls).toHaveLength(0);
  });

  it('層数表示はWebGL確定済みSAB世代と不一致または保留中のとき描画せず再試行を要求する', () => {
    const rawCells = new Uint8Array(4 * 4 * 8);
    // (1, 1): land, layers=5, faction=1
    const off = (1 * 4 + 1) * 8;
    rawCells[off] = 1;
    rawCells[off + 2] = 5;
    rawCells[off + 4] = 1;
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 4);
    const buf = {
      boardWidth: 4,
      boardHeight: 4,
      sabEnabled: true,
      rawCellsBuffer: rawCells.buffer,
      gpuTexBuffer: new ArrayBuffer(4 * 4 * 4),
      rawCells,
      gpuTex: new Uint8Array(4 * 4 * 4),
      ctrl,
    };

    const mismatch = createMockCtx();
    // WebGL は世代 2 のまま、SAB は世代 4 → 描画せず retry
    expect(drawLayerHeatmapValues(mismatch.ctx, { cx: 1.5, cy: 1.5, zoom: 32 }, 200, 200, buf, 2, false)).toBe(true);
    expect(mismatch.ctx.fillText).not.toHaveBeenCalled();

    // 保留アップロード中 → 世代一致でも描画せず retry
    const pending = createMockCtx();
    expect(drawLayerHeatmapValues(pending.ctx, { cx: 1.5, cy: 1.5, zoom: 32 }, 200, 200, buf, 4, true)).toBe(true);
    expect(pending.ctx.fillText).not.toHaveBeenCalled();

    // 確定世代が一致すれば描画して retry なし
    const matched = createMockCtx();
    expect(drawLayerHeatmapValues(matched.ctx, { cx: 1.5, cy: 1.5, zoom: 32 }, 200, 200, buf, 4, false)).toBe(false);
    expect(matched.ctx.fillText).toHaveBeenCalled();
  });

  it('キャプチャ範囲の自領土件数は検証済みseqでキャッシュし、読取直後に進んだseqへ古い件数を紐づけない', () => {
    const rawCells = new Uint8Array(4 * 4 * 8);
    // 初期状態 (seq=2): (0,0) の1マスだけ自領土 (faction=1)
    rawCells[0] = 1;
    rawCells[4] = 1;
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 2);
    const buf = {
      boardWidth: 4,
      boardHeight: 4,
      sabEnabled: true,
      rawCellsBuffer: rawCells.buffer,
      gpuTexBuffer: new ArrayBuffer(4 * 4 * 4),
      rawCells,
      gpuTex: new Uint8Array(4 * 4 * 4),
      ctrl,
      terrainRev: 0,
      fallbackRev: 0,
    };
    const drag = { active: true, kind: 'capture' as const, startX: 0, startY: 0, curX: 1, curY: 1 };

    // sabTrySnapshotReadWithSeq の終端検証 (Atomics.add) の直後に別スレッドが seq=4 へ更新した状況を再現
    const origAdd = Atomics.add;
    let simulatedRace = false;
    const addSpy = vi.spyOn(Atomics, 'add').mockImplementation((arr, idx, val) => {
      const prev = origAdd(arr, idx, val);
      if (!simulatedRace && (arr as unknown) === ctrl && idx === 0 && (val as unknown) === 0) {
        simulatedRace = true;
        // (1,0) も自領土になり seq=4 へ進む
        rawCells[8] = 1;
        rawCells[12] = 1;
        Atomics.store(ctrl, 0, 4);
      }
      return prev;
    });

    try {
      const first = createMockCtx();
      drawAutoPaintDragPreview(first.ctx, { cx: 1, cy: 1, zoom: 20 }, 200, 200, drag, null, null, buf, 1, 4, 4);
      expect(first.ctx.fillText).toHaveBeenCalledWith(expect.stringContaining('自領土 1マス'), expect.any(Number), expect.any(Number));

      // 次回描画 (seq=4) では古い件数 (1マス) が seq=4 に誤キャッシュされておらず 2マスへ更新される
      const second = createMockCtx();
      drawAutoPaintDragPreview(second.ctx, { cx: 1, cy: 1, zoom: 20 }, 200, 200, drag, null, null, buf, 1, 4, 4);
      expect(second.ctx.fillText).toHaveBeenCalledWith(expect.stringContaining('自領土 2マス'), expect.any(Number), expect.any(Number));
    } finally {
      addSpy.mockRestore();
    }
  });

  it('上限いっぱいの同一座標矩形を上書き・統合するプレビューでは上限超過と表示しない', () => {
    // 1) 新規ドラッグで既存の 50,000 マス矩形と同一座標をなぞる（色だけ変更するケース）
    const fullDraft = {
      enabled: true,
      mode: 'targeted' as const,
      targets: {
        rects: [{ x1: 0, y1: 0, x2: 249, y2: 199, color_id: 1 }],
        cells: [],
      },
    } as unknown as Parameters<typeof drawAutoPaintDragPreview>[5];
    const dragSame = { active: true, kind: 'rect' as const, startX: 0, startY: 0, curX: 249, curY: 199 };
    const sameMock = createMockCtx();
    drawAutoPaintDragPreview(
      sameMock.ctx,
      { cx: 125, cy: 100, zoom: 1 },
      400,
      300,
      dragSame,
      fullDraft,
      2,
      null,
      1,
      300,
      300
    );
    expect(sameMock.strokeRectCalls.some((c) => c.strokeStyle === '#ef4444')).toBe(false);
    expect(sameMock.ctx.fillText).not.toHaveBeenCalledWith(
      expect.stringContaining('上限超過'),
      expect.any(Number),
      expect.any(Number)
    );

    // 2) 変形プレビューで別矩形と同一座標に重なって統合される場合は二重加算しない
    const mergeTargets = {
      rects: [
        { x1: 0, y1: 0, x2: 199, y2: 199, color_id: 1 }, // 40,000
        { x1: 200, y1: 0, x2: 299, y2: 99, color_id: 2 }, // 10,000
      ],
      cells: [],
    };
    const transformMock = createMockCtx();
    drawAutoPaintOverlay(
      transformMock.ctx,
      { cx: 150, cy: 100, zoom: 1 },
      400,
      300,
      mergeTargets,
      true,
      false,
      {
        active: true,
        rectIndex: 1,
        mode: 'move',
        curRect: { x1: 0, y1: 0, x2: 199, y2: 199, color_id: 2 },
      },
      1,
      true
    );
    expect(transformMock.strokeRectCalls.some((c) => c.strokeStyle === '#ef4444')).toBe(false);
  });

  it('タイムラプス表示中は既存の単発波紋を描画せず nextFxList から除去する', () => {
    const { ctx } = createMockCtx();
    const canvas = { width: 400, height: 300 } as HTMLCanvasElement;
    Object.assign(ctx, {
      canvas,
      setTransform: vi.fn(),
      measureText: () => ({ width: 20 }),
      arc: vi.fn(),
    });
    const res = renderOverlayFrame({
      canvas,
      ctx,
      dpr: 1,
      cssW: 400,
      cssH: 300,
      cam: { cx: 8, cy: 8, zoom: 16 },
      boardWidth: 16,
      boardHeight: 16,
      overlayMode: 0,
      timelapseMode: true,
      showFactionNames: false,
      factionLabels: [],
      factionMap: new Map(),
      allianceLabels: new Map(),
      timelapseFactionMap: new Map(),
      user: null,
      actionMode: 0,
      selectedColorId: 0,
      paintColorId: null,
      pinnedFactionId: 0,
      showAutoPaintTargets: false,
      autoPaintEditActive: false,
      autoPaintDraft: null,
      autoPaintBrushColor: null,
      autoPaintSelectedRectIndex: null,
      autoPaintRectTransform: null,
      autoPaintRectDrag: null,
      multiSelectActive: false,
      multiSelectCells: new Map(),
      multiSelectPlan: null,
      multiSelectRectDrag: null,
      multiSelectCurrentCell: null,
      highlightedLogCells: null,
      labelDirty: false,
      fxList: [{ x: 4, y: 4, text: '-5 AP', color: '#fde047', startedAt: 100 }],
      now: 200,
      buffers: null,
      timelapseRawCells: null,
      reducedMotion: false,
      cache: {
        lastCx: 8,
        lastCy: 8,
        lastZoom: 16,
        lastW: 400,
        lastH: 300,
        hadActiveFx: true,
        hadLogHighlight: false,
        labelWidthCache: new Map(),
      },
    });
    expect(res.nextFxList).toEqual([]);
    expect(ctx.fillText).not.toHaveBeenCalled();
  });

  it('画面外の包囲だけでは可視判定と描画を止め、パンで再開・離脱や解除で消去する', () => {
    resetSiegeClusterGeometryCache();
    const visCache: SiegeClusterVisibilityCache = {
      camCx: Number.NaN,
      camCy: Number.NaN,
      camZoom: Number.NaN,
      cssW: 0,
      cssH: 0,
      encVersion: -1,
      boardWidth: 0,
      boardHeight: 0,
      captureTicks: -1,
      hasTickSiege: false,
      mapRef: null,
      visible: false,
    };
    const ticksMap = new Map<number, { ownerFactionId: number; ticks: number }>();
    // 盤面右下 (x=90..92, y=90..92) に包囲クラスタを配置
    for (let y = 90; y <= 92; y++) {
      for (let x = 90; x <= 92; x++) {
        ticksMap.set(y * 128 + x, { ownerFactionId: 2, ticks: 1 });
      }
    }
    const offCam = { cx: 10, cy: 10, zoom: 10 };
    const onCam = { cx: 91, cy: 91, zoom: 10 };

    expect(
      resolveVisibleOngoingSiege(visCache, offCam, 200, 200, ticksMap, null, 1, 128, 128, 3, false)
        .hasVisibleSiege
    ).toBe(false);
    expect(
      resolveVisibleOngoingSiege(visCache, onCam, 200, 200, ticksMap, null, 1, 128, 128, 3, false)
        .hasVisibleSiege
    ).toBe(true);
    expect(
      resolveVisibleOngoingSiege(visCache, offCam, 200, 200, ticksMap, null, 1, 128, 128, 3, false)
        .hasVisibleSiege
    ).toBe(false);

    const ctx = Object.assign(createMockCtx(), {
      setTransform: vi.fn(),
      clearRect: vi.fn(),
      fillRect: vi.fn(),
      save: vi.fn(),
      restore: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      stroke: vi.fn(),
      setLineDash: vi.fn(),
      lineDashOffset: 0,
      lineCap: 'butt',
      roundRect: vi.fn(),
    });
    const canvas = { width: 200, height: 200, getContext: () => ctx } as unknown as HTMLCanvasElement;
    const cache: OverlayRenderParams['cache'] = {
      lastCx: Number.NaN,
      lastCy: Number.NaN,
      lastZoom: Number.NaN,
      lastW: 0,
      lastH: 0,
      hadActiveFx: false,
      hadLogHighlight: false,
      siegeVisibilityCache: visCache,
      labelWidthCache: new Map(),
    };
    const base = {
      canvas,
      ctx: ctx as unknown as CanvasRenderingContext2D,
      dpr: 1,
      cssW: 200,
      cssH: 200,
      boardWidth: 128,
      boardHeight: 128,
      overlayMode: 0 as const,
      timelapseMode: false,
      showFactionNames: false,
      factionLabels: [],
      factionMap: new Map(),
      allianceLabels: new Map(),
      timelapseFactionMap: new Map(),
      user: null,
      actionMode: 0 as const,
      selectedColorId: 0,
      paintColorId: null,
      pinnedFactionId: 0,
      showAutoPaintTargets: false,
      autoPaintEditActive: false,
      autoPaintDraft: null,
      autoPaintBrushColor: null,
      autoPaintSelectedRectIndex: null,
      autoPaintRectTransform: null,
      autoPaintRectDrag: null,
      multiSelectActive: false,
      multiSelectCells: new Map(),
      multiSelectPlan: null,
      multiSelectRectDrag: null,
      multiSelectCurrentCell: null,
      highlightedLogCells: null,
      labelDirty: false,
      fxList: [],
      buffers: null,
      timelapseRawCells: null,
      reducedMotion: false,
      encirclementTicksMap: ticksMap,
      encirclementActiveMap: null,
      encirclementVersion: 1,
      encirclementCaptureTicks: 3,
      cache,
    };

    // 1. 画面外: 初回描画後は 50ms 超経過しても再描画しない（静止）
    renderOverlayFrame({ ...base, cam: offCam, now: 100 });
    expect(ctx.clearRect).toHaveBeenCalledTimes(1);
    renderOverlayFrame({ ...base, cam: offCam, now: 500 });
    expect(ctx.clearRect).toHaveBeenCalledTimes(1);

    // 2. パンで画面内に入ると再描画して包囲を描画し、50ms 超経過でパルス更新を再開
    renderOverlayFrame({ ...base, cam: onCam, now: 600 });
    expect(ctx.clearRect).toHaveBeenCalledTimes(2);
    expect(ctx.fillRect).toHaveBeenCalled();
    renderOverlayFrame({ ...base, cam: onCam, now: 700 });
    expect(ctx.clearRect).toHaveBeenCalledTimes(3);

    // 3. 再び画面外へ出ると1回クリアして旧描画を消し、以降は静止
    (ctx.fillRect as ReturnType<typeof vi.fn>).mockClear();
    renderOverlayFrame({ ...base, cam: offCam, now: 800 });
    expect(ctx.clearRect).toHaveBeenCalledTimes(4);
    expect(ctx.fillRect).not.toHaveBeenCalled();
    renderOverlayFrame({ ...base, cam: offCam, now: 1000 });
    expect(ctx.clearRect).toHaveBeenCalledTimes(4);

    // 4. 画面内表示中に包囲解除されると1回クリアして旧描画を消す
    renderOverlayFrame({ ...base, cam: onCam, now: 1100 });
    expect(ctx.clearRect).toHaveBeenCalledTimes(5);
    (ctx.fillRect as ReturnType<typeof vi.fn>).mockClear();
    renderOverlayFrame({
      ...base,
      cam: onCam,
      encirclementTicksMap: new Map(),
      encirclementVersion: 2,
      now: 1200,
    });
    expect(ctx.clearRect).toHaveBeenCalledTimes(6);
    expect(ctx.fillRect).not.toHaveBeenCalled();
  });

  it('包囲の経過Tickのみ更新や同値再取得で行スパン・外周を再構築せず、一斉進行は spans を再利用する', () => {
    resetSiegeClusterGeometryCache();
    const stats = createSiegeClusterCacheStats();
    const makeTicksMap = (
      cells: Array<[number, number, number]>
    ): Map<number, { ownerFactionId: number; ticks: number }> => {
      const m = new Map<number, { ownerFactionId: number; ticks: number }>();
      for (const [idx, owner, ticks] of cells) {
        m.set(idx, { ownerFactionId: owner, ticks });
      }
      return m;
    };

    const w = 16;
    const h = 16;
    const baseMap = makeTicksMap([
      [1 * w + 1, 2, 1],
      [1 * w + 2, 2, 1],
      [1 * w + 3, 2, 1],
    ]);
    const c1 = getCachedSiegeClusters(baseMap, 1, w, h, 3, stats);
    expect(stats.geometryBuilds).toBe(1);
    expect(stats.spanBuilds).toBe(1);
    expect(stats.edgeBuilds).toBe(1);

    // 同値キャッシュヒット
    const c1Hit = getCachedSiegeClusters(baseMap, 1, w, h, 3, stats);
    expect(c1Hit).toBe(c1);
    expect(stats.geometryBuilds).toBe(1);
    expect(stats.cacheHits).toBe(1);

    // 経過Tickのみ変更（別 Map インスタンス・version 更新）→ 形状再構築ゼロ、spans/edges は同一参照
    const progressedMap = makeTicksMap([
      [1 * w + 1, 2, 2],
      [1 * w + 2, 2, 2],
      [1 * w + 3, 2, 2],
    ]);
    const c2 = getCachedSiegeClusters(progressedMap, 2, w, h, 3, stats);
    expect(stats.geometryBuilds).toBe(1);
    expect(stats.spanBuilds).toBe(1);
    expect(stats.edgeBuilds).toBe(1);
    expect(stats.tickUpdates).toBe(1);
    expect(c2[0].maxTicks).toBe(2);
    expect(c2[0].isCritical).toBe(true);
    expect(c2[0].spans).toBe(c1[0].spans);
    expect(c2[0].edges).toBe(c1[0].edges);

    // 全セル一斉進行 → 継続表示クラスタの spans をそのまま再利用
    diffEncirclementTransitions(baseMap, progressedMap, w, h, 3, 100, c2, stats);
    expect(stats.transitionSpanReuses).toBe(1);
    expect(stats.transitionSpanBuilds).toBe(0);

    // 部分進行（1セルのみ進行）→ サブセットの spans を構築して演出対象を維持
    const partialMap = makeTicksMap([
      [1 * w + 1, 2, 3],
      [1 * w + 2, 2, 2],
      [1 * w + 3, 2, 2],
    ]);
    const c3 = getCachedSiegeClusters(partialMap, 3, w, h, 3, stats);
    const partialFx = diffEncirclementTransitions(progressedMap, partialMap, w, h, 3, 200, c3, stats);
    expect(partialFx).toHaveLength(1);
    expect(stats.transitionSpanBuilds).toBe(1);

    // セル除去（領域分割）→ 再構築される
    const splitMap = makeTicksMap([
      [1 * w + 1, 2, 3],
      [1 * w + 3, 2, 2],
    ]);
    const cSplit = getCachedSiegeClusters(splitMap, 4, w, h, 3, stats);
    expect(cSplit).toHaveLength(2);
    expect(stats.geometryBuilds).toBe(2);

    // 所有変更 → 再構築される
    const ownerChangedMap = makeTicksMap([
      [1 * w + 1, 5, 3],
      [1 * w + 3, 2, 2],
    ]);
    getCachedSiegeClusters(ownerChangedMap, 5, w, h, 3, stats);
    expect(stats.geometryBuilds).toBe(3);

    // 成立包囲（activeMap）の再取得でも同じ形状なら再構築しない
    const active1 = new Map<number, number>([
      [2 * w + 2, 3],
      [2 * w + 3, 3],
    ]);
    const active2 = new Map<number, number>([
      [2 * w + 2, 3],
      [2 * w + 3, 3],
    ]);
    const a1 = getCachedActiveSiegeClusters(active1, 1, w, h, stats);
    const buildsAfterA1 = stats.geometryBuilds;
    const a2 = getCachedActiveSiegeClusters(active2, 2, w, h, stats);
    expect(stats.geometryBuilds).toBe(buildsAfterA1);
    expect(a2).toBe(a1);
  });

  it('タイムラプスの保護国関係線は最新色ではなくフレーム時点の宗主国色を使う', () => {
    const mock = createMockCtx();
    const canvas = { width: 400, height: 300 } as HTMLCanvasElement;
    const strokeStyles: string[] = [];
    Object.assign(mock.ctx, {
      canvas,
      setTransform: vi.fn(),
      measureText: () => ({ width: 20 }),
      arc: vi.fn(),
      save: vi.fn(),
      restore: vi.fn(),
      setLineDash: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      quadraticCurveTo: vi.fn(),
      stroke: () => {
        strokeStyles.push(String(mock.ctx.strokeStyle));
      },
      fill: vi.fn(),
    });
    const baseParams = {
      canvas,
      ctx: mock.ctx,
      dpr: 1,
      cssW: 400,
      cssH: 300,
      cam: { cx: 8, cy: 8, zoom: 16 },
      boardWidth: 16,
      boardHeight: 16,
      overlayMode: 6 as const,
      timelapseMode: true,
      showFactionNames: false,
      factionLabels: [
        { factionId: 1, centerX: 2, centerY: 2, spanW: 4, spanH: 4, cellCount: 10, isPrimary: true },
        { factionId: 2, centerX: 6, centerY: 6, spanW: 4, spanH: 4, cellCount: 5, isPrimary: true },
      ],
      factionMap: new Map(),
      allianceLabels: new Map(),
      // 最新メタでは色 10、フレーム時点では色 2
      timelapseFactionMap: new Map([
        [1, { id: 1, name: '宗主', color_id: 10 }],
        [2, { id: 2, name: '保護国', color_id: 3 }],
      ]),
      timelapseFrameFactions: [
        { id: 1, color_id: 2 },
        { id: 2, color_id: 3 },
      ],
      protectorates: [{ suzerain_faction_id: 1, protectorate_faction_id: 2 }],
      user: null,
      actionMode: 0 as const,
      selectedColorId: 0,
      paintColorId: null,
      pinnedFactionId: 0,
      showAutoPaintTargets: false,
      autoPaintEditActive: false,
      autoPaintDraft: null,
      autoPaintBrushColor: null,
      autoPaintSelectedRectIndex: null,
      autoPaintRectTransform: null,
      autoPaintRectDrag: null,
      multiSelectActive: false,
      multiSelectCells: new Map(),
      multiSelectPlan: null,
      multiSelectCurrentCell: null,
      multiSelectRectDrag: null,
      highlightedLogCells: null,
      reducedMotion: false,
      buffers: null,
      fxList: [],
      siegeFxList: [],
      encirclementTicksMap: null,
      encirclementVersion: 0,
      now: 0,
      labelDirty: true,
      cache: {
        lastCx: Number.NaN,
        lastCy: Number.NaN,
        lastZoom: Number.NaN,
        lastW: 0,
        lastH: 0,
        hadActiveFx: false,
        hadLogHighlight: false,
        hadCessionOverlay: false,
        siegeVisibilityCache: {
          camCx: Number.NaN,
          camCy: Number.NaN,
          camZoom: Number.NaN,
          cssW: 0,
          cssH: 0,
          encVersion: -1,
          boardWidth: 0,
          boardHeight: 0,
          captureTicks: -1,
          hasTickSiege: false,
          mapRef: null,
          visible: false,
        },
        labelWidthCache: new Map<string, number>(),
      },
    };

    renderOverlayFrame(baseParams);
    expect(strokeStyles.length).toBeGreaterThan(0);
    const frameColorStyles = [...strokeStyles];

    // 履歴色なし（旧録画フォールバック）の場合は最新 timelapseFactionMap を使う
    strokeStyles.length = 0;
    renderOverlayFrame({ ...baseParams, timelapseFrameFactions: undefined });
    expect(strokeStyles.length).toBeGreaterThan(0);
    expect(strokeStyles).not.toEqual(frameColorStyles);
  });

  it('モード7の開発度数字はGPU転送確定済みの写しを使い、SAB先行書込や未確定世代では古い色と新数字を混在させない', () => {
    const mock = createMockCtx();
    const canvas = { width: 400, height: 300 } as HTMLCanvasElement;
    const drawnTexts: string[] = [];
    Object.assign(mock.ctx, {
      canvas,
      setTransform: vi.fn(),
      measureText: () => ({ width: 20 }),
      strokeText: vi.fn(),
      fillText: (text: string) => {
        drawnTexts.push(text);
      },
    });
    const w = 16;
    const h = 16;
    const rawCells = new Uint8Array(w * h * 8);
    // セル (2,2) を領有・勢力1 に設定
    const idx = 2 * w + 2;
    rawCells[idx * 8] = 1;
    rawCells[idx * 8 + 4] = 1;
    const devCells = new Uint8Array(w * h);
    devCells[idx] = 2;
    const committedDevCells = new Uint8Array(devCells);
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 2);

    const baseParams = {
      canvas,
      ctx: mock.ctx,
      dpr: 1,
      cssW: 400,
      cssH: 300,
      cam: { cx: 2.5, cy: 2.5, zoom: 24 },
      boardWidth: w,
      boardHeight: h,
      overlayMode: 7 as const,
      timelapseMode: false,
      showFactionNames: false,
      factionLabels: [],
      factionMap: new Map(),
      allianceLabels: new Map(),
      timelapseFactionMap: new Map(),
      user: null,
      actionMode: 0 as const,
      selectedColorId: 0,
      paintColorId: null,
      pinnedFactionId: 0,
      showAutoPaintTargets: false,
      autoPaintEditActive: false,
      autoPaintDraft: null,
      autoPaintBrushColor: null,
      autoPaintSelectedRectIndex: null,
      autoPaintRectTransform: null,
      autoPaintRectDrag: null,
      multiSelectActive: false,
      multiSelectCells: new Map(),
      multiSelectPlan: null,
      multiSelectCurrentCell: null,
      multiSelectRectDrag: null,
      highlightedLogCells: null,
      reducedMotion: false,
      buffers: {
        boardWidth: w,
        boardHeight: h,
        sabEnabled: true,
        rawCellsBuffer: rawCells.buffer,
        gpuTexBuffer: new ArrayBuffer(w * h * 4),
        rawCells,
        gpuTex: new Uint8Array(w * h * 4),
        devCells,
        ctrl,
      },
      currentBufferGen: 1,
      devCommittedBufferGen: 1,
      devTextureReady: true,
      committedDevCells,
      committedSabSeq: 2,
      hasPendingBoardUpload: false,
      fxList: [],
      siegeFxList: [],
      encirclementTicksMap: null,
      encirclementVersion: 0,
      now: 0,
      labelDirty: true,
      cache: {
        lastCx: Number.NaN,
        lastCy: Number.NaN,
        lastZoom: Number.NaN,
        lastW: 0,
        lastH: 0,
        hadActiveFx: false,
        hadLogHighlight: false,
        hadCessionOverlay: false,
        siegeVisibilityCache: {
          camCx: Number.NaN,
          camCy: Number.NaN,
          camZoom: Number.NaN,
          cssW: 0,
          cssH: 0,
          encVersion: -1,
          boardWidth: 0,
          boardHeight: 0,
          captureTicks: -1,
          hasTickSiege: false,
          mapRef: null,
          visible: false,
        },
        labelWidthCache: new Map<string, number>(),
      },
    };

    // Worker が SAB に Lv5 を先行書込しても、GPU 転送確定写しが Lv2 なら 2 を描く
    devCells[idx] = 5;
    drawnTexts.length = 0;
    const res1 = renderOverlayFrame(baseParams);
    expect(res1.needsRetryRedraw).toBe(false);
    expect(drawnTexts).toEqual(['2']);

    // 開発度テクスチャ未確定世代なら数字を保留し通知を待つ
    drawnTexts.length = 0;
    const res2 = renderOverlayFrame({ ...baseParams, devCommittedBufferGen: 0 });
    expect(res2.needsRetryRedraw).toBe(false);
    expect(drawnTexts).toEqual([]);

    // GPU 転送確定後に写しも Lv5 になれば 5 を描く
    committedDevCells[idx] = 5;
    drawnTexts.length = 0;
    const res3 = renderOverlayFrame(baseParams);
    expect(res3.needsRetryRedraw).toBe(false);
    expect(drawnTexts).toEqual(['5']);

    const stable = { ...baseParams, labelDirty: false, fullBoardRevision: 1, devRevision: 1 };
    renderOverlayFrame(stable);
    drawnTexts.length = 0;
    for (let i = 1; i <= 100; i++) {
      Atomics.store(ctrl, 0, 2 + i * 2);
      renderOverlayFrame({ ...stable, committedSabSeq: 2 + i * 2, boardRevision: i });
    }
    expect(drawnTexts).toEqual([]);
    committedDevCells[idx] = 6;
    renderOverlayFrame({ ...stable, committedSabSeq: 202, devRevision: 2 });
    expect(drawnTexts).toEqual(['6']);
  });

  it('モード7の高倍率表示で一括選択の文字(+3)があるマスだけ開発度数字を省略し非選択マスは保持する', () => {
    const mock = createMockCtx();
    const canvas = { width: 400, height: 300 } as HTMLCanvasElement;
    const drawnTexts: string[] = [];
    Object.assign(mock.ctx, {
      canvas,
      setTransform: vi.fn(),
      measureText: () => ({ width: 20 }),
      strokeText: vi.fn(),
      fillText: (text: string) => {
        drawnTexts.push(text);
      },
    });
    const w = 16;
    const h = 16;
    const rawCells = new Uint8Array(w * h * 8);
    const devCells = new Uint8Array(w * h);
    const idxSelected = 2 * w + 2;
    const idxUnselected = 2 * w + 3;
    rawCells[idxSelected * 8] = 1;
    rawCells[idxSelected * 8 + 4] = 1;
    devCells[idxSelected] = 2;
    rawCells[idxUnselected * 8] = 1;
    rawCells[idxUnselected * 8 + 4] = 1;
    devCells[idxUnselected] = 4;

    renderOverlayFrame({
      canvas,
      ctx: mock.ctx,
      dpr: 1,
      cssW: 400,
      cssH: 300,
      cam: { cx: 2.5, cy: 2.5, zoom: 24 },
      boardWidth: w,
      boardHeight: h,
      overlayMode: 7,
      timelapseMode: false,
      showFactionNames: false,
      factionLabels: [],
      factionMap: new Map(),
      allianceLabels: new Map(),
      timelapseFactionMap: new Map(),
      user: null,
      actionMode: 2,
      selectedColorId: 0,
      paintColorId: null,
      pinnedFactionId: 0,
      showAutoPaintTargets: false,
      autoPaintEditActive: false,
      autoPaintDraft: null,
      autoPaintBrushColor: null,
      autoPaintSelectedRectIndex: null,
      autoPaintRectTransform: null,
      autoPaintRectDrag: null,
      multiSelectActive: true,
      multiSelectCells: new Map([[idxSelected, { x: 2, y: 2 }]]),
      multiSelectPlan: {
        executable: [{ key: idxSelected, x: 2, y: 2, kind: 'develop', actionCount: 3, cost: 30 }],
        satisfied: [],
        skipped: [],
        targetLayers: 5,
      } as unknown as Parameters<typeof renderOverlayFrame>[0]['multiSelectPlan'],
      multiSelectCurrentCell: null,
      multiSelectRectDrag: null,
      highlightedLogCells: null,
      reducedMotion: false,
      buffers: {
        boardWidth: w,
        boardHeight: h,
        sabEnabled: false,
        rawCellsBuffer: rawCells.buffer,
        gpuTexBuffer: new ArrayBuffer(w * h * 4),
        rawCells,
        gpuTex: new Uint8Array(w * h * 4),
        devCells,
      },
      currentBufferGen: 1,
      devCommittedBufferGen: 1,
      devTextureReady: true,
      committedDevCells: new Uint8Array(devCells),
      fxList: [],
      siegeFxList: [],
      encirclementTicksMap: null,
      encirclementVersion: 0,
      now: 0,
      labelDirty: true,
      cache: {
        lastCx: Number.NaN,
        lastCy: Number.NaN,
        lastZoom: Number.NaN,
        lastW: 0,
        lastH: 0,
        hadActiveFx: false,
        hadLogHighlight: false,
        hadCessionOverlay: false,
        siegeVisibilityCache: {
          camCx: Number.NaN,
          camCy: Number.NaN,
          camZoom: Number.NaN,
          cssW: 0,
          cssH: 0,
          encVersion: -1,
          boardWidth: 0,
          boardHeight: 0,
          captureTicks: -1,
          hasTickSiege: false,
          mapRef: null,
          visible: false,
        },
        labelWidthCache: new Map<string, number>(),
      },
    });

    expect(drawnTexts).toContain('+3');
    expect(drawnTexts).toContain('4');
    expect(drawnTexts).not.toContain('2');
  });

  it('包囲と補給切れ併存時も固定カメラ100フレームで結合クラスタ配列と可視判定キャッシュを再利用し、条件変更時は失効する', () => {
    resetSiegeClusterGeometryCache();
    const w = 16;
    const h = 16;
    const ticksMap = new Map([
      [1 * w + 1, { ownerFactionId: 1, ticks: 2 }],
      [1 * w + 2, { ownerFactionId: 1, ticks: 2 }],
    ]);
    const supplyCutMap = new Map([
      [8 * w + 8, { ownerFactionId: 2, ticks: 1 }],
      [8 * w + 9, { ownerFactionId: 2, ticks: 1 }],
    ]);
    const visCache: SiegeClusterVisibilityCache = {
      camCx: Number.NaN,
      camCy: Number.NaN,
      camZoom: Number.NaN,
      cssW: 0,
      cssH: 0,
      encVersion: -1,
      boardWidth: 0,
      boardHeight: 0,
      captureTicks: -1,
      hasTickSiege: false,
      mapRef: null,
      visible: false,
    };
    const cam = { cx: 8, cy: 8, zoom: 16 };
    const first = resolveVisibleOngoingSiege(
      visCache, cam, 400, 300, ticksMap, null, 1, w, h, 3, false, supplyCutMap, 5
    );
    expect(first.hasOngoingSiege).toBe(true);
    expect(first.hasVisibleSiege).toBe(true);
    expect(first.clusters).not.toBeNull();
    expect(first.clusters!).toHaveLength(2);

    let reallocCount = 0;
    for (let i = 0; i < 99; i++) {
      const next = resolveVisibleOngoingSiege(
        visCache, cam, 400, 300, ticksMap, null, 1, w, h, 3, false, supplyCutMap, 5
      );
      if (next.clusters !== first.clusters) reallocCount += 1;
      expect(next.hasVisibleSiege).toBe(true);
    }
    expect(reallocCount).toBe(0);

    // 補給切れの閾値変更でキャッシュが失効し再構築される
    const thresholdChanged = resolveVisibleOngoingSiege(
      visCache, cam, 400, 300, ticksMap, null, 1, w, h, 3, false, supplyCutMap, 10
    );
    expect(thresholdChanged.clusters).not.toBe(first.clusters);
    expect(thresholdChanged.clusters).toHaveLength(2);

    // 版変更でも失効し再構築される
    const versionChanged = resolveVisibleOngoingSiege(
      visCache, cam, 400, 300, ticksMap, null, 2, w, h, 3, false, supplyCutMap, 10
    );
    expect(versionChanged.clusters).not.toBe(thresholdChanged.clusters);
  });
});

it('4000区間の画面外・端・再入場で可視区間を再利用する', () => {
  const spans = Array.from({ length: 4000 }, (_, i): [number, number, number] =>
    [Math.floor(i / 4), (i % 4) * 100, (i % 4) * 100 + 1]);
  const cam = { cx: 600, cy: 500, zoom: 10 };
  const off = visibleSpanView(spans, cam, 100, 100);
  expect(off.visible).toHaveLength(0);
  expect(visibleSpanView(spans, cam, 100, 100)).toBe(off);
  cam.cx = 307;
  const edge = visibleSpanView(spans, cam, 100, 100);
  expect(edge.visible).toContainEqual([500, 300, 301]);
  expect(edge.visible.length).toBeLessThan(20);
  expect(edge.minX).toBe(0);
  expect(edge.maxY).toBe(999);
});

it('割譲プレビューの点滅は確定した可視中核を再利用する', () => {
  const b = createBuffers(500,2);
  let reads = 0;
  b.rawCells[3] = 1;
  b.rawCells = new Proxy(b.rawCells,{ get(a,k) { reads++; return Reflect.get(a,k); } });
  const spans = Array.from({length: 500},(_,y): [number,number,number] => [y,0,499]);
  const cam = { cx: 120, cy: 67, zoom: 8 };
  const draw = () => visibleCessionCores(spans,cam,1920,1080,b);
  expect(draw()).toEqual([0,0]);
  expect(reads).toBe(241*136);
  reads = 0;
  expect(draw()).toEqual([0,0]);
  expect(reads).toBe(0);
  b.ctrl![0] = 3;
  expect(draw()).toEqual([]);
  b.rawCells[3] = 0;
  b.rawCells[CELL_BYTES+3] = 1;
  b.ctrl![0] = 4;
  expect(draw()).toEqual([1,0]);
  const other = [[0,0,0]] as [number,number,number][];
  expect(visibleCessionCores(other,cam,1920,1080,b)).toEqual([]);
  reads = 0;
  expect(draw()).toEqual([1,0]);
  expect(visibleCessionCores(other,cam,1920,1080,b)).toEqual([]);
  expect(reads).toBe(0);
  b.geographyRev = 1;
  expect(draw()).toEqual([1,0]);
  expect(reads).toBeGreaterThan(0);
  cam.cx=350;
  expect(draw()).toEqual([]);
  cam.cx=120;
  expect(visibleCessionCores(spans,cam,1920,1080,createBuffers(500,4))).toEqual([]);
});

it('10万マスの拡大表示では表示領域のキーだけを参照し、縮小時は全件を走査する', async () => {
  const { visibleSelection } = await import('./overlayRenderer');
  const selection = new Map<number, { x: number; y: number }>();
  for (let i = 0; i < 100_000; i++) selection.set(i, { x: i % 1000, y: Math.floor(i / 1000) });
  const camera = { cx: 500, cy: 50, zoom: 20 };
  const visible = Array.from(visibleSelection(selection, 1000, 100, camera, 200, 200));
  expect(visible.length).toBeLessThan(250);
  expect(visible).toContainEqual({ x: 494, y: 44 });
  expect(visible).toContainEqual({ x: 505, y: 55 });
  expect(Array.from(visibleSelection(selection, 1000, 100, { ...camera, zoom: 1 }, 1200, 200)))
    .toHaveLength(selection.size);
});
