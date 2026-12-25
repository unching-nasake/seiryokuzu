import { expect, it, vi } from 'vitest';
import {
  handleCessionClick,
  handleCessionPointerDown,
  interruptCessionForPinch,
  type CessionPointerDeps,
} from './cessionPointer';
import { executeSingleCellAction, type ExecuteSingleCellActionDeps } from './singleCellAction';

it('割譲要求の初回クリックで隣接勢力を選び、読取競合時は選択マスを変更しない', () => {
  const deps = {
    stateRef: { current: { user: { faction_id: 1 } } },
    buffersRef: { current: {} },
    cessionEditActiveRef: { current: true },
    cessionEditDirectionRef: { current: 'request' },
    cessionTargetFactionIdRef: { current: 0 },
    cessionSpacePanRef: { current: false },
    cessionEditToolRef: { current: 'cluster' },
    cessionSelectedKeysRef: { current: new Set() },
    requestAdjacentFactionIdSetRef: { current: new Set([2]) },
    onAutoSelectRequestSourceFaction: vi.fn(),
    readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 2 }),
    readRawCellsSnapshot: () => ({ ok: false }),
    syncCessionSelectedKeys: vi.fn(),
    addToast: vi.fn(),
  } as unknown as CessionPointerDeps;
  expect(handleCessionClick(deps, { x: 0, y: 0 })).toBe(true);
  expect(deps.onAutoSelectRequestSourceFaction).toHaveBeenCalledWith(2);
  expect(deps.syncCessionSelectedKeys).not.toHaveBeenCalled();
  expect(deps.addToast).toHaveBeenCalledOnce();
});

it.each(['active', 'frozen'])('単セル操作は最新の座標の勢力と参加可能期間を確認する (%s)', phase => {
  const deps = {
    stateRef: { current: { user: { faction_id: 0 }, factions: [{ id: 2 }], season: { phase } } },
    readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 2 }),
    setPendingJoinFactionId: vi.fn(),
    addToast: vi.fn(),
  } as unknown as ExecuteSingleCellActionDeps;
  executeSingleCellAction(deps, 1, 1, null);
  if (phase === 'active') expect(deps.setPendingJoinFactionId).toHaveBeenCalledWith(2);
  else {
    expect(deps.setPendingJoinFactionId).not.toHaveBeenCalled();
    expect(deps.addToast).toHaveBeenCalledOnce();
  }
});

it.each(['lost', 'failed'] as const)('描画喪失中 (%s) は単セル操作を拒否して送信しない', (status) => {
  const postMessage = vi.fn();
  const addToast = vi.fn();
  const deps = {
    netWorkerRef: { current: { postMessage } },
    glContextStatusRef: { current: status },
    stateRef: {
      current: {
        user: { faction_id: 1, ap: 10, permissions: { can_recolor: true } },
        factions: [{ id: 1 }],
        season: { phase: 'active', game_rules: { max_layers: 10 } },
        actionMode: 0,
        selectedColorId: 1,
        paintColorId: null,
        eyedropperActive: false,
        selectedCell: null,
        confirmTapMode: false,
      },
    },
    nextActionIdRef: { current: 0 },
    wsGenRef: { current: 1 },
    sentActionQueueRef: { current: [] },
    readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 1, hasOldCore: false }),
    readLiveCellForBatch: () => ({ terrain: 1, factionId: 1, colorId: 1, layers: 1, adjacent: true }),
    checkLiveOverseasCoastalAccess: () => true,
    openAuthModal: vi.fn(),
    openFactionModal: vi.fn(),
    setFactionSpawnCell: vi.fn(),
    setPendingJoinFactionId: vi.fn(),
    setPendingWar: vi.fn(),
    setSelectedCell: vi.fn(),
    addToast,
  } as unknown as ExecuteSingleCellActionDeps;

  executeSingleCellAction(deps, 2, 3, null);
  expect(postMessage).not.toHaveBeenCalled();
  expect(addToast).toHaveBeenCalledWith(expect.stringContaining(status === 'lost' ? '自動復旧' : '再読み込み'), 'error');
});

it('割譲編集でタッチ1本目の直後に未移動でピンチへ移ると選択と自動選択勢力を復元する', () => {
  let selectedKeys = new Set<number>();
  const syncKeys = vi.fn((next: Set<number>) => {
    selectedKeys = next;
    deps.cessionSelectedKeysRef.current = next;
  });
  const onAutoSelect = vi.fn((fid: number) => {
    deps.cessionTargetFactionIdRef.current = fid;
  });
  const deps = {
    rendererRef: { current: { screenToBoard: () => ({ x: 1, y: 1 }) } },
    stateRef: { current: { boardWidth: 10, boardHeight: 10, user: { faction_id: 1 } } },
    timelapseModeRef: { current: false },
    autoPaintEditActiveRef: { current: false },
    cessionEditActiveRef: { current: true },
    cessionEditDirectionRef: { current: 'request' },
    cessionTargetFactionIdRef: { current: 0 },
    requestAdjacentFactionIdSetRef: { current: new Set([2]) },
    cessionEditToolRef: { current: 'cell' },
    cessionSpacePanRef: { current: false },
    cessionSelectedKeysRef: { current: selectedKeys },
    cessionRectDragRef: { current: null },
    cessionCellStrokeRef: { current: null },
    readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 2, hasOldCore: false }),
    syncCessionSelectedKeys: syncKeys,
    onAutoSelectRequestSourceFaction: onAutoSelect,
    requestOverlayRedraw: vi.fn(),
    addToast: vi.fn(),
  } as unknown as CessionPointerDeps;

  expect(
    handleCessionPointerDown(
      deps,
      { pointerId: 1, pointerType: 'touch', clientX: 10, clientY: 10, altKey: false } as PointerEvent,
      false
    )
  ).toBe(true);
  expect(selectedKeys.size).toBe(1);
  expect(deps.cessionTargetFactionIdRef.current).toBe(2);

  interruptCessionForPinch(deps);
  expect(selectedKeys.size).toBe(0);
  expect(deps.cessionTargetFactionIdRef.current).toBe(0);

  deps.cessionTargetFactionIdRef.current = 2;
  deps.stateRef.current.boardWidth = 1000;
  deps.stateRef.current.boardHeight = 500;
  for (let i = 0; i < 100_000; i++) selectedKeys.add(i);
  const original = selectedKeys;
  const iterations = vi.spyOn(original, Symbol.iterator);
  handleCessionPointerDown(deps, {
    pointerId: 2, pointerType: 'touch', clientX: 10, clientY: 10, altKey: false,
  } as PointerEvent, false);
  expect(selectedKeys.size).toBe(99_999);
  expect(deps.cessionCellStrokeRef.current?.changedKeys?.size).toBe(1);
  interruptCessionForPinch(deps);
  expect(selectedKeys).toBe(original);
  expect(selectedKeys.size).toBe(100_000);
  expect(iterations).not.toHaveBeenCalled();
  iterations.mockRestore();
});
