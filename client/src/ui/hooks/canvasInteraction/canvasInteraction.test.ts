import { computeInspectConditionKey } from './useCanvasInspect';
import { describe, expect, it, vi } from 'vitest';
import {
  AutoPaintRect,
  CELL_BYTES,
  DiplomacyState,
  FactionSummary,
  HoverInfo,
  SeasonStatus,
  UserProfile,
} from '../../../shared/protocol';
import { resolveTransformedAutoPaintRectCommit } from './autoPaintPointer';
import { buildCessionHud } from '../../editorHud';
import { createBoardBuffers } from '../../../shared/sab';
import {
  findMajorityAdjacentFactionKeysInRect,
  handleCessionPointerDown,
  handleCessionPointerMove,
  handleCessionPointerUp,
  interruptCessionForPinch,
  type CessionPointerDeps,
} from './cessionPointer';
import {
  resolveMultiSelectCellStrokeMode,
  shouldRollbackMultiSelectStrokeOnPinch,
} from './multiSelectPointer';
import {
  computeHudClearanceShift,
  handleNormalBoardClick,
  executeSingleCellAction,
  ExecuteSingleCellActionDeps,
  resolveWireAction,
} from './singleCellAction';
import { inspectContexts } from '../gameWorkers/inspectSync';
import { postInspect, CanvasInspectStateSnapshot } from './useCanvasInspect';

function makeUser(overrides: Partial<UserProfile> = {}): UserProfile {
  return {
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
      can_recolor: true,
    },
    incoming_join_requests: [],
    outgoing_join_request_faction_ids: [],
    ap: 50,
    max_ap: 100,
    ...overrides,
  } as UserProfile;
}

function makeSeason(overrides: Partial<SeasonStatus> = {}): SeasonStatus {
  return {
    season_id: 1,
    phase: 'active',
    board_width: 16, board_height: 16,
    tick_number: 100,
    cost_config: {
      claim_cost: 1,
      reinforce_cost: 1,
      enemy_normal_multiplier: 1,
      enemy_core_multiplier: 2,
      core_distance_threshold: 0,
      core_distance_step: 1,
      core_distance_rate: 0,
    },
    game_rules: {
      max_layers: 10,
      encirclement_capture_ticks: 12,
    },
    ...overrides,
  } as SeasonStatus;
}

function makeFaction(id: number, protectionRemainingTicks = 0): FactionSummary {
  return {
    id,
    name: `F${id}`,
    color_id: id,
    member_count: 1,
    territory_count: 10,
    core_count: 1,
    protection_remaining_ticks: protectionRemainingTicks,
  } as FactionSummary;
}

describe('postInspect', () => {
  it('期限切れ停戦と自勢力保護を除外し、pendingWar時はmode=0を強制する', () => {
    const diplomacy: DiplomacyState = {
      wars: [
        { faction_a: 2, faction_b: 5, attacker_faction_id: 5, defender_faction_id: 2 },
        { faction_a: 3, faction_b: 4, attacker_faction_id: 3, defender_faction_id: 4 },
      ],
      truces: [
        { faction_a: 2, faction_b: 6, remaining_ticks: 0 },
        { faction_a: 7, faction_b: 2, remaining_ticks: 15 },
        { faction_a: 3, faction_b: 4, remaining_ticks: 20 },
      ],
      alliances: [],
    } as unknown as DiplomacyState;

    const snap: CanvasInspectStateSnapshot = {
      boardWidth: 16, boardHeight: 16,
      user: makeUser({ faction_id: 2 }),
      factions: [makeFaction(2, 30), makeFaction(5, 0), makeFaction(8, 12)],
      diplomacy,
      season: makeSeason(),
      actionMode: 1,
      selectedColorId: 9,
      selectedCell: null,
    };

    const postMessage = vi.fn();
    const worker = { postMessage } as unknown as Worker;
    postInspect(worker, snap, 3, 4, 'hover', 42);
    const hoverPayload = postMessage.mock.calls[0][0].context;
    expect(postMessage.mock.calls[1][0].mode).toBe(1);
    expect(hoverPayload.warFactionIds).toEqual([5]);
    expect(hoverPayload.truceFactions).toEqual([{ factionId: 7, remainingTicks: 15 }]);
    expect(hoverPayload.protectedFactions).toEqual([{ factionId: 8, remainingTicks: 12 }]);
    expect(hoverPayload.allWarPairs).toEqual([
      [2, 5],
      [3, 4],
    ]);

    postInspect(worker, snap, 3, 4, 'pendingWar', 43);
    const pendingWarPayload = postMessage.mock.calls[2][0];
    expect(pendingWarPayload.mode).toBe(0);
    expect(pendingWarPayload.slot).toBe('pendingWar');
    expect(pendingWarPayload.requestId).toBe(43);
    const wars = vi.spyOn(diplomacy.wars, 'map');
    for (let i = 0; i < 100; i++) {
      postInspect(worker, snap, i % 16, i >> 4, i % 2 ? 'hover' : 'selected', 44 + i);
    }
    expect(wars).not.toHaveBeenCalled();
    wars.mockRestore();
    const contexts = () => postMessage.mock.calls.filter(([m]) => m.type === 'setInspectContext');
    expect(contexts()).toHaveLength(1);
    for (const [msg] of postMessage.mock.calls.slice(1)) {
      expect(msg.revision).toBe(42);
      expect(msg).not.toHaveProperty('allWarPairs');
      expect(msg).not.toHaveProperty('protectedFactions');
      expect(msg).not.toHaveProperty('truceFactions');
      expect(msg).not.toHaveProperty('support');
    }
    snap.diplomacy = { ...diplomacy, wars: [] };
    postInspect(worker, snap, 1, 1, 'selected', 144);
    expect(contexts()[1][0].context.warFactionIds).toEqual([]);
    snap.user = makeUser({ faction_id: 2, id: 88 });
    postInspect(worker, snap, 1, 1, 'hover', 145);
    snap.user.permissions.can_declare_war = !snap.user.permissions.can_declare_war;
    postInspect(worker, snap, 1, 1, 'pendingWar', 146);
    snap.factions = [];
    postInspect(worker, snap, 1, 1, 'hover', 147);
    expect(contexts()[4][0].context.protectedFactions).toEqual([]);
    inspectContexts.delete(worker);
    postInspect(worker, snap, 1, 1, 'hover', 148);
    postInspect({ postMessage } as unknown as Worker, snap, 1, 1, 'hover', 149);
    expect(contexts().map(([msg]) => msg.revision)).toEqual([42, 144, 145, 146, 147, 148, 149]);
  });
});

describe('resolveWireAction', () => {
  it('塗り・色変更・色指定付き塗りを権限に応じて解決する', () => {
    expect(resolveWireAction(0, true, 5, null)).toEqual({ wireMode: 0, wireColorId: 0 });
    expect(resolveWireAction(0, true, 5, 12)).toEqual({ wireMode: 2, wireColorId: 12 });
    expect(resolveWireAction(0, false, 5, 12)).toEqual({ wireMode: 0, wireColorId: 0 });
    expect(resolveWireAction(1, true, 7, 12)).toEqual({ wireMode: 1, wireColorId: 7 });
  });
});

