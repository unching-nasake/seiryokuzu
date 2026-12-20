import { describe, expect, it, vi } from 'vitest';
import { CELL_BYTES } from '../../../shared/protocol';
import { createBoardBuffers } from '../../../shared/sab';
import {
  handleMultiSelectClusterClick,
  handleMultiSelectPointerUp,
  type MultiSelectPointerDeps,
} from './multiSelectPointer';

vi.mock('../../../shared/sound', () => ({ playSelectSound: vi.fn() }));

function setup(max = 10) {
  const buf = createBoardBuffers(5, 2);
  // 斜めに続く3マスと飛び地、別勢力、空き地、海。
  for (const [key, fid] of [[0, 2], [6, 2], [7, 2], [4, 2], [1, 3], [2, 0]]) {
    buf.rawCells[key * CELL_BYTES] = 1;
    buf.rawCells[key * CELL_BYTES + 4] = fid;
  }
  return {
    buffersRef: { current: buf },
    stateRef: { current: {
      boardWidth: 5, boardHeight: 2, season: { effective_max_ap: max },
      user: { faction_id: 1, permissions: { can_recolor: true } },
      actionMode: 0, paintColorId: 12, eyedropperActive: false,
    } },
    multiSelectActiveRef: { current: true },
    multiSelectRunningRef: { current: false },
    multiSelectSpacePanRef: { current: false },
    multiSelectToolRef: { current: 'cluster' },
    multiSelectCellsRef: { current: new Map() },
    addMultiSelectCells: vi.fn(() => 1),
    removeMultiSelectCells: vi.fn(() => 1),
    addToast: vi.fn(),
  } as unknown as MultiSelectPointerDeps;
}

describe('複数選択の塊選択', () => {
  const start = { x: 0, y: 0 };

  it('起点と同じ勢力の8近傍だけを指定色で追加する', () => {
    const deps = setup();
    expect(handleMultiSelectClusterClick(deps, start)).toBe(true);
    expect(deps.addMultiSelectCells).toHaveBeenCalledWith([
      { ...start, colorId: 12 }, { x: 1, y: 1, colorId: 12 }, { x: 2, y: 1, colorId: 12 },
    ]);
  });

  it('上限超過の通知に必要な1マスまでを既存の追加処理に渡す', () => {
    const deps = setup(1);
    handleMultiSelectClusterClick(deps, start);
    expect(deps.addMultiSelectCells).toHaveBeenCalledWith([
      { ...start, colorId: 12 }, { x: 1, y: 1, colorId: 12 },
    ]);
  });

  it('選択済みの起点なら未選択のマスを越えて解除し、飛び地を残す', () => {
    const deps = setup(1);
    deps.multiSelectCellsRef.current.set(0, start).set(4, { x: 4, y: 0 }).set(7, { x: 2, y: 1 });
    handleMultiSelectClusterClick(deps, start);
    expect(deps.removeMultiSelectCells).toHaveBeenCalledWith([
      { ...start, colorId: 12 }, { x: 2, y: 1, colorId: 12 },
    ]);
  });

  it('空き地・海・スポイト・実行中は選択しない', () => {
    const deps = setup();
    for (const x of [2, 3]) handleMultiSelectClusterClick(deps, { x, y: 0 });
    expect(deps.addToast).toHaveBeenCalledTimes(2);
    deps.stateRef.current.eyedropperActive = true;
    expect(handleMultiSelectClusterClick(deps, start)).toBe(false);
    deps.stateRef.current.eyedropperActive = false;
    deps.multiSelectRunningRef.current = true;
    expect(handleMultiSelectClusterClick(deps, start)).toBe(false);
    expect(deps.addMultiSelectCells).not.toHaveBeenCalled();
  });
});

