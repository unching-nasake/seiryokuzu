import { h, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeDocument, FakeHTMLElement } from '../testFakeDom';
import { STATUS_OK, STATUS_WAR_CONFIRM } from '../../shared/protocol';
import { createNetWorkerMessageHandler, type NetWorkerHandlerDeps } from './gameWorkers/netWorkerHandler';
import {
  type PointerClickIntentDeps,
  resolvePointerClickIntent,
  shouldExecutePointerClick,
  shouldStopPanInertiaOnPointerCancel,
  useCanvasInteraction,
  type UseCanvasInteractionParams,
} from './useCanvasInteraction';

function createIntentDeps(overrides: Partial<{
  actionMode: 0 | 1 | 2;
  eyedropperActive: boolean;
  canRecolor: boolean;
  timelapseMode: boolean;
  autoPaintEditActive: boolean;
  autoPaintSaving: boolean;
  autoPaintEditTool: 'cell' | 'rect' | 'capture' | 'eyedropper' | 'erase' | 'pan';
  autoPaintCaptureSelectMode: 'rect' | 'cluster';
  autoPaintSpacePan: boolean;
  cessionEditActive: boolean;
  cessionEditTool: 'cluster' | 'rect' | 'cell' | 'erase' | 'pan';
  cessionSpacePan: boolean;
  cessionPreview: boolean;
  multiSelectActive: boolean;
  multiSelectRunning: boolean;
  multiSelectTool: 'cell' | 'cluster' | 'rect' | 'rect-remove' | 'pan';
  multiSelectSpacePan: boolean;
  factionSpawnPickActive: boolean;
}> = {}): PointerClickIntentDeps {
  return {
    stateRef: {
      current: {
        boardWidth: 100,
        boardHeight: 100,
        boardLoaded: true,
        user: {
          id: 1,
          username: 'tester',
          faction_id: 1,
          ap: 10,
          max_ap: 100,
          is_admin: false,
          permissions: {
            can_recolor: overrides.canRecolor ?? true,
            can_manage_diplomacy: false,
            can_manage_members: false,
            can_manage_roles: false,
            can_manage_autopaint: false,
            can_edit_faction: false,
          },
        } as unknown as PointerClickIntentDeps['stateRef']['current']['user'],
        factions: [],
        diplomacy: { wars: [], alliances: [] } as unknown as PointerClickIntentDeps['stateRef']['current']['diplomacy'],
        season: { season_id: 1, phase: 'active' } as PointerClickIntentDeps['stateRef']['current']['season'],
        actionMode: overrides.actionMode ?? 0,
        selectedColorId: 1,
        paintColorId: null,
        eyedropperActive: overrides.eyedropperActive ?? false,
        selectedCell: null,
        confirmTapMode: false,
      },
    },
    timelapseModeRef: { current: overrides.timelapseMode ?? false },
    autoPaintEditActiveRef: { current: overrides.autoPaintEditActive ?? false },
    autoPaintSavingRef: { current: overrides.autoPaintSaving ?? false },
    autoPaintEditToolRef: { current: overrides.autoPaintEditTool ?? 'rect' },
    autoPaintCaptureSelectModeRef: { current: overrides.autoPaintCaptureSelectMode ?? 'rect' },
    autoPaintSpacePanRef: { current: overrides.autoPaintSpacePan ?? false },
    cessionEditActiveRef: { current: overrides.cessionEditActive ?? false },
    cessionEditToolRef: { current: overrides.cessionEditTool ?? 'cluster' },
    cessionSpacePanRef: { current: overrides.cessionSpacePan ?? false },
    cessionPreviewRef: { current: overrides.cessionPreview ? ({} as never) : null },
    multiSelectActiveRef: { current: overrides.multiSelectActive ?? false },
    multiSelectRunningRef: { current: overrides.multiSelectRunning ?? false },
    multiSelectToolRef: { current: overrides.multiSelectTool ?? 'cell' },
    multiSelectSpacePanRef: { current: overrides.multiSelectSpacePan ?? false },
    factionSpawnPickActiveRef: { current: overrides.factionSpawnPickActive ?? false },
  };
}

