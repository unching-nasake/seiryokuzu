import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { BoardRenderer } from '../../renderer/glRenderer';
import { isSamePointerClickCell, useCanvasInteraction, type UseCanvasInteractionParams } from './useCanvasInteraction';

function createHost(): Element {
  return {
    nodeType: 1,
    childNodes: [] as unknown[],
    firstChild: null,
    getAttributeNames: () => [] as string[],
    insertBefore() {},
    appendChild() {},
    removeChild() {},
  } as unknown as Element;
}

function makeInteractionParams(options: {
  panOffsetX: { current: number };
  confirmTapMode?: boolean;
  sendMessage?: ReturnType<typeof vi.fn>;
  setSelectedCell?: ReturnType<typeof vi.fn>;
}) {
  const sendMessage = options.sendMessage ?? vi.fn();
  const setSelectedCell = options.setSelectedCell ?? vi.fn();
  const renderer = {
    camera: { cx: 8, cy: 8, zoom: 20 },
    screenToBoard(clientX: number, clientY: number) {
      return {
        x: Math.floor(clientX / 20) + options.panOffsetX.current,
        y: Math.floor(clientY / 20),
      };
    },
    panBy(dx: number, dy: number) {
      this.camera.cx -= dx / this.camera.zoom;
      this.camera.cy -= dy / this.camera.zoom;
    },
    zoomAt() {},
  } as unknown as BoardRenderer;

  const season = {
    season_id: 1,
    phase: 'active' as const,
    board_width: 16,
    board_height: 16,
    tick_number: 1,
    cost_config: {
      claim_cost: 1,
      reinforce_cost: 1,
      enemy_normal_multiplier: 1,
      enemy_core_multiplier: 2,
      core_distance_threshold: 0,
      core_distance_step: 1,
      core_distance_rate: 0,
    },
    game_rules: { max_layers: 10, encirclement_capture_ticks: 12 },
  };

  const user = {
    id: 1,
    username: 'tester',
    faction_id: 2,
    auto_paint_enabled: false,
    permissions: {
      is_leader: false,
      is_vice_leader: false,
      can_declare_war: true,
      can_ceasefire: false,
      can_manage_members: false,
      can_recolor: false,
    },
    incoming_join_requests: [],
    outgoing_join_request_faction_ids: [],
    ap: 50,
    max_ap: 100,
  };

  const params: UseCanvasInteractionParams = {
    canvasRef: { current: null },
    rendererRef: { current: renderer },
    netWorkerRef: { current: { postMessage: sendMessage } as unknown as Worker },
    logicWorkerRef: { current: null },
    boardSyncedRef: { current: true },
    boardSyncConnSeqRef: { current: 1 },
    hoverInfoRef: { current: null },
    nextInspectRequestIdRef: { current: 1 },
    pendingInspectRef: { current: null },
    refreshHoverFromLastMouseRef: { current: () => {} },
    refreshActiveInspectRef: { current: () => {} },
    syncRendererHoverVisuals: vi.fn(),
    boardLoaded: true,
    user: user as unknown as UseCanvasInteractionParams['user'],
    factions: [],
    diplomacy: { wars: [], truces: [], alliances: [] },
    season: season as unknown as UseCanvasInteractionParams['season'],
    actionMode: 0,
    selectedColorId: 1,
    selectedCell: null,
    pendingWar: null,
    nextActionIdRef: { current: 1 },
    wsGenRef: { current: 1 },
    sentActionQueueRef: { current: [] },
    timelapseModeRef: { current: false },
    autoPaintEditActiveRef: { current: false },
    autoPaintSavingRef: { current: false },
    autoPaintEditToolRef: { current: 'paint' },
    autoPaintCaptureSelectModeRef: { current: 'rect' },
    autoPaintSpacePanRef: { current: false },
    autoPaintRectsRef: { current: [] },
    autoPaintSelectedRectIndexRef: { current: null },
    autoPaintRectDragRef: { current: null },
    autoPaintRectTransformRef: { current: null },
    autoPaintCellStrokeRef: { current: null },
    autoPaintHoverHandleRef: { current: null },
    autoPaintPaintColorIdRef: { current: null },
    autoPaintCaptureMaxCellsRef: { current: 100 },
    autoPaintEditEpochRef: { current: 0 },
    updateAutoPaintRects: vi.fn(),
    setAutoPaintSelectedRectIndex: vi.fn(),
    setAutoPaintHoverHandle: vi.fn(),
    cessionEditActiveRef: { current: false },
    cessionEditToolRef: { current: 'rect' },
    cessionSpacePanRef: { current: false },
    cessionPreviewRef: { current: null },
    cessionBusyRef: { current: false },
    cessionTargetFactionIdRef: { current: 0 },
    cessionSelectedKeysRef: { current: new Set<number>() },
    cessionRectDragRef: { current: null },
    cessionCellStrokeRef: { current: null },
    cessionEditEpochRef: { current: 0 },
    syncCessionSelectedKeys: vi.fn(),
    onAutoSelectCessionTargetFaction: vi.fn(),
    multiSelectActiveRef: { current: false },
    multiSelectRunningRef: { current: false },
    multiSelectToolRef: { current: 'rect' },
    multiSelectSpacePanRef: { current: false },
    multiSelectSelectedKeysRef: { current: new Set<number>() },
    multiSelectRectDragRef: { current: null },
    multiSelectCellStrokeRef: { current: null },
    multiSelectEditEpochRef: { current: 0 },
    syncMultiSelectSelectedKeys: vi.fn(),
    factionSpawnPickActiveRef: { current: false },
    readLiveCellForBatch: vi.fn(() => null),
    checkLiveOverseasCoastalAccess: vi.fn(() => false),
    readCellOwnerAndTerrain: vi.fn(() => ({ ownerFactionId: 0, terrain: 1, layers: 0, isCore: false })),
    clearHoverState: vi.fn(),
    setHoverInfo: vi.fn(),
    requestOverlayRedraw: vi.fn(),
    openAuthModal: vi.fn(),
    openFactionModal: vi.fn(),
    setFactionSpawnCell: vi.fn(),
    setPendingJoinFactionId: vi.fn(),
    setPendingWar: vi.fn(),
    setSelectedCell,
    addToast: vi.fn(),
    setEyedropperColor: vi.fn(),
    stateRef: {
      current: {
        boardWidth: 16,
        boardHeight: 16,
        boardLoaded: true,
        user: {
          id: 1,
          username: 'tester',
          faction_id: 2,
          auto_paint_enabled: false,
          permissions: {
            is_leader: false,
            is_vice_leader: false,
            can_declare_war: true,
            can_ceasefire: false,
            can_manage_members: false,
            can_recolor: false,
          },
          incoming_join_requests: [],
          outgoing_join_request_faction_ids: [],
          ap: 50,
          max_ap: 100,
        },
        factions: [],
        diplomacy: { wars: [], truces: [], alliances: [] },
        season: {
          season_id: 1,
          phase: 'active',
          board_width: 16,
          board_height: 16,
          tick_number: 1,
          cost_config: {
            claim_cost: 1,
            reinforce_cost: 1,
            enemy_normal_multiplier: 1,
            enemy_core_multiplier: 2,
            core_distance_threshold: 0,
            core_distance_step: 1,
            core_distance_rate: 0,
          },
          game_rules: { max_layers: 10, encirclement_capture_ticks: 12 },
        },
        actionMode: 0,
        selectedColorId: 1,
        paintColorId: null,
        eyedropperActive: false,
        selectedCell: null,
        confirmTapMode: options.confirmTapMode ?? false,
      } as unknown as UseCanvasInteractionParams['stateRef']['current'],
    },
  };

  return { params, renderer, sendMessage, setSelectedCell };
}