describe('computeHudClearanceShift', () => {
  it('HUD と重ならない場合は 0、重なる場合は topBar 余白内に収まる最小シフト量を返す', () => {
    // 重なりなし
    expect(
      computeHudClearanceShift({
        canvasTop: 0,
        canvasHeight: 600,
        cameraCy: 10,
        cameraZoom: 20,
        targetCellY: 5,
        hudTop: 500,
        topBarBottom: 50,
      })
    ).toBe(0);

    // cellCenterY = 300 + (15.5 - 10) * 20 = 410, cellBottomY = 420
    // overlap = 420 - (400 - 24) = 44, safeTop = 74, maxShift = 336 -> shift = 44
    expect(
      computeHudClearanceShift({
        canvasTop: 0,
        canvasHeight: 600,
        cameraCy: 10,
        cameraZoom: 20,
        targetCellY: 15,
        hudTop: 400,
        topBarBottom: 50,
      })
    ).toBe(44);

    // topBar に近くて maxShift が小さい場合は maxShift でクランプ
    expect(
      computeHudClearanceShift({
        canvasTop: 0,
        canvasHeight: 600,
        cameraCy: 10,
        cameraZoom: 20,
        targetCellY: 1,
        hudTop: 150,
        topBarBottom: 100,
      })
    ).toBe(6);

    // シフト量が 2px 以下なら無視（0）
    expect(
      computeHudClearanceShift({
        canvasTop: 0,
        canvasHeight: 600,
        cameraCy: 10,
        cameraZoom: 20,
        targetCellY: 10,
        hudTop: 342,
        topBarBottom: 50,
      })
    ).toBe(0);
  });

  it('タッチ選択の遅延HUD避けパンはミニマップ移動・選択解除・盤面再生成・タイムラプス切替後に実行せず、未変更時のみ実行する', () => {
    const rafQueue: Array<() => void> = [];
    const origWindow = globalThis.window;
    const origDocument = globalThis.document;
    vi.stubGlobal('window', {
      requestAnimationFrame: (cb: () => void) => {
        rafQueue.push(cb);
        return rafQueue.length;
      },
    });
    vi.stubGlobal('document', {
      querySelector: (sel: string) => {
        if (sel === '.bottom-hud') return { getBoundingClientRect: () => ({ top: 400 }) };
        if (sel === '.top-bar') return { getBoundingClientRect: () => ({ bottom: 50 }) };
        return null;
      },
    });
    const flushDoubleRaf = () => {
      const first = rafQueue.splice(0);
      for (const cb of first) cb();
      const second = rafQueue.splice(0);
      for (const cb of second) cb();
    };
    try {
      const makeCtx = () => {
        const renderer = {
          camera: { cx: 10, cy: 10, zoom: 20 },
          cameraVersion: 1,
          panBy: vi.fn(),
          focusOn(cx: number, cy: number) {
            this.camera.cx = cx;
            this.camera.cy = cy;
            this.cameraVersion += 1;
          },
        };
        const stateRef = {
          current: {
            user: null,
            factions: [],
            season: { season_id: 1, phase: 'active' } as never,
            actionMode: 0 as const,
            selectedColorId: 1,
            paintColorId: null,
            eyedropperActive: false,
            selectedCell: null as { x: number; y: number } | null,
            confirmTapMode: false,
            timelapseMode: false,
            boardWidth: 100,
            boardHeight: 100,
          },
        };
        const liveViewGenRef = { current: 1 };
        const deps = {
          canvasRef: { current: { getBoundingClientRect: () => ({ top: 0, height: 600 }) } as never },
          rendererRef: { current: renderer as never },
          stateRef,
          liveViewGenRef,
          hoverInfoRef: { current: null },
          selectedInfoRef: { current: null },
          cessionPreviewRef: { current: null },
          multiSelectActiveRef: { current: false },
          multiSelectRunningRef: { current: false },
          factionSpawnPickActiveRef: { current: false },
          setFactionSpawnPickActive: vi.fn(),
          setFactionSpawnCell: vi.fn(),
          readCellOwnerAndTerrain: vi.fn(),
          pickColorAt: vi.fn(),
          notifyInspectListeners: vi.fn(),
          openFactionModal: vi.fn(),
          setSelectedCell: vi.fn(
            (
              next:
                | { x: number; y: number }
                | null
                | ((prev: { x: number; y: number } | null) => { x: number; y: number } | null)
            ) => {
              stateRef.current.selectedCell =
                typeof next === 'function' ? next(stateRef.current.selectedCell) : next;
            }
          ),
          setPinnedFactionId: vi.fn(),
          addToast: vi.fn(),
        };
        return { renderer, stateRef, liveViewGenRef, deps };
      };

      // 1) Aを選択 -> RAF保留 -> ミニマップでBへ移動 -> RAF解放でもBを維持し panBy しない
      const c1 = makeCtx();
      handleNormalBoardClick(c1.deps, { x: 10, y: 15 }, true, vi.fn());
      c1.renderer.focusOn(80, 80);
      flushDoubleRaf();
      expect(c1.renderer.panBy).not.toHaveBeenCalled();
      expect(c1.renderer.camera.cx).toBe(80);
      expect(c1.renderer.camera.cy).toBe(80);

      // 2) 選択解除後・盤面再生成(liveViewGen変化)後・タイムラプス切替後も panBy しない
      const c2 = makeCtx();
      handleNormalBoardClick(c2.deps, { x: 10, y: 15 }, true, vi.fn());
      c2.stateRef.current.selectedCell = null;
      flushDoubleRaf();
      expect(c2.renderer.panBy).not.toHaveBeenCalled();

      const c3 = makeCtx();
      handleNormalBoardClick(c3.deps, { x: 10, y: 15 }, true, vi.fn());
      c3.liveViewGenRef.current += 1;
      flushDoubleRaf();
      expect(c3.renderer.panBy).not.toHaveBeenCalled();

      const c4 = makeCtx();
      handleNormalBoardClick(c4.deps, { x: 10, y: 15 }, true, vi.fn());
      c4.stateRef.current.timelapseMode = true;
      flushDoubleRaf();
      expect(c4.renderer.panBy).not.toHaveBeenCalled();

      // 3) 通常のタッチ選択（操作・世代不変）では従来どおり HUD 補正パンが実行される
      const c5 = makeCtx();
      handleNormalBoardClick(c5.deps, { x: 10, y: 15 }, true, vi.fn());
      flushDoubleRaf();
      expect(c5.renderer.panBy).toHaveBeenCalledWith(0, -44);
    } finally {
      vi.stubGlobal('window', origWindow);
      vi.stubGlobal('document', origDocument);
    }
  });
});