describe('shouldStopPanInertiaOnPointerCancel', () => {
  it('pointerup 後に届く未追跡ポインタの lostpointercapture では慣性を止めない', () => {
    expect(shouldStopPanInertiaOnPointerCancel(false, 'lostpointercapture')).toBe(false);
  });

  it('追跡中ポインタの lostpointercapture では慣性を止める', () => {
    expect(shouldStopPanInertiaOnPointerCancel(true, 'lostpointercapture')).toBe(true);
  });

  it('pointercancel では追跡状態にかかわらず慣性を止める', () => {
    expect(shouldStopPanInertiaOnPointerCancel(false, 'pointercancel')).toBe(true);
    expect(shouldStopPanInertiaOnPointerCancel(true, 'pointercancel')).toBe(true);
  });
});

describe('resolvePointerClickIntent / shouldExecutePointerClick', () => {
  it('塊選択中に押下し、解放前に複数選択を終了したら通常塗りに化けず破棄される', () => {
    const deps = createIntentDeps({ multiSelectActive: true, multiSelectTool: 'cluster' });
    const pressIntent = resolvePointerClickIntent(deps, false);
    expect(pressIntent).toBe('multiSelect-cluster');

    deps.multiSelectActiveRef.current = false;
    const releaseIntent = resolvePointerClickIntent(deps, false);
    expect(releaseIntent).toBe('normal-paint-immediate');
    expect(shouldExecutePointerClick(pressIntent, releaseIntent)).toBe(false);
  });

  it('一時パン（Space）押下中に開始し、解放前にSpaceを先に離してもクリック実行されない', () => {
    // 複数選択の塊ツール + Space一時パン
    const msDeps = createIntentDeps({
      multiSelectActive: true,
      multiSelectTool: 'cluster',
      multiSelectSpacePan: true,
    });
    const msPress = resolvePointerClickIntent(msDeps, false);
    expect(msPress).toBe('pan');
    msDeps.multiSelectSpacePanRef.current = false;
    expect(shouldExecutePointerClick(msPress, resolvePointerClickIntent(msDeps, false))).toBe(false);

    // 割譲編集の塊ツール + Space一時パン
    const cesDeps = createIntentDeps({
      cessionEditActive: true,
      cessionEditTool: 'cluster',
      cessionSpacePan: true,
    });
    const cesPress = resolvePointerClickIntent(cesDeps, false);
    expect(cesPress).toBe('pan');
    cesDeps.cessionSpacePanRef.current = false;
    expect(shouldExecutePointerClick(cesPress, resolvePointerClickIntent(cesDeps, false))).toBe(false);

    // 自動塗り塊キャプチャ + Space一時パン
    const apDeps = createIntentDeps({
      autoPaintEditActive: true,
      autoPaintEditTool: 'capture',
      autoPaintCaptureSelectMode: 'cluster',
      autoPaintSpacePan: true,
    });
    const apPress = resolvePointerClickIntent(apDeps, false);
    expect(apPress).toBe('pan');
    apDeps.autoPaintSpacePanRef.current = false;
    expect(shouldExecutePointerClick(apPress, resolvePointerClickIntent(apDeps, false))).toBe(false);
  });

  it('押下後に通常塗りから色変更・スポイト・確認クリック設定へ切り替えた場合もクリックを破棄する', () => {
    const deps = createIntentDeps({ actionMode: 0 });
    const pressIntent = resolvePointerClickIntent(deps, false);
    expect(pressIntent).toBe('normal-paint-immediate');

    deps.stateRef.current.actionMode = 1;
    expect(shouldExecutePointerClick(pressIntent, resolvePointerClickIntent(deps, false))).toBe(false);

    deps.stateRef.current.actionMode = 0;
    deps.stateRef.current.eyedropperActive = true;
    expect(shouldExecutePointerClick(pressIntent, resolvePointerClickIntent(deps, false))).toBe(false);

    // 確認クリックONで押下 → Cキー等でOFFにして解放 → 即実行に化けず破棄される
    deps.stateRef.current.eyedropperActive = false;
    deps.stateRef.current.confirmTapMode = true;
    const confirmPress = resolvePointerClickIntent(deps, false);
    expect(confirmPress).toBe('normal-paint-confirm');
    deps.stateRef.current.confirmTapMode = false;
    expect(shouldExecutePointerClick(confirmPress, resolvePointerClickIntent(deps, false))).toBe(false);
  });

  it('押下から解放までモードが変わらない通常クリック・塊選択クリックは実行を許可する', () => {
    const normalDeps = createIntentDeps({ actionMode: 0 });
    const normalPress = resolvePointerClickIntent(normalDeps, false);
    expect(shouldExecutePointerClick(normalPress, resolvePointerClickIntent(normalDeps, false))).toBe(true);

    const clusterDeps = createIntentDeps({ multiSelectActive: true, multiSelectTool: 'cluster' });
    const clusterPress = resolvePointerClickIntent(clusterDeps, false);
    expect(shouldExecutePointerClick(clusterPress, resolvePointerClickIntent(clusterDeps, false))).toBe(true);
  });

  it('再着色(actionMode=1)と開発(actionMode=2)の押下目的を区別し、確認あり/なし双方で切替後の確定を拒否する', () => {
    for (const confirmTapMode of [false, true]) {
      const deps = createIntentDeps({ actionMode: 2 });
      deps.stateRef.current.confirmTapMode = confirmTapMode;
      const devPress = resolvePointerClickIntent(deps, false);
      expect(devPress).toBe(confirmTapMode ? 'normal-develop-confirm' : 'normal-develop-immediate');

      // 同じ開発モードなら許可
      expect(shouldExecutePointerClick(devPress, resolvePointerClickIntent(deps, false))).toBe(true);

      // 開発押下 -> M 2回相当で再着色(1)へ切替 -> 解放は拒否
      deps.stateRef.current.actionMode = 0;
      deps.stateRef.current.actionMode = 1;
      const recolorIntent = resolvePointerClickIntent(deps, false);
      expect(recolorIntent).toBe(confirmTapMode ? 'normal-recolor-confirm' : 'normal-recolor-immediate');
      expect(shouldExecutePointerClick(devPress, recolorIntent)).toBe(false);

      // 逆方向: 再着色押下 -> 開発(2)へ切替 -> 解放は拒否
      deps.stateRef.current.actionMode = 2;
      expect(shouldExecutePointerClick(recolorIntent, resolvePointerClickIntent(deps, false))).toBe(false);
    }
  });

  it('開発モード(actionMode=2)では eyedropperActive が残っていてもスポイト目的にしない', () => {
    for (const canRecolor of [false, true]) {
      const devDeps = createIntentDeps({ actionMode: 2, eyedropperActive: true, canRecolor });
      expect(resolvePointerClickIntent(devDeps, false)).toBe('normal-develop-immediate');
      devDeps.multiSelectActiveRef.current = true;
      devDeps.multiSelectToolRef.current = 'cluster';
      expect(resolvePointerClickIntent(devDeps, false)).toBe('multiSelect-cluster');
    }

    const paintWithPerm = createIntentDeps({ actionMode: 0, eyedropperActive: true, canRecolor: true });
    expect(resolvePointerClickIntent(paintWithPerm, false)).toBe('normal-eyedropper');
    const recolorNoPerm = createIntentDeps({ actionMode: 1, eyedropperActive: true, canRecolor: false });
    expect(resolvePointerClickIntent(recolorNoPerm, false)).toBe('normal-eyedropper');
  });
});