describe('複数選択の矩形選択（海マス除外と上限計数）', () => {
  it.each([0, 1] as const)('海マスが上限枠を消費せず後続の陸地を選択できる (actionMode=%s)', (actionMode) => {
    const buf = createBoardBuffers(4, 1);
    // (0,0)=海, (1,0)=海, (2,0)=陸, (3,0)=陸
    buf.rawCells[2 * CELL_BYTES] = 1;
    buf.rawCells[3 * CELL_BYTES] = 1;

    const deps = {
      buffersRef: { current: buf },
      rendererRef: {
        current: { screenToBoard: () => ({ x: 3, y: 0 }) },
      },
      stateRef: {
        current: {
          boardWidth: 4,
          boardHeight: 1,
          season: { effective_max_ap: 2 },
          user: { faction_id: 1, permissions: { can_recolor: true } },
          actionMode,
          paintColorId: 5,
          eyedropperActive: false,
        },
      },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectSpacePanRef: { current: false },
      multiSelectToolRef: { current: 'rect' },
      multiSelectCellsRef: { current: new Map() },
      multiSelectRectDragRef: {
        current: { active: true, pointerId: 1, mode: 'add', startX: 0, startY: 0, curX: 3, curY: 0 },
      },
      multiSelectCellStrokeRef: { current: null },
      addMultiSelectCells: vi.fn((cells: unknown[]) => cells.length),
      removeMultiSelectCells: vi.fn(() => 0),
      requestOverlayRedraw: vi.fn(),
      addToast: vi.fn(),
    } as unknown as MultiSelectPointerDeps;

    const handled = handleMultiSelectPointerUp(deps, {
      pointerId: 1,
      clientX: 30,
      clientY: 0,
    } as PointerEvent);
    expect(handled).toBe(true);
    const expected =
      actionMode === 0
        ? [
            { x: 2, y: 0, colorId: 5 },
            { x: 3, y: 0, colorId: 5 },
          ]
        : [
            { x: 2, y: 0 },
            { x: 3, y: 0 },
          ];
    expect(deps.addMultiSelectCells).toHaveBeenCalledWith(expected, false);
    expect(deps.addToast).not.toHaveBeenCalled();
  });

  it('上限到達時に未選択が海マスだけの矩形では上限警告を出さない', () => {
    const buf = createBoardBuffers(3, 1);
    // (0,0)=陸（既選択）, (1,0)=海, (2,0)=海
    buf.rawCells[0] = 1;
    const existing = new Map([[0, { x: 0, y: 0, colorId: null }]]);
    const deps = {
      buffersRef: { current: buf },
      rendererRef: {
        current: { screenToBoard: () => ({ x: 2, y: 0 }) },
      },
      stateRef: {
        current: {
          boardWidth: 3,
          boardHeight: 1,
          season: { effective_max_ap: 1 },
          user: { faction_id: 1, permissions: { can_recolor: true } },
          actionMode: 0,
          paintColorId: 7,
          eyedropperActive: false,
        },
      },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectSpacePanRef: { current: false },
      multiSelectToolRef: { current: 'rect' },
      multiSelectCellsRef: { current: existing },
      multiSelectRectDragRef: {
        current: { active: true, pointerId: 2, mode: 'add', startX: 0, startY: 0, curX: 2, curY: 0 },
      },
      multiSelectCellStrokeRef: { current: null },
      addMultiSelectCells: vi.fn((cells: unknown[]) => cells.length),
      removeMultiSelectCells: vi.fn(() => 0),
      requestOverlayRedraw: vi.fn(),
      addToast: vi.fn(),
    } as unknown as MultiSelectPointerDeps;

    handleMultiSelectPointerUp(deps, { pointerId: 2, clientX: 20, clientY: 0 } as PointerEvent);
    // 既選択マスの色上書きだけは実行され、海マスによる上限超過警告は出ない
    expect(deps.addMultiSelectCells).toHaveBeenCalledWith([{ x: 0, y: 0, colorId: 7 }], false);
    expect(deps.addToast).not.toHaveBeenCalled();
  });
});