describe('executeSingleCellAction: inspect mode and condition matching', () => {
  it('同一マスでも開発不可inspect→塗り切替時は旧エラーを出さず待機し、最新inspect取得後に1回送信する（逆方向・AP上限変更含む）', () => {
    const postMessage = vi.fn();
    const addToast = vi.fn();
    const stateRef = {
      current: {
        user: {
          id: 1,
          username: 'u1',
          ap: 500,
          max_ap: 1000,
          faction_id: 2,
          permissions: { is_leader: true, is_vice_leader: false, can_declare_war: true, can_manage_members: true, can_recolor: true },
        } as never,
        factions: [],
        season: {
          season_id: 1,
          phase: 'active' as const,
          effective_max_ap: 1000,
          cost_config: { claim_cost: 10, reinforce_cost: 5, enemy_normal_multiplier: 1, enemy_core_multiplier: 1.5, core_distance_threshold: 15, core_distance_step: 10, core_distance_rate: 1, encirclement_attack_discount_pct: 0, dev_ap_base_cost: 100 },
          game_rules: { max_layers: 10, max_development: 5 },
        } as never,
        actionMode: 2 as 0 | 1 | 2,
        selectedColorId: 1,
        paintColorId: null,
        eyedropperActive: false,
        selectedCell: { x: 4, y: 4 },
        confirmTapMode: false,
      },
    };
    const deps = {
      netWorkerRef: { current: { postMessage } as never },
      boardSyncedRef: { current: true },
      stateRef,
      nextActionIdRef: { current: 1 },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      readCellOwnerAndTerrain: vi.fn(),
      readLiveCellForBatch: vi.fn(() => ({ terrain: 1, factionId: 2, colorId: 1, layers: 1, adjacent: true })),
      checkLiveOverseasCoastalAccess: vi.fn(() => true),
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPendingWar: vi.fn(),
      setSelectedCell: vi.fn(),
      addToast,
    };

    // 1) 非中核セルの開発不可 inspect を保持した状態で塗りモード(0)へ切替
    const staleDevInfo = {
      x: 4,
      y: 4,
      terrain: 1,
      colorId: 1,
      layers: 1,
      isCore: false,
      assimilationTicks: 0,
      oldCoreFaction: 0,
      oldCoreTtl: 0,
      factionId: 2,
      isEnclave: false,
      coreDistance: 1,
      coreDistanceAddedAp: 0,
      canExecute: false,
      actionLabel: 'マス開発',
      costAp: 0,
      needsWarConfirm: false,
      blockedReason: '中核マスのみ開発できます（先に中核化してください）',
      inspectMode: 2 as const,
      inspectConditionKey: computeInspectConditionKey(stateRef.current, 2),
    };
    stateRef.current.actionMode = 0;

    // 新 inspect 保留中にクリックしても旧開発エラーは出さず送信もしない
    executeSingleCellAction(deps, 4, 4, staleDevInfo);
    expect(postMessage).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(
      '操作条件の変更を反映中です。少し待ってから再度お試しください',
      'info'
    );
    expect(addToast).not.toHaveBeenCalledWith(
      '中核マスのみ開発できます（先に中核化してください）',
      'error'
    );

    // 2) 塗りモードの最新 inspect が届いたら適切に1回だけ送信する
    const freshPaintInfo = {
      ...staleDevInfo,
      canExecute: true,
      actionLabel: '自領地を重ね塗り',
      costAp: 5,
      blockedReason: '',
      inspectMode: 0 as const,
      inspectConditionKey: computeInspectConditionKey(stateRef.current, 0),
    };
    executeSingleCellAction(deps, 4, 4, freshPaintInfo);
    expect(postMessage).toHaveBeenCalledTimes(1);

    // 3) 逆方向: 塗り可能 inspect を保持したまま開発モード(2)へ切替 -> 未確認費用で送信しない
    postMessage.mockClear();
    addToast.mockClear();
    stateRef.current.actionMode = 2;
    executeSingleCellAction(deps, 4, 4, freshPaintInfo);
    expect(postMessage).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(
      '操作条件の変更を反映中です。少し待ってから再度お試しください',
      'info'
    );

    // 4) AP上限変更後も旧条件の inspect では送信せず待機する
    stateRef.current.actionMode = 0;
    (stateRef.current.season as unknown as { effective_max_ap: number }).effective_max_ap = 500;
    executeSingleCellAction(deps, 4, 4, freshPaintInfo);
    expect(postMessage).not.toHaveBeenCalled();
  });
});

describe('resolveTransformedAutoPaintRectCommit', () => {
  it('未変更時は unchanged を返す', () => {
    const r0: AutoPaintRect = { x1: 1, y1: 1, x2: 3, y2: 3 };
    expect(resolveTransformedAutoPaintRectCommit([r0], 0, r0, { ...r0 })).toEqual({
      kind: 'unchanged',
    });
  });

  it('重複矩形へ重なった場合に統合し選択インデックスを正しく補正する', () => {
    const rects: AutoPaintRect[] = [
      { x1: 0, y1: 0, x2: 2, y2: 2 },
      { x1: 4, y1: 4, x2: 6, y2: 6 },
      { x1: 8, y1: 8, x2: 10, y2: 10 },
    ];
    // index 2 を index 0 と同じ座標へ移動 -> dupIdx(0) < rectIndex(2) なので新 index は 1
    const res1 = resolveTransformedAutoPaintRectCommit(rects, 2, rects[2], {
      x1: 2,
      y1: 2,
      x2: 0,
      y2: 0,
      color_id: 5,
    });
    expect(res1).toEqual({
      kind: 'commit',
      nextRects: [
        { x1: 4, y1: 4, x2: 6, y2: 6 },
        { x1: 0, y1: 0, x2: 2, y2: 2, color_id: 5 },
      ],
      mergedDuplicate: true,
      newSelectedIndex: 1,
    });

    // index 0 を index 2 と同じ座標へ移動 -> dupIdx(2) > rectIndex(0) なので新 index は 0
    const res2 = resolveTransformedAutoPaintRectCommit(rects, 0, rects[0], {
      x1: 8,
      y1: 8,
      x2: 10,
      y2: 10,
    });
    expect(res2.kind).toBe('commit');
    if (res2.kind === 'commit') {
      expect(res2.mergedDuplicate).toBe(true);
      expect(res2.newSelectedIndex).toBe(0);
      expect(res2.nextRects).toHaveLength(2);
    }
  });

  it('合計面積上限を超過した場合は area_exceeded を返す', () => {
    const rects: AutoPaintRect[] = [{ x1: 0, y1: 0, x2: 1, y2: 1 }];
    const res = resolveTransformedAutoPaintRectCommit(
      rects,
      0,
      rects[0],
      { x1: 0, y1: 0, x2: 9, y2: 9 },
      50
    );
    expect(res).toEqual({ kind: 'area_exceeded' });
  });

  it('ドラッグ中にUndo等で rectIndex が範囲外になった場合は unchanged を返し別矩形を消さない', () => {
    const rects: AutoPaintRect[] = [{ x1: 0, y1: 0, x2: 2, y2: 2 }];
    const origRect: AutoPaintRect = { x1: 4, y1: 4, x2: 6, y2: 6 };
    expect(
      resolveTransformedAutoPaintRectCommit(rects, 1, origRect, { x1: 0, y1: 0, x2: 2, y2: 2 })
    ).toEqual({ kind: 'unchanged' });
    expect(
      resolveTransformedAutoPaintRectCommit(rects, -1, origRect, { x1: 0, y1: 0, x2: 2, y2: 2 })
    ).toEqual({ kind: 'unchanged' });
  });
});