describe('useCanvasInteraction 描画喪失ガード', () => {
  let doc: FakeDocument;
  let container: FakeHTMLElement;

  beforeEach(() => {
    doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', {
      cancelAnimationFrame: vi.fn(),
      requestAnimationFrame: vi.fn(() => 1),
    });
    container = doc.createElement('div');
    doc.body.appendChild(container);
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    vi.unstubAllGlobals();
  });

  it('押下後に描画喪失すると既存ジェスチャーが失効し pointerup で塗りが送信されない', () => {
    const postMessage = vi.fn();
    const glContextStatusRef: { current: 'ok' | 'lost' | 'failed' } = { current: 'ok' };
    const intentDeps = createIntentDeps({ actionMode: 0 });
    const params = {
      ...intentDeps,
      glContextStatusRef,
      user: intentDeps.stateRef.current.user,
      factions: [],
      diplomacy: intentDeps.stateRef.current.diplomacy,
      season: {
        season_id: 1,
        phase: 'active',
        cost_config: {},
        game_rules: { max_layers: 10 },
      },
      actionMode: 0,
      selectedColorId: 1,
      selectedCell: null,
      pinnedFactionId: 0,
      pendingWar: null,
      canvasRef: { current: null },
      rendererRef: {
        current: {
          screenToBoard: () => ({ x: 5, y: 6 }),
          panBy: vi.fn(),
          zoomAt: vi.fn(),
          camera: { cx: 0, cy: 0, zoom: 10 },
        },
      },
      buffersRef: { current: null },
      logicWorkerRef: { current: null },
      netWorkerRef: { current: { postMessage } },
      nextActionIdRef: { current: 0 },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      hoverInfoRef: { current: null },
      selectedInfoRef: { current: null },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      pendingWarInspectReqIdRef: { current: 0 },
      pendingWarRef: { current: null },
      refreshHoverFromLastMouseRef: { current: vi.fn() },
      refreshActiveInspectRef: { current: vi.fn() },
      autoPaintDraftRef: { current: null },
      autoPaintBrushColorRef: { current: null },
      autoPaintCaptureColorModeRef: { current: 'exact' },
      autoPaintCaptureMergeModeRef: { current: 'replace' },
      autoPaintSelectedRectIndexRef: { current: null },
      autoPaintRectDragRef: { current: null },
      autoPaintRectTransformRef: { current: null },
      autoPaintCellStrokeRef: { current: null },
      autoPaintUndoStackRef: { current: [] },
      autoPaintRedoStackRef: { current: [] },
      setAutoPaintSelectedRectIndex: vi.fn(),
      setAutoPaintHoverHandle: vi.fn(),
      syncAutoPaintHistoryCounts: vi.fn(),
      commitAutoPaintTargetsChange: vi.fn(),
      hitTestSelectedAutoPaintRectHandle: vi.fn(() => null),
      computeTransformedAutoPaintRect: vi.fn(),
      applyAutoPaintCellStrokeBatch: vi.fn(),
      finishAutoPaintCellStroke: vi.fn(),
      pickAutoPaintBrushAt: vi.fn(),
      applyAutoPaintEraseAt: vi.fn(),
      cessionEditDirectionRef: { current: 'offer' },
      cessionTargetFactionIdRef: { current: 0 },
      requestAdjacentFactionIdSetRef: { current: new Set<number>() },
      cessionSelectedKeysRef: { current: new Set<number>() },
      cessionRectDragRef: { current: null },
      cessionCellStrokeRef: { current: null },
      readRawCellsSnapshot: vi.fn(() => ({ ok: false })),
      syncCessionSelectedKeys: vi.fn(),
      onAutoSelectRequestSourceFaction: vi.fn(),
      multiSelectCellsRef: { current: new Map() },
      multiSelectRectDragRef: { current: null },
      multiSelectCellStrokeRef: { current: null },
      setMultiSelectCells: vi.fn(),
      addMultiSelectCells: vi.fn(() => 0),
      removeMultiSelectCells: vi.fn(() => 0),
      readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 1, hasOldCore: false }),
      readLiveCellForBatch: () => ({ terrain: 1, factionId: 1, colorId: 1, layers: 1, adjacent: true }),
      checkLiveOverseasCoastalAccess: () => true,
      pickColorAt: vi.fn(),
      notifyInspectListeners: vi.fn(),
      clearHoverState: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      setFactionSpawnPickActive: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPendingWar: vi.fn(),
      setSelectedCell: vi.fn(),
      setPinnedFactionId: vi.fn(),
      addToast: vi.fn(),
    } as unknown as UseCanvasInteractionParams;

    let api!: ReturnType<typeof useCanvasInteraction>;
    function Harness() {
      api = useCanvasInteraction(params);
      return null;
    }
    render(h(Harness, null), container as unknown as Element);

    const mkPointerEvent = (type: string) =>
      ({
        type,
        pointerId: 1,
        pointerType: 'mouse',
        button: 0,
        buttons: 1,
        clientX: 100,
        clientY: 100,
        currentTarget: null,
        preventDefault: vi.fn(),
      }) as unknown as PointerEvent;

    // 1. 押下中に描画喪失 → 既存ジェスチャー失効 → pointerup で送信されない
    api.handlePointerDown(mkPointerEvent('pointerdown'));
    glContextStatusRef.current = 'lost';
    api.cancelAllGestures();
    api.handlePointerUp(mkPointerEvent('pointerup'));
    expect(postMessage).not.toHaveBeenCalled();

    // 2. 描画復旧後の通常クリックは正常に送信される
    glContextStatusRef.current = 'ok';
    api.handlePointerDown(mkPointerEvent('pointerdown'));
    api.handlePointerUp(mkPointerEvent('pointerup'));
    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(postMessage.mock.calls[0][0]).toMatchObject({ type: 'sendAction', x: 5, y: 6 });
  });

  it('通常クリックの実送信経路で描画世代が付与され、喪失前の遅延 WAR_CONFIRM は復旧後に復活しない', () => {
    const postMessage = vi.fn();
    const glContextStatusRef: { current: 'ok' | 'lost' | 'failed' } = { current: 'ok' };
    const glContextLossSeqRef = { current: 1 };
    const sentActionQueueRef = { current: [] as Array<Record<string, unknown>> };
    const setPendingWar = vi.fn();
    const syncUserAp = vi.fn();
    const onActionApplied = vi.fn();
    const intentDeps = createIntentDeps({ actionMode: 0 });
    const params = {
      ...intentDeps,
      glContextStatusRef,
      glContextLossSeqRef,
      user: intentDeps.stateRef.current.user,
      factions: [],
      diplomacy: intentDeps.stateRef.current.diplomacy,
      season: {
        season_id: 1,
        phase: 'active',
        cost_config: {},
        game_rules: { max_layers: 10 },
      },
      actionMode: 0,
      selectedColorId: 1,
      selectedCell: null,
      pinnedFactionId: 0,
      pendingWar: null,
      canvasRef: { current: null },
      rendererRef: {
        current: {
          screenToBoard: () => ({ x: 5, y: 6 }),
          panBy: vi.fn(),
          zoomAt: vi.fn(),
          camera: { cx: 0, cy: 0, zoom: 10 },
        },
      },
      buffersRef: { current: null },
      logicWorkerRef: { current: null },
      netWorkerRef: { current: { postMessage } },
      nextActionIdRef: { current: 0 },
      wsGenRef: { current: 1 },
      sentActionQueueRef,
      hoverInfoRef: { current: null },
      selectedInfoRef: { current: null },
      multiSelectRectDragRef: { current: null },
      multiSelectCellStrokeRef: { current: null },
      multiSelectCellsRef: { current: new Map() },
      cessionRectDragRef: { current: null },
      cessionCellStrokeRef: { current: null },
      cessionSelectedKeysRef: { current: new Set() },
      cessionPreviewRef: { current: null },
      autoPaintRectDragRef: { current: null },
      autoPaintRectTransformRef: { current: null },
      autoPaintCellStrokeRef: { current: null },
      autoPaintDraftRef: { current: null },
      autoPaintSelectedRectIndexRef: { current: null },
      autoPaintEditToolRef: { current: 'rect' },
      autoPaintSpacePanRef: { current: false },
      autoPaintSavingRef: { current: false },
      autoPaintBrushColorRef: { current: null },
      autoPaintCaptureSelectModeRef: { current: 'rect' },
      autoPaintCaptureColorModeRef: { current: 'faction' },
      autoPaintCaptureMergeModeRef: { current: 'merge' },
      readLiveCellForBatch: () => ({ terrain: 1, factionId: 0, colorId: 0, layers: 0, adjacent: true }),
      checkLiveOverseasCoastalAccess: () => false,
      readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 0, hasOldCore: false }),
      clearHoverState: vi.fn(),
      notifyInspectListeners: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      setSelectedCell: vi.fn(),
      setEyedropperActive: vi.fn(),
      setSelectedColorId: vi.fn(),
      setPaintColorId: vi.fn(),
      setPendingWar,
      setPendingJoinFactionId: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      addToast: vi.fn(),
      addMultiSelectCells: vi.fn(() => ({ added: 0, hitLimit: false })),
      removeMultiSelectCells: vi.fn(() => 0),
      setMultiSelectCells: vi.fn(),
      syncCessionSelectedKeys: vi.fn(),
      onAutoSelectRequestSourceFaction: vi.fn(),
      setAutoPaintSelectedRectIndex: vi.fn(),
      setAutoPaintHoverHandle: vi.fn(),
      setAutoPaintBrushColor: vi.fn(),
      setAutoPaintEditTool: vi.fn(),
      commitAutoPaintTargetsChange: vi.fn(),
      applyAutoPaintCellStrokeBatch: vi.fn(() => ({ changed: false, hitLimit: false })),
      applyAutoPaintEraseAt: vi.fn(() => ({ changed: false, erasedKind: null })),
      finishAutoPaintCellStroke: vi.fn(),
      syncAutoPaintHistoryCounts: vi.fn(),
      autoPaintUndoStackRef: { current: [] },
      autoPaintRedoStackRef: { current: [] },
      multiSelectSpacePanRef: { current: false },
      cessionSpacePanRef: { current: false },
      cessionEditDirectionRef: { current: 'offer' },
      cessionTargetFactionIdRef: { current: 0 },
      requestAdjacentFactionIdSetRef: { current: new Set() },
      cessionEditToolRef: { current: 'cell' },
      multiSelectToolRef: { current: 'cell' },
      readRawCellsSnapshot: () => ({ ok: false }),
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      refreshHoverFromLastMouseRef: { current: vi.fn() },
      refreshActiveInspectRef: { current: vi.fn() },
    } as unknown as UseCanvasInteractionParams;

    let api!: ReturnType<typeof useCanvasInteraction>;
    function Harness() {
      api = useCanvasInteraction(params);
      return null;
    }
    render(h(Harness, null), container as unknown as Element);

    const clickBoard = () => {
      const ev = (type: string) =>
        ({
          type,
          pointerId: 1,
          pointerType: 'mouse',
          button: 0,
          buttons: 1,
          clientX: 100,
          clientY: 100,
          currentTarget: null,
          preventDefault: vi.fn(),
        }) as unknown as PointerEvent;
      api.handlePointerDown(ev('pointerdown'));
      api.handlePointerUp(ev('pointerup'));
    };

    // 1. 描画世代 1 で通常クリックを2回送信（実送信経路で glLossSeq: 1 が積まれる）
    clickBoard();
    clickBoard();
    expect(sentActionQueueRef.current).toHaveLength(2);
    expect(sentActionQueueRef.current[0]).toMatchObject({ x: 5, y: 6, glLossSeq: 1 });
    expect(sentActionQueueRef.current[1]).toMatchObject({ x: 5, y: 6, glLossSeq: 1 });

    // 2. 描画喪失 → 復旧（描画世代 1 → 2）
    glContextStatusRef.current = 'lost';
    glContextLossSeqRef.current = 2;
    glContextStatusRef.current = 'ok';

    const netHandler = createNetWorkerMessageHandler(
      {
        params: {
          buffersRef: { current: null },
          wsGenRef: { current: 1 },
          glContextStatusRef,
          glContextLossSeqRef,
          sentActionQueueRef,
          batchActionWaitersRef: { current: new Map() },
          stateRef: {
            current: {
              user: { id: 1, faction_id: 1, ap: 50 },
              factions: [{ id: 1, color_id: 1 }],
              actionMode: 0,
              selectedColorId: 1,
            },
          },
          hoverInfoRef: { current: null },
          setPendingWar,
          syncUserAp,
          fxListRef: { current: [] },
          recordRecentColor: vi.fn(),
          scheduleListFactions: vi.fn(),
          onActionApplied,
          modalRef: { current: null },
          setLogsLiveSignal: vi.fn(),
        },
        renderer: { requestRender: vi.fn() },
      } as unknown as NetWorkerHandlerDeps,
      vi.fn()
    );

    // 3. 1件目の遅延 WAR_CONFIRM（旧世代 1）→ 確認を開かず AP 同期＋FIFO 消費のみ
    netHandler({
      data: { type: 'actionResult', wsGen: 1, status: STATUS_WAR_CONFIRM, ap: 49, targetFaction: 7, costAp: 3 },
    } as MessageEvent);
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(syncUserAp).toHaveBeenCalledWith(49);
    expect(sentActionQueueRef.current).toHaveLength(1);

    // 4. 2件目の遅延 STATUS_OK（旧世代 1）→ 確定済み成功応答は通常どおり反映
    netHandler({
      data: { type: 'actionResult', wsGen: 1, status: STATUS_OK, ap: 48, costAp: 1 },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(48);
    expect(onActionApplied).toHaveBeenCalledTimes(1);
    expect(sentActionQueueRef.current).toHaveLength(0);

    // 5. 復旧後の新規通常クリック（世代 2）は WAR_CONFIRM で通常どおり確認を開く
    clickBoard();
    expect(sentActionQueueRef.current[0]).toMatchObject({ glLossSeq: 2 });
    netHandler({
      data: { type: 'actionResult', wsGen: 1, status: STATUS_WAR_CONFIRM, ap: 48, targetFaction: 9, costAp: 4 },
    } as MessageEvent);
    expect(setPendingWar).toHaveBeenCalledTimes(1);
    expect(setPendingWar).toHaveBeenCalledWith(expect.objectContaining({ x: 5, y: 6, targetFactionId: 9, costAp: 4 }));
  });
});