function makePointerEvent(
  type: string,
  overrides: Partial<PointerEvent> = {}
): PointerEvent {
  return {
    type,
    pointerId: 1,
    pointerType: 'mouse',
    button: 0,
    buttons: type === 'pointerup' ? 0 : 1,
    clientX: 40,
    clientY: 40,
    altKey: false,
    ctrlKey: false,
    shiftKey: false,
    currentTarget: null,
    preventDefault: vi.fn(),
    ...overrides,
  } as unknown as PointerEvent;
}

describe('isSamePointerClickCell', () => {
  it('押下セルと解放セルが一致するときのみ true を返す', () => {
    expect(isSamePointerClickCell({ x: 2, y: 3 }, { x: 2, y: 3 })).toBe(true);
    expect(isSamePointerClickCell({ x: 2, y: 3 }, { x: 3, y: 3 })).toBe(false);
    expect(isSamePointerClickCell({ x: 2, y: 3 }, { x: 2, y: 4 })).toBe(false);
    expect(isSamePointerClickCell(null, { x: 2, y: 3 })).toBe(false);
  });
});

describe('useCanvasInteraction', () => {
  const origRaf = options.requestAnimationFrame;
  const origDebounce = options.debounceRendering;

  beforeEach(() => {
    options.requestAnimationFrame = (cb) => cb();
    options.debounceRendering = (cb) => cb();
    vi.stubGlobal('document', { hidden: false, elementFromPoint: () => null });
    vi.stubGlobal('window', {
      requestAnimationFrame: vi.fn(() => 1),
      cancelAnimationFrame: vi.fn(),
      matchMedia: vi.fn(() => ({ matches: false })),
    });
  });

  afterEach(() => {
    options.requestAnimationFrame = origRaf;
    options.debounceRendering = origDebounce;
    vi.unstubAllGlobals();
  });

  it('静止マウスの再投影で旧inspectを無効化し同一セルと押下中は問い合わせない', () => {
    const panOffsetX = { current: 10 };
    const { params, renderer } = makeInteractionParams({ panOffsetX });
    const postMessage = vi.fn();
    const hover = { current: 0 };
    Object.assign(params, { logicWorkerRef: { current: { postMessage } },
      nextInspectReqIdRef: { current: 0 }, hoverInspectReqIdRef: hover });
    let api!: ReturnType<typeof useCanvasInteraction>;
    function Harness() { api = useCanvasInteraction(params); return null; }
    const host = createHost();
    render(<Harness />, host);
    api.handlePointerMove(makePointerEvent('pointermove', { buttons: 0 }));
    const old = hover.current;
    panOffsetX.current = 0;
    renderer.onCssResize!();
    expect(renderer.hoverX).toBe(2);
    expect(hover.current).toBeGreaterThan(old);
    expect(postMessage).toHaveBeenLastCalledWith(expect.objectContaining({ type: 'inspect', x: 2, requestId: hover.current }));
    postMessage.mockClear();
    renderer.onCssResize!();
    api.handlePointerDown(makePointerEvent('pointerdown'));
    panOffsetX.current = 1;
    renderer.onCssResize!();
    expect(postMessage).not.toHaveBeenCalled();
    render(null, host);
  });

  it('確認クリックOFFで pointerdown(A) → カメラパン(ArrowRight相当) → pointerup なら送信0件、カメラ不変なら1件', () => {
    const panOffsetX = { current: 0 };
    const { params, sendMessage } = makeInteractionParams({
      panOffsetX,
      confirmTapMode: false,
    });
    let api!: ReturnType<typeof useCanvasInteraction>;
    function Harness() {
      api = useCanvasInteraction(params);
      return null;
    }
    const host = createHost();
    render(<Harness />, host);

    // 1. pointerdown(A: x=2,y=2) -> カメラ移動でポインター下が B(x=4,y=2) -> pointerup
    api.handlePointerDown(makePointerEvent('pointerdown', { clientX: 40, clientY: 40 }));
    panOffsetX.current = 2;
    api.handlePointerUp(makePointerEvent('pointerup', { clientX: 40, clientY: 40 }));
    expect(sendMessage).not.toHaveBeenCalled();

    // 2. カメラ不変で pointerdown(B) -> pointerup -> 1件送信される
    api.handlePointerDown(makePointerEvent('pointerdown', { clientX: 40, clientY: 40 }));
    api.handlePointerUp(makePointerEvent('pointerup', { clientX: 40, clientY: 40 }));
    expect(sendMessage).toHaveBeenCalledTimes(1);
    expect(sendMessage).toHaveBeenCalledWith(
      expect.objectContaining({ type: 'sendAction', x: 4, y: 2 })
    );
  });

  it('モーダル進入（開いたまま解放・開いて閉じてから解放）と所属切替を跨いだ旧押下は送信0件、通常AP更新のみなら1件送信される', () => {
    const modalRef: { current: string | null } = { current: null };
    const { params, sendMessage } = makeInteractionParams({
      panOffsetX: { current: 0 },
      confirmTapMode: false,
    });
    params.modalRef = modalRef;
    params.boardSyncedRef = { current: false };
    params.boardSyncConnSeqRef = { current: null };
    let api!: ReturnType<typeof useCanvasInteraction>;
    function Harness() {
      api = useCanvasInteraction(params);
      return null;
    }
    const host = createHost();
    render(<Harness />, host);

    for (const connection of [1, 2]) {
      api.handlePointerDown(makePointerEvent('pointerdown', { clientX: 40, clientY: 40 }));
      params.boardSyncedRef.current = true;
      params.boardSyncConnSeqRef.current = connection;
      api.handlePointerUp(makePointerEvent('pointerup', { clientX: 40, clientY: 40 }));
      expect(sendMessage).not.toHaveBeenCalled();
    }
    // 1. 押下 -> モーダル開く -> 開いたまま解放 -> 0件
    api.handlePointerDown(makePointerEvent('pointerdown', { clientX: 40, clientY: 40 }));
    modalRef.current = 'ranking';
    api.cancelAllGestures();
    api.handlePointerUp(makePointerEvent('pointerup', { clientX: 40, clientY: 40 }));
    expect(sendMessage).not.toHaveBeenCalled();

    // 2. 押下 -> モーダル開く -> 閉じる -> 解放 -> 0件
    modalRef.current = null;
    api.handlePointerDown(makePointerEvent('pointerdown', { clientX: 40, clientY: 40 }));
    modalRef.current = 'help';
    api.cancelAllGestures();
    modalRef.current = null;
    api.handlePointerUp(makePointerEvent('pointerup', { clientX: 40, clientY: 40 }));
    expect(sendMessage).not.toHaveBeenCalled();

    // 3. 押下(A: faction_id=2) -> 所属変更(B: faction_id=9) -> 解放 -> 0件
    api.handlePointerDown(makePointerEvent('pointerdown', { clientX: 40, clientY: 40 }));
    params.stateRef.current = {
      ...params.stateRef.current,
      user: params.stateRef.current.user
        ? { ...params.stateRef.current.user, faction_id: 9 }
        : null,
    };
    api.handlePointerUp(makePointerEvent('pointerup', { clientX: 40, clientY: 40 }));
    expect(sendMessage).not.toHaveBeenCalled();

    // 4. 通常の AP 更新のみなら取り消さず 1 件送信される
    api.handlePointerDown(makePointerEvent('pointerdown', { clientX: 40, clientY: 40 }));
    params.stateRef.current = {
      ...params.stateRef.current,
      user: params.stateRef.current.user
        ? { ...params.stateRef.current.user, ap: 42 }
        : null,
    };
    api.handlePointerUp(makePointerEvent('pointerup', { clientX: 40, clientY: 40 }));
    expect(sendMessage).toHaveBeenCalledTimes(1);
    expect(sendMessage).toHaveBeenCalledWith(
      expect.objectContaining({ type: 'sendAction', expectedFactionId: 9 })
    );
  });

  it('制御した rAF でタブ非表示→復帰後に慣性 panBy が 0 回になり、通常フレームでは減衰して移動する', () => {
    let nowMs = 1000;
    const perfSpy = vi.spyOn(performance, 'now').mockImplementation(() => nowMs);
    let nextRafId = 1;
    const rafQueue = new Map<number, FrameRequestCallback>();
    const cancelAnimationFrame = vi.fn((id: number) => {
      rafQueue.delete(id);
    });
    const requestAnimationFrame = vi.fn((cb: FrameRequestCallback) => {
      const id = nextRafId++;
      rafQueue.set(id, cb);
      return id;
    });
    const listeners = new Map<string, Set<() => void>>();
    const doc = {
      hidden: false,
      elementFromPoint: () => null,
      addEventListener: (type: string, cb: () => void) => {
        if (!listeners.has(type)) listeners.set(type, new Set());
        listeners.get(type)!.add(cb);
      },
      removeEventListener: (type: string, cb: () => void) => {
        listeners.get(type)?.delete(cb);
      },
    };
    const emitVisibility = (hidden: boolean) => {
      doc.hidden = hidden;
      for (const cb of listeners.get('visibilitychange') ?? []) cb();
    };
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', {
      requestAnimationFrame,
      cancelAnimationFrame,
      matchMedia: vi.fn(() => ({ matches: false })),
    });

    try {
      const panOffsetX = { current: 0 };
      const { params, renderer } = makeInteractionParams({ panOffsetX });
      const panBySpy = vi.spyOn(renderer, 'panBy');
      let api!: ReturnType<typeof useCanvasInteraction>;
      function Harness() {
        api = useCanvasInteraction(params);
        return null;
      }
      render(<Harness />, createHost());

      const flushOneRaf = (ts: number) => {
        const entry = Array.from(rafQueue.entries())[0];
        expect(entry).toBeDefined();
        rafQueue.delete(entry[0]);
        entry[1](ts);
      };

      // 1. 通常タッチドラッグ解放 → 慣性 rAF 開始 → visibilitychange(hidden) で予約解除 → 復帰後も panBy は増えない
      nowMs = 1000;
      api.handlePointerDown(makePointerEvent('pointerdown', { pointerType: 'touch', clientX: 100, clientY: 100 }));
      nowMs = 1016;
      api.handlePointerMove(makePointerEvent('pointermove', { pointerType: 'touch', clientX: 160, clientY: 100 }));
      nowMs = 1032;
      api.handlePointerMove(makePointerEvent('pointermove', { pointerType: 'touch', clientX: 220, clientY: 100 }));
      panBySpy.mockClear();
      api.handlePointerUp(makePointerEvent('pointerup', { pointerType: 'touch', clientX: 220, clientY: 100 }));
      expect(rafQueue.size).toBe(1);

      emitVisibility(true);
      expect(cancelAnimationFrame).toHaveBeenCalledTimes(1);
      expect(rafQueue.size).toBe(0);

      emitVisibility(false);
      expect(rafQueue.size).toBe(0);
      expect(panBySpy).toHaveBeenCalledTimes(0);

      // 2. visibilitychange なしで長いフレーム中断 (+3000ms) が来ても panBy=0 で終了する
      nowMs = 2000;
      api.handlePointerDown(makePointerEvent('pointerdown', { pointerType: 'touch', clientX: 100, clientY: 100 }));
      nowMs = 2016;
      api.handlePointerMove(makePointerEvent('pointermove', { pointerType: 'touch', clientX: 160, clientY: 100 }));
      nowMs = 2032;
      api.handlePointerMove(makePointerEvent('pointermove', { pointerType: 'touch', clientX: 220, clientY: 100 }));
      panBySpy.mockClear();
      api.handlePointerUp(makePointerEvent('pointerup', { pointerType: 'touch', clientX: 220, clientY: 100 }));
      expect(rafQueue.size).toBe(1);

      flushOneRaf(5032);
      expect(panBySpy).toHaveBeenCalledTimes(0);
      expect(rafQueue.size).toBe(0);

      // 3. 通常フレーム (16ms) では慣性が減衰しながら panBy が呼ばれる
      nowMs = 6000;
      api.handlePointerDown(makePointerEvent('pointerdown', { pointerType: 'touch', clientX: 100, clientY: 100 }));
      nowMs = 6016;
      api.handlePointerMove(makePointerEvent('pointermove', { pointerType: 'touch', clientX: 160, clientY: 100 }));
      nowMs = 6032;
      api.handlePointerMove(makePointerEvent('pointermove', { pointerType: 'touch', clientX: 220, clientY: 100 }));
      panBySpy.mockClear();
      api.handlePointerUp(makePointerEvent('pointerup', { pointerType: 'touch', clientX: 220, clientY: 100 }));

      flushOneRaf(6048);
      flushOneRaf(6064);
      expect(panBySpy).toHaveBeenCalledTimes(2);
      const dx1 = Math.abs(panBySpy.mock.calls[0][0]);
      const dx2 = Math.abs(panBySpy.mock.calls[1][0]);
      expect(dx1).toBeGreaterThan(0);
      expect(dx2).toBeLessThan(dx1);
    } finally {
      perfSpy.mockRestore();
    }
  });
});