describe('findMajorityAdjacentFactionKeysInRect', () => {
  function buildRawBoard(size: number, cells: Array<{ x: number; y: number; terrain: number; fid: number }>) {
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (const c of cells) {
      const off = (c.y * size + c.x) * CELL_BYTES;
      raw[off] = c.terrain & 1;
      raw[off + 4] = c.fid & 0xff;
      raw[off + 5] = (c.fid >> 8) & 0xff;
    }
    return raw;
  }

  it('隣接勢力の中で最多マスを持つ勢力を選び、海・自勢力・非隣接勢力を除外する', () => {
    const raw = buildRawBoard(4, [
      { x: 0, y: 0, terrain: 1, fid: 1 }, // 自勢力（除外）
      { x: 1, y: 0, terrain: 0, fid: 2 }, // 海（除外）
      { x: 2, y: 0, terrain: 1, fid: 9 }, // 非隣接（除外）
      { x: 0, y: 1, terrain: 1, fid: 3 },
      { x: 1, y: 1, terrain: 1, fid: 5 },
      { x: 2, y: 1, terrain: 1, fid: 5 },
    ]);
    const res = findMajorityAdjacentFactionKeysInRect(raw, 4, 0, 0, 2, 1, 1, new Set([2, 3, 5]));
    expect(res).toEqual({ keys: [5, 6], autoFid: 5 });
  });

  it('同数の場合は最小の勢力 ID を優先する', () => {
    const raw = buildRawBoard(4, [
      { x: 0, y: 0, terrain: 1, fid: 7 },
      { x: 1, y: 0, terrain: 1, fid: 7 },
      { x: 0, y: 1, terrain: 1, fid: 3 },
      { x: 1, y: 1, terrain: 1, fid: 3 },
    ]);
    const res = findMajorityAdjacentFactionKeysInRect(raw, 4, 1, 1, 0, 0, 1, new Set([3, 7]));
    expect(res).toEqual({ keys: [4, 5], autoFid: 3 });
  });
});

describe('multiSelectPointer pure helpers', () => {
  it('shouldRollbackMultiSelectStrokeOnPinch は未移動かつ 400ms 未満のみ true を返す', () => {
    expect(shouldRollbackMultiSelectStrokeOnPinch(false, 1000, 1399)).toBe(true);
    expect(shouldRollbackMultiSelectStrokeOnPinch(false, 1000, 1400)).toBe(false);
    expect(shouldRollbackMultiSelectStrokeOnPinch(true, 1000, 1100)).toBe(false);
  });

  it('resolveMultiSelectCellStrokeMode は既存セルと色一致に応じて add/remove を返す', () => {
    expect(resolveMultiSelectCellStrokeMode(undefined, 0, null)).toBe('add');
    expect(resolveMultiSelectCellStrokeMode({ x: 1, y: 1, colorId: null }, 0, null)).toBe('remove');
    expect(resolveMultiSelectCellStrokeMode({ x: 1, y: 1, colorId: 4 }, 0, 4)).toBe('remove');
    expect(resolveMultiSelectCellStrokeMode({ x: 1, y: 1, colorId: 4 }, 0, 5)).toBe('add');
    expect(resolveMultiSelectCellStrokeMode({ x: 1, y: 1, colorId: 4 }, 1, 5)).toBe('remove');
  });
});

