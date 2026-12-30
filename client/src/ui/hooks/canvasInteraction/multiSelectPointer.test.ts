import { describe, expect, it, vi } from 'vitest';
import { MAX_MULTI_SELECT_CELLS, cellKey, resolveMultiSelectMaxCells } from '../../../shared/multiPaint';
import { CELL_BYTES } from '../../../shared/protocol';
import { createBoardBuffers } from '../../../shared/sab';
import {
  cancelMultiSelectPointer,
  handleMultiSelectClusterClick,
  handleMultiSelectPointerDown,
  handleMultiSelectPointerMove,
  handleMultiSelectPointerUp,
  interruptMultiSelectForPinch,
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

describe('複数選択のマスを指でなぞる', () => {
  const touch = (x: number, y = 0) =>
    ({ pointerId: 1, pointerType: 'touch', clientX: x, clientY: y, button: 0, buttons: 0 }) as PointerEvent;

  const pointer = (pointerType: string, x: number, buttons: number, button = 0) =>
    ({ ...touch(x), pointerType, buttons, button }) as PointerEvent;

  function setupStroke(width = 5, height = 1) {
    const deps = setup();
    const buf = createBoardBuffers(width, height);
    for (let i = 0; i < width * height; i++) buf.rawCells[i * CELL_BYTES] = 1;
    deps.buffersRef.current = buf;
    const state = deps.stateRef.current;
    state.boardWidth = width;
    state.boardHeight = height;
    const gen = { current: 0 };
    const cells = deps.multiSelectCellsRef.current;
    const renderer = {
      screenToBoard: (x: number, y: number) => ({ x, y }),
    } as NonNullable<MultiSelectPointerDeps['rendererRef']['current']>;
    deps.rendererRef = { current: renderer };
    deps.timelapseModeRef = { current: false };
    deps.autoPaintEditActiveRef = { current: false };
    deps.multiSelectToolRef.current = 'cell';
    deps.multiSelectSelectionGenRef = gen;
    deps.multiSelectCellStrokeRef = { current: null };
    deps.multiSelectRectDragRef = { current: null };
    // コントローラーと同様、選択を変更するたびに世代を進める。
    deps.addMultiSelectCells = batch => {
      let changed = 0;
      for (const cell of batch) {
        const key = cellKey(cell.x, cell.y, width);
        if (!(buf.rawCells[key * CELL_BYTES] & 1)) continue;
        const prev = cells.get(key);
        if (prev && (state.actionMode !== 0 || (prev.colorId ?? null) === (cell.colorId ?? null))) continue;
        if (!prev && cells.size >= resolveMultiSelectMaxCells(state.season, state.user)) break;
        cells.set(key, cell);
        changed++;
      }
      if (changed) gen.current++;
      return changed;
    };
    deps.removeMultiSelectCells = batch => {
      let changed = 0;
      for (const cell of batch) if (cells.delete(cellKey(cell.x, cell.y, width))) changed++;
      if (changed) gen.current++;
      return changed;
    };
    return { deps, gen, cells, renderer, buf };
  }

  for (const removing of [false, true]) {
    it.each([
      { name: '上辺の外を迂回', path: [[1, 0], [1, -1], [5, -1], [5, 0]], keys: [1, 5] },
      { name: '右辺から再入', path: [[1, 0], [1, -2], [8, -2], [8, 2], [4, 2]], keys: [1, 16, 17] },
      { name: '外で解放', path: [[2, 1], [1e9, 1]], keys: [8, 9, 10, 11] },
      { name: '盤外同士の区間で横断', path: [[0, 0], [-1, 0], [-1, 2], [7, 2]], keys: [0, 12, 13, 14, 15, 16, 17] },
    ])(`$name (解除=${removing})`, ({ path, keys }) => {
      const { deps, cells, renderer } = setupStroke(6, 3);
      const all = Array.from({ length: 18 }, (_, key) => key);
      if (removing) for (const key of all) cells.set(key, { x: key % 6, y: Math.floor(key / 6), colorId: 12 });
      const events = path.map(([x, y]) => touch(x, y));
      handleMultiSelectPointerDown(deps, events[0], false);
      for (const event of events.slice(1, -1)) handleMultiSelectPointerMove(deps, event, renderer);
      handleMultiSelectPointerUp(deps, events[events.length - 1]);
      expect(all.filter(key => cells.has(key) !== removing)).toEqual(keys);
    });
  }

  it.each([false, true])('変更のないマスと海を通過して次の陸まで継続する (解除=%s)', removing => {
    const { deps, gen, cells, renderer, buf } = setupStroke();
    buf.rawCells[3 * CELL_BYTES] = 0;
    for (const x of removing ? [0, 4] : [1, 2]) cells.set(x, { x, y: 0, colorId: 12 });
    handleMultiSelectPointerDown(deps, touch(0), false);
    expect(gen.current).toBe(1);
    handleMultiSelectPointerMove(deps, touch(2), renderer);
    expect(gen.current).toBe(1);
    handleMultiSelectPointerMove(deps, touch(3), renderer);
    expect(gen.current).toBe(1);
    handleMultiSelectPointerUp(deps, touch(4));
    expect(gen.current).toBe(2);
    expect([...cells.keys()].sort()).toEqual(removing ? [] : [0, 1, 2, 4]);
  });

  it.each(['touch', 'mouse', 'pen'])('%s の通常解放まで補間し、取消後は補間しない', type => {
    const { deps, cells, renderer } = setupStroke();
    handleMultiSelectPointerDown(deps, pointer(type, 0, 1), false);
    handleMultiSelectPointerMove(deps, pointer(type, 2, 1), renderer);
    expect([...cells.keys()]).toEqual([0, 1, 2]);
    handleMultiSelectPointerUp(deps, pointer(type, 4, 0));
    expect([...cells.keys()]).toEqual([0, 1, 2, 3, 4]);
    handleMultiSelectPointerDown(deps, pointer(type, 0, 1), false);
    handleMultiSelectPointerMove(deps, pointer(type, 2, 1), renderer);
    expect([...cells.keys()]).toEqual([3, 4]);
    handleMultiSelectPointerUp(deps, pointer(type, 4, 0));
    expect(cells.size).toBe(0);
    handleMultiSelectPointerDown(deps, pointer(type, 0, 1), false);
    handleMultiSelectPointerMove(deps, pointer(type, 2, 1), renderer);
    cancelMultiSelectPointer(deps, 1);
    handleMultiSelectPointerUp(deps, pointer(type, 4, 0));
    expect([...cells.keys()]).toEqual([0, 1, 2]);
  });

  it('別ポインター・別入力種別・右ボタン解放・世代失効では終点を追加しない', () => {
    for (const event of [
      { ...pointer('mouse', 4, 0), pointerId: 2 },
      pointer('pen', 4, 0), pointer('mouse', 4, 0, 2), pointer('mouse', 4, 0),
    ]) {
      const { deps, gen, cells } = setupStroke();
      handleMultiSelectPointerDown(deps, pointer('mouse', 0, 1), false);
      if (event.pointerId === 1 && event.pointerType === 'mouse' && event.button === 0) gen.current++;
      handleMultiSelectPointerUp(deps, event as PointerEvent);
      expect([...cells.keys()]).toEqual([0]);
    }
  });

  for (const removing of [false, true]) {
    it.each(['pan', 'space'])(`%s 切替後は次の押下まで編集しない (解除=${removing})`, mode => {
      const { deps, cells, renderer } = setupStroke();
      if (removing) for (let x = 0; x < 5; x++) cells.set(x, { x, y: 0, colorId: 12 });
      handleMultiSelectPointerDown(deps, touch(0), false);
      handleMultiSelectPointerMove(deps, touch(1), renderer);
      if (mode === 'pan') deps.multiSelectToolRef.current = 'pan';
      else deps.multiSelectSpacePanRef.current = true;
      handleMultiSelectPointerMove(deps, touch(2), renderer);
      deps.multiSelectToolRef.current = 'cell';
      deps.multiSelectSpacePanRef.current = false;
      handleMultiSelectPointerMove(deps, touch(3), renderer);
      handleMultiSelectPointerUp(deps, touch(4));
      expect([...cells.keys()]).toEqual(removing ? [2, 3, 4] : [0, 1]);
      handleMultiSelectPointerDown(deps, touch(3), false);
      handleMultiSelectPointerUp(deps, touch(4));
      expect([...cells.keys()]).toEqual(removing ? [2] : [0, 1, 3, 4]);
    });
  }

  for (const removing of [false, true]) {
    it.each([[2, 2], [4, 1]])(`左解放後は残りのボタン bit=%i で編集しない (解除=${removing})`, (bit, button) => {
      const { deps, cells, renderer } = setupStroke();
      if (removing) for (let x = 0; x < 5; x++) cells.set(x, { x, y: 0, colorId: 12 });
      handleMultiSelectPointerDown(deps, pointer('mouse', 0, 1), false);
      handleMultiSelectPointerMove(deps, pointer('mouse', 1, 1 | bit, button), renderer);
      handleMultiSelectPointerMove(deps, pointer('mouse', 2, bit, 0), renderer);
      expect(deps.multiSelectCellStrokeRef.current).toBeNull();
      handleMultiSelectPointerMove(deps, pointer('mouse', 3, bit, -1), renderer);
      handleMultiSelectPointerUp(deps, pointer('mouse', 4, 0, button));
      expect([...cells.keys()]).toEqual(removing ? [2, 3, 4] : [0, 1]);
    });
  }

  it.each([true, false])('盤面交換後は旧ストロークの追記もピンチ巻き戻しもしない pinch=%s', pinch => {
    const { deps, renderer } = setupStroke();
    handleMultiSelectPointerDown(deps, touch(0), false);
    deps.buffersRef.current = createBoardBuffers(5, 1);
    deps.multiSelectCellsRef.current = new Map([[3, { x: 3, y: 0 }]]);
    if (pinch) interruptMultiSelectForPinch(deps);
    else handleMultiSelectPointerUp(deps, touch(4));
    expect([...deps.multiSelectCellsRef.current.keys()]).toEqual([3]);
    expect(handleMultiSelectPointerMove(deps, touch(2), renderer)).toBe(false);
  });

  it('別操作で世代が変わったら以降のマスを選択しない', () => {
    const { deps, gen, cells, renderer } = setupStroke();
    handleMultiSelectPointerDown(deps, touch(0), false);
    gen.current++;
    handleMultiSelectPointerMove(deps, touch(2), renderer);
    handleMultiSelectPointerUp(deps, touch(4));
    expect([...cells.keys()]).toEqual([0]);
  });
});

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
    const width = 1000;
    const height = 101;
    const buf = createBoardBuffers(width, height);
    for (let x = 0; x < width * height; x++) {
      buf.rawCells[x * CELL_BYTES] = 1;
      buf.rawCells[x * CELL_BYTES + 4] = 2;
    }
    const deps = setup(1);
    deps.buffersRef.current = buf;
    deps.stateRef.current.boardWidth = width;
    deps.stateRef.current.boardHeight = height;
    handleMultiSelectClusterClick(deps, start);
    expect(deps.addMultiSelectCells).toHaveBeenCalledTimes(1);
    const passed = (deps.addMultiSelectCells as ReturnType<typeof vi.fn>).mock.calls[0][0] as Array<{
      x: number;
      y: number;
      colorId: number | null;
    }>;
    expect(passed).toHaveLength(MAX_MULTI_SELECT_CELLS + 1);
    expect(passed[0]).toEqual({ x: 0, y: 0, colorId: 12 });
    expect(new Set(passed.map(c => cellKey(c.x, c.y, width))).size).toBe(passed.length);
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
    const width = 1000;
    const height = 101;
    const buf = createBoardBuffers(width, height);
    // 最初の100行は選択済みの陸、最終行は海
    const existing = new Map<number, { x: number; y: number; colorId: number | null }>();
    for (let x = 0; x < MAX_MULTI_SELECT_CELLS; x++) {
      buf.rawCells[x * CELL_BYTES] = 1;
      existing.set(x, { x: x % width, y: Math.floor(x / width), colorId: x === 0 ? null : 7 });
    }
    const deps = {
      buffersRef: { current: buf },
      rendererRef: {
        current: { screenToBoard: () => ({ x: width - 1, y: height - 1 }) },
      },
      stateRef: {
        current: {
          boardWidth: width,
          boardHeight: height,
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
        current: { active: true, pointerId: 2, mode: 'add', startX: 0, startY: 0, curX: width - 1, curY: height - 1 },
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

  it('全クリアで selectionGen が進んだ後の旧矩形解放とピンチ移行は旧選択を復活させない', () => {
    let nowMs = 1000;
    const perfSpy = vi.spyOn(performance, 'now').mockImplementation(() => nowMs);
    try {
      const selectionGenRef = { current: 1 };
      const buf = createBoardBuffers(4, 1);
      for (let i = 0; i < 4; i++) buf.rawCells[i * 8] = 1;
      const cellX = { x: 0, y: 0, colorId: null };
      const snapshotBefore = new Map([[0, cellX]]);
      const cellsRef = { current: new Map<number, { x: number; y: number; colorId: number | null }>() };
      const setMultiSelectCells = vi.fn((next: Map<number, { x: number; y: number; colorId: number | null }>) => {
        cellsRef.current = next;
      });
      const addMultiSelectCells = vi.fn(() => 1);
      const deps = {
        buffersRef: { current: buf },
        rendererRef: { current: { screenToBoard: () => ({ x: 2, y: 0 }) } },
        stateRef: {
          current: {
            boardWidth: 4,
            boardHeight: 1,
            season: { effective_max_ap: 10 },
            user: { faction_id: 1, permissions: { can_recolor: false } },
            actionMode: 0,
            paintColorId: null,
            eyedropperActive: false,
          },
        },
        multiSelectActiveRef: { current: true },
        multiSelectRunningRef: { current: false },
        multiSelectSpacePanRef: { current: false },
        multiSelectToolRef: { current: 'rect' },
        multiSelectCellsRef: cellsRef,
        multiSelectSelectionGenRef: selectionGenRef,
        multiSelectRectDragRef: {
          current: {
            active: true,
            pointerId: 1,
            mode: 'add',
            startX: 0,
            startY: 0,
            curX: 2,
            curY: 0,
            selectionGen: 1,
          },
        },
        multiSelectCellStrokeRef: {
          current: {
            active: true,
            pointerId: 2,
            mode: 'add',
            visited: new Set([1]),
            lastX: 1,
            lastY: 0,
            snapshotBefore,
            startedAt: 1000,
            movedCell: false,
            lastSoundAt: 0,
            limitNotified: false,
            selectionGen: 1,
          },
        },
        setMultiSelectCells,
        addMultiSelectCells,
        removeMultiSelectCells: vi.fn(() => 0),
        requestOverlayRedraw: vi.fn(),
        addToast: vi.fn(),
      } as unknown as MultiSelectPointerDeps;

      // 全クリアで selectionGen を進める
      selectionGenRef.current = 2;
      nowMs = 1100; // 400ms 未満

      // ピンチ移行でも X を復元しない
      interruptMultiSelectForPinch(deps);
      expect(setMultiSelectCells).not.toHaveBeenCalled();
      expect(cellsRef.current.size).toBe(0);

      // 旧矩形の解放でも追加しない
      deps.multiSelectRectDragRef.current = {
        active: true,
        pointerId: 1,
        mode: 'add',
        startX: 0,
        startY: 0,
        curX: 2,
        curY: 0,
        selectionGen: 1,
      };
      handleMultiSelectPointerUp(deps, { pointerId: 1, clientX: 20, clientY: 0 } as PointerEvent);
      expect(addMultiSelectCells).not.toHaveBeenCalled();

      // 対照: 同一 selectionGen の通常ピンチ取り消しは X を復元する
      deps.multiSelectCellStrokeRef.current = {
        active: true,
        pointerId: 3,
        pointerType: 'touch',
        mode: 'add',
        visited: new Set([1]),
        lastX: 1,
        lastY: 0,
        snapshotBefore,
        startedAt: 1100,
        movedCell: false,
        lastSoundAt: 0,
        limitNotified: false,
        selectionGen: 2,
      };
      nowMs = 1200;
      interruptMultiSelectForPinch(deps);
      expect(setMultiSelectCells).toHaveBeenCalledWith(snapshotBefore);
      expect(cellsRef.current.get(0)).toEqual(cellX);
    } finally {
      perfSpy.mockRestore();
    }
  });
});