describe('executeSingleCellAction', () => {
  function makeDeps(
    overrides: Partial<ExecuteSingleCellActionDeps> = {},
    stateOverrides: Partial<ExecuteSingleCellActionDeps['stateRef']['current']> = {}
  ) {
    const postMessage = vi.fn();
    const setPendingWar = vi.fn();
    const addToast = vi.fn();
    const deps: ExecuteSingleCellActionDeps = {
      netWorkerRef: { current: { postMessage } as unknown as Worker },
      stateRef: {
        current: {
          user: makeUser(),
          factions: [makeFaction(2), makeFaction(5)],
          season: makeSeason(),
          actionMode: 0,
          selectedColorId: 3,
          paintColorId: null,
          eyedropperActive: false,
          selectedCell: null,
          confirmTapMode: false,
          ...stateOverrides,
        },
      },
      nextActionIdRef: { current: 10 },
      wsGenRef: { current: 7 },
      sentActionQueueRef: { current: [] },
      readCellOwnerAndTerrain: () => null,
      readLiveCellForBatch: () => null,
      checkLiveOverseasCoastalAccess: () => false,
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPendingWar,
      setSelectedCell: vi.fn(),
      addToast,
      ...overrides,
    };
    return { deps, postMessage, setPendingWar, addToast };
  }

  it('needsWarConfirm が true のときは送信せず setPendingWar のみ呼ぶ', () => {
    const { deps, postMessage, setPendingWar } = makeDeps({}, { paintColorId: 12 });
    const info = {
      x: 4,
      y: 5,
      terrain: 1,
      factionId: 5,
      canExecute: true,
      costAp: 2,
      needsWarConfirm: true,
    } as unknown as HoverInfo;

    executeSingleCellAction(deps, 4, 5, info);

    expect(setPendingWar).toHaveBeenCalledWith({
      x: 4,
      y: 5,
      mode: 2,
      colorId: 12,
      targetFactionId: 5,
      actorFactionId: 2,
      costAp: 2,
    });
    expect(postMessage).not.toHaveBeenCalled();
    expect(deps.sentActionQueueRef.current).toHaveLength(0);
  });

  it('古い HoverInfo の needsWarConfirm が true でも最新 diplomacy.wars で交戦中なら確認なしで送信する', () => {
    const { deps, postMessage, setPendingWar } = makeDeps(
      {},
      {
        diplomacy: {
          wars: [
            {
              faction_a: 2,
              faction_b: 5,
              attacker_faction_id: 2,
              defender_faction_id: 5,
              started_at: '2026-12-14T00:00:00Z',
            },
          ],
          ceasefire_proposals: [],
          truces: [],
        },
      }
    );
    const info = {
      x: 4,
      y: 5,
      terrain: 1,
      factionId: 5,
      canExecute: true,
      costAp: 2,
      needsWarConfirm: true,
    } as unknown as HoverInfo;

    executeSingleCellAction(deps, 4, 5, info);

    expect(setPendingWar).not.toHaveBeenCalled();
    expect(postMessage).toHaveBeenCalledWith({
      type: 'sendAction',
      actionId: 11,
      x: 4,
      y: 5,
      mode: 0,
      colorId: 0,
      confirmWar: false,
      warMaxCostAp: 2,
      expectedFactionId: 2,
      expectedUserId: 1,
      wsGen: 7,
    });
  });

  it('matchedInfo がないフォールバック時に海・重ね塗り上限・非隣接敵マスを弾く', () => {
    // 海マス
    const sea = makeDeps({
      readLiveCellForBatch: () => ({ terrain: 0, factionId: 0, colorId: 0, layers: 0, adjacent: true }),
    });
    executeSingleCellAction(sea.deps, 1, 1, null);
    expect(sea.postMessage).not.toHaveBeenCalled();
    expect(sea.addToast).toHaveBeenCalledWith('海マスは塗れません', 'error');

    // 重ね塗り上限
    const maxLayer = makeDeps({
      readLiveCellForBatch: () => ({ terrain: 1, factionId: 2, colorId: 2, layers: 10, adjacent: true }),
    });
    executeSingleCellAction(maxLayer.deps, 1, 1, null);
    expect(maxLayer.postMessage).not.toHaveBeenCalled();
    expect(maxLayer.addToast).toHaveBeenCalledWith('重ね塗りは最大10層までです', 'error');

    // 非隣接かつ海上侵攻不可の敵マス
    const coastal = vi.fn(() => false);
    const enemy = makeDeps({
      readLiveCellForBatch: () => ({ terrain: 1, factionId: 5, colorId: 5, layers: 1, adjacent: false }),
      checkLiveOverseasCoastalAccess: coastal,
    });
    executeSingleCellAction(enemy.deps, 1, 1, null);
    expect(coastal).toHaveBeenCalledWith(1, 1, 2, 5);
    expect(enemy.postMessage).not.toHaveBeenCalled();
    expect(enemy.addToast).toHaveBeenCalledTimes(1);
  });

  it('実行可能なマスで送信キュー登録と netWorker への sendAction 送信を行う', () => {
    const { deps, postMessage } = makeDeps();
    const info = {
      x: 2,
      y: 3,
      terrain: 1,
      factionId: 0,
      canExecute: true,
      costAp: 3,
      needsWarConfirm: false,
    } as unknown as HoverInfo;

    executeSingleCellAction(deps, 2, 3, info);

    expect(deps.sentActionQueueRef.current).toEqual([
      {
        id: 11,
        x: 2,
        y: 3,
        mode: 0,
        colorId: 0,
        costAp: 3,
        costKnown: true,
      },
    ]);
    expect(postMessage).toHaveBeenCalledWith({
      type: 'sendAction',
      actionId: 11,
      x: 2,
      y: 3,
      mode: 0,
      colorId: 0,
      confirmWar: false,
      warMaxCostAp: 3,
      expectedFactionId: 2,
      expectedUserId: 1,
      wsGen: 7,
    });
  });

  it('色指定の単発塗り(wireMode=2)は warMaxCostAp を携行し、無料色変更(wireMode=1)は付けない', () => {
    const colored = makeDeps(
      {},
      {
        actionMode: 0,
        paintColorId: 9,
        user: makeUser({ faction_id: 2, permissions: { ...makeUser().permissions, can_recolor: true } }),
      }
    );
    executeSingleCellAction(colored.deps, 2, 3, {
      x: 2,
      y: 3,
      terrain: 1,
      factionId: 5,
      canExecute: true,
      costAp: 4,
      needsWarConfirm: false,
    } as unknown as HoverInfo);
    expect(colored.postMessage).toHaveBeenCalledWith(
      expect.objectContaining({
        type: 'sendAction',
        x: 2,
        y: 3,
        mode: 2,
        colorId: 9,
        confirmWar: false,
        warMaxCostAp: 4,
      })
    );

    const recolor = makeDeps(
      {},
      {
        actionMode: 1,
        selectedColorId: 7,
        user: makeUser({ faction_id: 2, permissions: { ...makeUser().permissions, can_recolor: true } }),
      }
    );
    executeSingleCellAction(recolor.deps, 2, 3, {
      x: 2,
      y: 3,
      terrain: 1,
      factionId: 2,
      canExecute: true,
      costAp: 0,
      needsWarConfirm: false,
    } as unknown as HoverInfo);
    const recolorPayload = recolor.postMessage.mock.calls[0]?.[0] as Record<string, unknown>;
    expect(recolorPayload.mode).toBe(1);
    expect(recolorPayload.colorId).toBe(7);
    expect(recolorPayload).not.toHaveProperty('warMaxCostAp');
  });

  it('単発開発で旧マスの inspect 結果しか無い場合は誤拒否・未確認送信をせず、一致時は warMaxCostAp 付きで送る', () => {
    const staleInfo = {
      x: 1,
      y: 1,
      terrain: 1,
      factionId: 2,
      isCore: false,
      canExecute: false,
      blockedReason: '中核マスのみ開発できます',
      costAp: 0,
      needsWarConfirm: false,
    } as unknown as HoverInfo;

    // 非中核 A(1,1) の旧 info を持ったまま Lv4 中核 B(2,2) をクリック -> 誤拒否せず送信もしない
    const staleNonCore = makeDeps(
      {
        readLiveCellForBatch: () => ({ terrain: 1, factionId: 2, colorId: 2, layers: 1, adjacent: true }),
      },
      { actionMode: 2, user: makeUser({ faction_id: 2, ap: 500 }) }
    );
    executeSingleCellAction(staleNonCore.deps, 2, 2, staleInfo);
    expect(staleNonCore.postMessage).not.toHaveBeenCalled();
    expect(staleNonCore.addToast).not.toHaveBeenCalledWith('中核マスのみ開発できます', 'error');
    expect(staleNonCore.addToast).toHaveBeenCalledWith(
      'このマスの開発情報を確認中です。少し待ってから再度お試しください',
      'info'
    );

    // 逆方向: live が取得できない場合も未確認のまま送信しない
    const noLive = makeDeps(
      { readLiveCellForBatch: () => null },
      { actionMode: 2, user: makeUser({ faction_id: 2, ap: 500 }) }
    );
    executeSingleCellAction(noLive.deps, 2, 2, { ...staleInfo, isCore: true, canExecute: true, costAp: 400 });
    expect(noLive.postMessage).not.toHaveBeenCalled();

    // 対象マスと一致した情報があれば warMaxCostAp 付きで送信する
    const valid = makeDeps(
      {},
      { actionMode: 2, user: makeUser({ faction_id: 2, ap: 500 }) }
    );
    valid.deps.developmentGenRef = { current: 4 };
    executeSingleCellAction(valid.deps, 2, 2, {
      ...staleInfo, x: 2, y: 2, isCore: true, canExecute: true, developmentGeneration: 2,
    });
    expect(valid.postMessage).not.toHaveBeenCalled();
    executeSingleCellAction(valid.deps, 2, 2, {
      developmentGeneration: 4,
      x: 2,
      y: 2,
      terrain: 1,
      factionId: 2,
      isCore: true,
      canExecute: true,
      costAp: 400,
      needsWarConfirm: false,
    } as unknown as HoverInfo);
    expect(valid.postMessage).toHaveBeenCalledWith(
      expect.objectContaining({
        type: 'sendAction',
        x: 2,
        y: 2,
        mode: 3,
        warMaxCostAp: 400,
      })
    );
  });

  it('割譲の矩形ツールで1本目が申請先勢力を自動選択してもピンチ移行時に元の申請先へ戻す', () => {
    const targetFactionIdRef = { current: 0 };
    const onAutoSelect = vi.fn((fid: number) => {
      targetFactionIdRef.current = fid;
    });
    const deps = {
      rendererRef: { current: { screenToBoard: () => ({ x: 3, y: 4 }) } },
      buffersRef: { current: null },
      stateRef: { current: { boardWidth: 16, boardHeight: 16, user: makeUser({ faction_id: 2 }) } },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: false },
      cessionEditActiveRef: { current: true },
      cessionEditDirectionRef: { current: 'request' },
      cessionTargetFactionIdRef: targetFactionIdRef,
      requestAdjacentFactionIdSetRef: { current: new Set([5]) },
      cessionEditToolRef: { current: 'rect' },
      cessionSpacePanRef: { current: false },
      cessionSelectedKeysRef: { current: new Set<number>() },
      cessionRectDragRef: { current: null },
      cessionCellStrokeRef: { current: null },
      readRawCellsSnapshot: vi.fn(),
      syncCessionSelectedKeys: vi.fn(),
      onAutoSelectRequestSourceFaction: onAutoSelect,
      readCellOwnerAndTerrain: vi.fn(() => ({ terrain: 1, factionId: 5, hasOldCore: false })),
      requestOverlayRedraw: vi.fn(),
      addToast: vi.fn(),
    } as unknown as CessionPointerDeps;

    const handled = handleCessionPointerDown(
      deps,
      { pointerId: 1, pointerType: 'touch', clientX: 30, clientY: 40, altKey: false } as PointerEvent,
      false
    );
    expect(handled).toBe(true);
    expect(targetFactionIdRef.current).toBe(5);
    expect(deps.cessionRectDragRef.current?.prevTargetFactionId).toBe(0);

    interruptCessionForPinch(deps);
    expect(deps.cessionRectDragRef.current).toBeNull();
    expect(targetFactionIdRef.current).toBe(0);
    expect(onAutoSelect).toHaveBeenLastCalledWith(0);

    // ケース2: 自動選択なし → 手動で相手勢力を変更 → ピンチでも手動変更を巻き戻さない
    onAutoSelect.mockClear();
    targetFactionIdRef.current = 0;
    (deps.readCellOwnerAndTerrain as ReturnType<typeof vi.fn>).mockReturnValue({
      terrain: 1,
      factionId: 0,
      hasOldCore: false,
    });
    expect(
      handleCessionPointerDown(
        deps,
        { pointerId: 2, pointerType: 'touch', clientX: 30, clientY: 40, altKey: false } as PointerEvent,
        false
      )
    ).toBe(true);
    expect(deps.cessionRectDragRef.current?.autoSelectedTargetFactionId).toBeUndefined();
    targetFactionIdRef.current = 7; // 手動変更
    interruptCessionForPinch(deps);
    expect(targetFactionIdRef.current).toBe(7);
    expect(onAutoSelect).not.toHaveBeenCalled();

    // ケース3: 自動選択(0→5)後に手動変更(5→7) → ピンチでも手動変更(7)を巻き戻さない
    onAutoSelect.mockClear();
    targetFactionIdRef.current = 0;
    (deps.readCellOwnerAndTerrain as ReturnType<typeof vi.fn>).mockReturnValue({
      terrain: 1,
      factionId: 5,
      hasOldCore: false,
    });
    expect(
      handleCessionPointerDown(
        deps,
        { pointerId: 3, pointerType: 'touch', clientX: 30, clientY: 40, altKey: false } as PointerEvent,
        false
      )
    ).toBe(true);
    expect(targetFactionIdRef.current).toBe(5);
    onAutoSelect.mockClear();
    targetFactionIdRef.current = 7; // 手動変更
    interruptCessionForPinch(deps);
    expect(targetFactionIdRef.current).toBe(7);
    expect(onAutoSelect).not.toHaveBeenCalled();

    // ケース4: 譲渡側(offer)でドラッグ中に手動変更 → ピンチでも手動変更を巻き戻さない
    onAutoSelect.mockClear();
    deps.cessionEditDirectionRef.current = 'offer';
    targetFactionIdRef.current = 3;
    expect(
      handleCessionPointerDown(
        deps,
        { pointerId: 4, pointerType: 'touch', clientX: 30, clientY: 40, altKey: false } as PointerEvent,
        false
      )
    ).toBe(true);
    targetFactionIdRef.current = 6; // 手動変更
    interruptCessionForPinch(deps);
    expect(targetFactionIdRef.current).toBe(6);
    expect(onAutoSelect).not.toHaveBeenCalled();
  });

  it('手動で要求先を変更（別勢力経由で同じIDへ戻すケースを含む）した後のピンチで旧選択・要求先が巻き戻らない', () => {
    const targetFactionIdRef = { current: 0 };
    const selectedKeysRef = { current: new Set<number>() };
    const editEpochRef = { current: 0 };
    const syncSelected = vi.fn((next: Set<number>) => {
      selectedKeysRef.current = next;
    });
    const onAutoSelect = vi.fn((fid: number) => {
      targetFactionIdRef.current = fid;
    });
    const rectDragRef: CessionPointerDeps['cessionRectDragRef'] = { current: null };
    const cellStrokeRef: CessionPointerDeps['cessionCellStrokeRef'] = { current: null };
    const directionRef: CessionPointerDeps['cessionEditDirectionRef'] = { current: 'request' };

    const deps = {
      rendererRef: { current: { screenToBoard: () => ({ x: 3, y: 4 }) } },
      buffersRef: { current: null },
      stateRef: { current: { boardWidth: 16, boardHeight: 16, user: makeUser({ faction_id: 2 }) } },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: false },
      cessionEditActiveRef: { current: true },
      cessionEditDirectionRef: directionRef,
      cessionTargetFactionIdRef: targetFactionIdRef,
      requestAdjacentFactionIdSetRef: { current: new Set([5, 7]) },
      cessionEditToolRef: { current: 'cell' },
      cessionSpacePanRef: { current: false },
      cessionSelectedKeysRef: selectedKeysRef,
      cessionRectDragRef: rectDragRef,
      cessionCellStrokeRef: cellStrokeRef,
      cessionEditEpochRef: editEpochRef,
      readRawCellsSnapshot: vi.fn(),
      syncCessionSelectedKeys: syncSelected,
      onAutoSelectRequestSourceFaction: onAutoSelect,
      readCellOwnerAndTerrain: vi.fn(() => ({ terrain: 1, factionId: 5, hasOldCore: false })),
      requestOverlayRedraw: vi.fn(),
      addToast: vi.fn(),
    } as unknown as CessionPointerDeps;

    const hudProps = buildCessionHud(
      {
        cessionEditActive: true,
        cessionEditDirection: 'request',
        cessionEditDirectionRef: directionRef,
        cessionTargetFactionId: 0,
        cessionTargetFactionIdRef: targetFactionIdRef,
        setCessionTargetFactionId: vi.fn(),
        requestAdjacentFactionIds: [5, 7],
        cessionEditTool: 'cell',
        setCessionEditTool: vi.fn(),
        cessionSpacePan: false,
        cessionSummary: null,
        cessionSelectedSpansRef: { current: [] },
        cessionRectDragRef: rectDragRef,
        cessionCellStrokeRef: cellStrokeRef,
        cessionEditEpochRef: editEpochRef,
        cessionBusy: false,
        cessionPreview: null,
        syncCessionSelectedKeys: syncSelected,
        selectAllCessionTerritory: vi.fn(),
        focusCessionSelectionOrFaction: vi.fn(),
        exitCessionMode: vi.fn(),
        openCessionProposeConfirm: vi.fn(),
        handleRespondCessionDirect: vi.fn(),
        handleCancelCession: vi.fn(),
        resetCessionState: vi.fn(),
      } as unknown as Parameters<typeof buildCessionHud>[0],
      vi.fn(),
      vi.fn(),
      vi.fn()
    );

    // 1. タッチ1本目で自動選択 (0 → 5) が発生し、旧選択 [10] を含むストロークが開始される
    expect(
      handleCessionPointerDown(
        deps,
        { pointerId: 1, pointerType: 'touch', clientX: 30, clientY: 40, altKey: false } as PointerEvent,
        false
      )
    ).toBe(true);
    expect(targetFactionIdRef.current).toBe(5);
    expect(cellStrokeRef.current).not.toBeNull();
    const savedStaleStroke = cellStrokeRef.current;

    // 2. 手動で要求先を 5 → 7 に変更（旧選択クリア＋ストローク失効＋編集世代進行）
    onAutoSelect.mockClear();
    syncSelected.mockClear();
    hudProps.onChangeCessionTargetFaction(7);
    expect(targetFactionIdRef.current).toBe(7);
    expect(selectedKeysRef.current.size).toBe(0);
    expect(cellStrokeRef.current).toBeNull();

    // 3. さらに手動で 7 → 5（元の自動選択先と同じ ID）に戻す
    hudProps.onChangeCessionTargetFaction(5);
    expect(targetFactionIdRef.current).toBe(5);
    syncSelected.mockClear();

    // 4. ピンチ移行（仮に旧世代ストロークが残っていたとしても editEpoch 不一致で復元されない）
    cellStrokeRef.current = savedStaleStroke;
    interruptCessionForPinch(deps);
    expect(targetFactionIdRef.current).toBe(5);
    expect(selectedKeysRef.current.size).toBe(0);
    expect(syncSelected).not.toHaveBeenCalled();
    expect(onAutoSelect).not.toHaveBeenCalled();

    // 5. 既存選択 [10] を持つ状態でストローク開始 → 手動で要求先を 5 → 7 に変更 → ピンチしても旧勢力の選択 [10] が戻らない
    selectedKeysRef.current = new Set<number>([10]);
    expect(
      handleCessionPointerDown(
        deps,
        { pointerId: 2, pointerType: 'touch', clientX: 30, clientY: 40, altKey: false } as PointerEvent,
        false
      )
    ).toBe(true);
    const strokeWithPrevCells = cellStrokeRef.current;
    hudProps.onChangeCessionTargetFaction(7);
    expect(selectedKeysRef.current.size).toBe(0);
    syncSelected.mockClear();
    cellStrokeRef.current = strokeWithPrevCells;
    interruptCessionForPinch(deps);
    expect(selectedKeysRef.current.size).toBe(0);
    expect(syncSelected).not.toHaveBeenCalled();
  });

  it('編集世代が進んだ後に届いた旧矩形・旧ストロークの移動や解放は新しい要求先 C の選択を作らず、新押下では選べる', () => {
    const bw = 4;
    const bh = 1;
    const buf = createBoardBuffers(bw, bh);
    for (const [x, fid] of [
      [0, 1], // 自勢力 A
      [1, 2], // B
      [2, 3], // C
      [3, 3], // C
    ]) {
      const off = x * CELL_BYTES;
      buf.rawCells[off] = 1;
      buf.rawCells[off + 4] = fid;
    }

    const editEpochRef = { current: 0 };
    const rectDragRef: CessionPointerDeps['cessionRectDragRef'] = { current: null };
    const cellStrokeRef: CessionPointerDeps['cessionCellStrokeRef'] = { current: null };
    const targetFactionIdRef = { current: 2 };
    const selectedKeysRef = { current: new Set<number>() };
    const syncSelected = vi.fn((next: Set<number>) => {
      selectedKeysRef.current = next;
    });

    const deps = {
      rendererRef: { current: { screenToBoard: (x: number, y: number) => ({ x, y }) } },
      buffersRef: { current: buf },
      stateRef: { current: { boardWidth: bw, boardHeight: bh, user: { faction_id: 1 } } },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: false },
      cessionEditActiveRef: { current: true },
      cessionEditDirectionRef: { current: 'request' },
      cessionTargetFactionIdRef: targetFactionIdRef,
      requestAdjacentFactionIdSetRef: { current: new Set([2, 3]) },
      cessionEditToolRef: { current: 'rect' },
      cessionSpacePanRef: { current: false },
      cessionSelectedKeysRef: selectedKeysRef,
      cessionRectDragRef: rectDragRef,
      cessionCellStrokeRef: cellStrokeRef,
      cessionEditEpochRef: editEpochRef,
      readRawCellsSnapshot: vi.fn(),
      syncCessionSelectedKeys: syncSelected,
      onAutoSelectRequestSourceFaction: vi.fn(),
      readCellOwnerAndTerrain: vi.fn((x: number) => ({
        terrain: buf.rawCells[x * CELL_BYTES] & 1,
        factionId: buf.rawCells[x * CELL_BYTES + 4],
        hasOldCore: false,
      })),
      requestOverlayRedraw: vi.fn(),
      addToast: vi.fn(),
    } as unknown as CessionPointerDeps;

    // 1. 矩形: B を対象に押下 → 自動切替で C へ切り替わり編集世代進行 → 旧矩形の移動・解放は無視
    expect(handleCessionPointerDown(deps, { pointerId: 10, pointerType: 'mouse', clientX: 1, clientY: 0 } as PointerEvent, false)).toBe(true);
    expect(rectDragRef.current).not.toBeNull();
    editEpochRef.current += 1;
    targetFactionIdRef.current = 3;
    expect(handleCessionPointerMove(deps, { pointerId: 10, clientX: 3, clientY: 0 } as PointerEvent, deps.rendererRef.current!)).toBe(true);
    expect(rectDragRef.current).toBeNull();
    expect(selectedKeysRef.current.size).toBe(0);

    // 解放も C の選択を作らない（仮に旧世代オブジェクトが残っていても破棄）
    rectDragRef.current = {
      active: true, pointerId: 10, mode: 'add', startX: 2, startY: 0, curX: 3, curY: 0, editEpoch: 0,
    };
    expect(handleCessionPointerUp(deps, { pointerId: 10, clientX: 3, clientY: 0 } as PointerEvent)).toBe(true);
    expect(rectDragRef.current).toBeNull();
    expect(selectedKeysRef.current.size).toBe(0);

    // 新たな押下では C を通常どおり選べる
    expect(handleCessionPointerDown(deps, { pointerId: 11, pointerType: 'mouse', clientX: 2, clientY: 0 } as PointerEvent, false)).toBe(true);
    expect(handleCessionPointerUp(deps, { pointerId: 11, clientX: 3, clientY: 0 } as PointerEvent)).toBe(true);
    expect(selectedKeysRef.current).toEqual(new Set([2, 3]));

    // 2. なぞり: B を対象に押下 → 自動切替で C へ切り替わり編集世代進行 → 旧ストロークの移動は無視
    selectedKeysRef.current = new Set();
    deps.cessionEditToolRef.current = 'cell';
    targetFactionIdRef.current = 2;
    expect(handleCessionPointerDown(deps, { pointerId: 12, pointerType: 'mouse', clientX: 1, clientY: 0 } as PointerEvent, false)).toBe(true);
    expect(cellStrokeRef.current).not.toBeNull();
    editEpochRef.current += 1;
    targetFactionIdRef.current = 3;
    selectedKeysRef.current = new Set();
    expect(handleCessionPointerMove(deps, { pointerId: 12, clientX: 3, clientY: 0 } as PointerEvent, deps.rendererRef.current!)).toBe(true);
    expect(cellStrokeRef.current).toBeNull();
    expect(selectedKeysRef.current.size).toBe(0);
  });

  it('SAB 読取競合が起きた区間を訪問済みにせず、同一ストロークで往復したときに追加・削除とも漏れなく反映する', () => {
    const bw = 4;
    const bh = 1;
    const ctrl = new Int32Array(new SharedArrayBuffer(4));
    const buf = {
      ...createBoardBuffers(bw, bh),
      ctrl,
    };
    for (let x = 0; x < bw; x++) {
      const off = x * CELL_BYTES;
      buf.rawCells[off] = 1;
      buf.rawCells[off + 4] = 1;
    }

    const selectedKeysRef = { current: new Set<number>() };
    const cellStrokeRef: CessionPointerDeps['cessionCellStrokeRef'] = { current: null };
    const editEpochRef = { current: 0 };
    const deps = {
      rendererRef: { current: { screenToBoard: (x: number, y: number) => ({ x, y }) } },
      buffersRef: { current: buf },
      stateRef: { current: { boardWidth: bw, boardHeight: bh, user: { faction_id: 1 } } },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: false },
      cessionEditActiveRef: { current: true },
      cessionEditDirectionRef: { current: 'offer' },
      cessionTargetFactionIdRef: { current: 0 },
      requestAdjacentFactionIdSetRef: { current: new Set<number>() },
      cessionEditToolRef: { current: 'cell' },
      cessionSpacePanRef: { current: false },
      cessionSelectedKeysRef: selectedKeysRef,
      cessionRectDragRef: { current: null },
      cessionCellStrokeRef: cellStrokeRef,
      cessionEditEpochRef: editEpochRef,
      readRawCellsSnapshot: vi.fn(),
      syncCessionSelectedKeys: (next: Set<number>) => {
        selectedKeysRef.current = next;
      },
      onAutoSelectRequestSourceFaction: vi.fn(),
      readCellOwnerAndTerrain: vi.fn((x: number) => ({
        terrain: buf.rawCells[x * CELL_BYTES] & 1,
        factionId: buf.rawCells[x * CELL_BYTES + 4],
        hasOldCore: false,
      })),
      requestOverlayRedraw: vi.fn(),
      addToast: vi.fn(),
    } as unknown as CessionPointerDeps;

    // 追加モード: x=0 で押下 → 競合中に x=0..2 へ移動（未反映）→ 競合解消して x=2..0 へ往復
    const r = deps.rendererRef.current!;
    expect(handleCessionPointerDown(deps, { pointerId: 20, pointerType: 'mouse', clientX: 0, clientY: 0 } as PointerEvent, false)).toBe(true);
    expect(selectedKeysRef.current).toEqual(new Set([0]));
    Atomics.store(ctrl, 0, 1); // 書き込み中（奇数）にして読取競合を発生させる
    expect(handleCessionPointerMove(deps, { pointerId: 20, clientX: 2, clientY: 0 } as PointerEvent, r)).toBe(true);
    expect(selectedKeysRef.current).toEqual(new Set([0]));
    Atomics.store(ctrl, 0, 2); // 読取安定（偶数）へ戻して同じ経路を往復
    expect(handleCessionPointerMove(deps, { pointerId: 20, clientX: 0, clientY: 0 } as PointerEvent, r)).toBe(true);
    expect(selectedKeysRef.current).toEqual(new Set([0, 1, 2]));
    expect(handleCessionPointerUp(deps, { pointerId: 20, clientX: 0, clientY: 0 } as PointerEvent)).toBe(true);

    // 削除モード: 選択済みの x=0 で押下（解除開始）→ 競合中に x=0..2 へ移動 → 競合解消して往復
    expect(handleCessionPointerDown(deps, { pointerId: 21, pointerType: 'mouse', clientX: 0, clientY: 0 } as PointerEvent, false)).toBe(true);
    expect(selectedKeysRef.current).toEqual(new Set([1, 2]));
    Atomics.store(ctrl, 0, 3);
    expect(handleCessionPointerMove(deps, { pointerId: 21, clientX: 2, clientY: 0 } as PointerEvent, r)).toBe(true);
    expect(selectedKeysRef.current).toEqual(new Set([1, 2]));
    Atomics.store(ctrl, 0, 4);
    expect(handleCessionPointerMove(deps, { pointerId: 21, clientX: 0, clientY: 0 } as PointerEvent, r)).toBe(true);
    expect(selectedKeysRef.current.size).toBe(0);
    expect(handleCessionPointerUp(deps, { pointerId: 21, clientX: 0, clientY: 0 } as PointerEvent)).toBe(true);
    const pointer = (clientX: number, clientY: number) =>
      ({ pointerId: 22, pointerType: 'mouse', clientX, clientY } as PointerEvent);
    for (const remove of [false, true]) {
      handleCessionPointerDown(deps, pointer(0, 0), false);
      for (const event of [pointer(0, -2), pointer(2, -2), pointer(2, 0)]) {
        handleCessionPointerMove(deps, event, r);
      }
      expect(handleCessionPointerUp(deps, pointer(2, -2))).toBe(true);
      expect(selectedKeysRef.current).toEqual(new Set(remove ? [] : [0, 2]));
    }
    handleCessionPointerDown(deps, pointer(-1e9, 0), false);
    handleCessionPointerMove(deps, pointer(1e9, 0), r);
    expect(selectedKeysRef.current).toEqual(new Set([0, 1, 2, 3]));
    handleCessionPointerUp(deps, pointer(1e9, 0));
    selectedKeysRef.current.delete(3);
    for (const remove of [true, false]) {
      handleCessionPointerDown(deps, pointer(0, 0), false);
      Object.assign(r, { cameraVersion: remove ? 1 : 2 });
      handleCessionPointerMove(deps, pointer(2, 0), r);
      expect(selectedKeysRef.current).toEqual(new Set(remove ? [1] : [0, 2]));
      handleCessionPointerMove(deps, pointer(1, 0), r);
      expect(selectedKeysRef.current).toEqual(new Set(remove ? [] : [0, 1, 2]));
      handleCessionPointerUp(deps, pointer(1, 0));
    }
    selectedKeysRef.current.clear();
    deps.cessionEditToolRef.current = 'rect';
    handleCessionPointerDown(deps, pointer(0, -4), false);
    expect(handleCessionPointerUp(deps, pointer(3, -1))).toBe(true);
    expect(selectedKeysRef.current.size).toBe(0);
  });
});

it('矩形押下から移動なしで視点変更後に離しても新座標を採用しない', async () => {
  const multi = await import('./multiSelectPointer');
  const cession = await import('./cessionPointer');
  const abandon = await import('./abandonPointer');
  for (const [down, up, kind] of [
    [multi.handleMultiSelectPointerDown, multi.handleMultiSelectPointerUp, 'multiSelect'],
    [cession.handleCessionPointerDown, cession.handleCessionPointerUp, 'cession'],
    [abandon.handleAbandonPointerDown, abandon.handleAbandonPointerUp, 'abandon'],
  ] as const) {
    const renderer = { cameraVersion: 1, screenToBoard: vi.fn(() => ({ x: 2, y: 2 })) };
    const drag = { current: null };
    const off = { current: false };
    const deps = {
      rendererRef: { current: renderer }, stateRef: { current: { boardWidth: 8, boardHeight: 8, user: { faction_id: 1 } } },
      buffersRef: { current: {} }, timelapseModeRef: off, autoPaintEditActiveRef: off,
      multiSelectActiveRef: { current: true }, multiSelectRunningRef: off, multiSelectSpacePanRef: off,
      multiSelectToolRef: { current: 'rect' }, cessionEditActiveRef: { current: kind === 'cession' },
      cessionEditDirectionRef: { current: 'give' }, cessionEditToolRef: { current: 'rect' },
      cessionSpacePanRef: off, cessionTargetFactionIdRef: { current: 2 },
      abandonEditActiveRef: { current: true }, abandonSelectedKeysRef: { current: new Set([1]) },
      abandonCellStrokeRef: { current: null }, syncAbandonSelectedKeys: vi.fn(),
      [kind + 'RectDragRef']: drag, requestOverlayRedraw: vi.fn(),
    };
    const event = { pointerId: 1, clientX: 10, clientY: 12 } as PointerEvent;
    expect(down(deps as never, event, false)).toBe(true);
    renderer.cameraVersion++;
    expect(up(deps as never, event)).toBe(true);
    expect(drag.current).toBeNull();
    expect(renderer.screenToBoard).toHaveBeenCalledTimes(1);
  }
});
