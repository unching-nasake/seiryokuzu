import { expect, it, vi } from 'vitest';
import type { BoardGLRenderer } from '../../../renderer/glRenderer';
import { captureAutoPaint, type CaptureRequest } from '../../../workers/captureAutoPaint';
import { computeTransformedRect, hitTestRectHandle } from '../autoPaintGeometry';
import {
  captureOwnedRect,
  handleAutoPaintClick,
  handleAutoPaintPointerDown,
  handleAutoPaintPointerMove,
  handleAutoPaintPointerUp,
  interruptAutoPaintForPinch,
  isAutoPaintCaptureBusy,
  isAutoPaintCapturePending,
  resolveTransformedAutoPaintRectCommit,
  type AutoPaintPointerDeps,
} from './autoPaintPointer';

it('共有盤面の矩形をローカル座標で走査し、結果を盤面座標に戻す', () => {
  const rawCells = new Uint8Array(6 * 4 * 8);
  rawCells.set([1, 7, 0, 0, 1, 0], (3 * 6 + 4) * 8);
  const ctrl = new Int32Array(new SharedArrayBuffer(4));
  const buf = { rawCells, ctrl, boardWidth: 6, boardHeight: 4 } as Parameters<typeof captureOwnedRect>[0];
  expect(captureOwnedRect(buf, 1, 2, 1, 5, 3, 'colors')).toMatchObject({
    minX: 4, minY: 3, width: 1, height: 1, colors: new Int16Array([7]),
  });
  expect(captureOwnedRect(buf, 2, 2, 1, 5, 3, 'colors')).toBeNull();
  ctrl[0] = 1;
  expect(captureOwnedRect(buf, 1, 2, 1, 5, 3, 'colors')).toBeUndefined();
});

it('横長盤面の最下段で高さを超える領土をワーカーに渡し、編集中断後の返信を破棄する', async () => {
  const rawCells = new Uint8Array(400 * 200 * 8);
  for (let x = 0; x < 300; x++) {
    const offset = (199 * 400 + x) * 8;
    rawCells[offset] = 1;
    rawCells[offset + 4] = 1;
  }
  const commit = vi.fn();
  const postMessage = vi.fn(({ params, reply }: {
    params: CaptureRequest;
    reply: MessagePort;
  }) => {
    reply.postMessage(captureAutoPaint(params));
    reply.close();
  });
  const board = { boardWidth: 400, boardHeight: 200 };
  const deps = {
    stateRef: { current: { ...board, boardLoaded: true, user: { id: 1, faction_id: 1 } } },
    buffersRef: { current: { ...board, rawCells } },
    logicWorkerRef: { current: { postMessage } },
    autoPaintEditActiveRef: { current: true },
    autoPaintSavingRef: { current: false },
    autoPaintSpacePanRef: { current: false },
    autoPaintEditToolRef: { current: 'capture' },
    autoPaintCaptureSelectModeRef: { current: 'cluster' },
    autoPaintCaptureColorModeRef: { current: 'faction' },
    autoPaintDraftRef: { current: { targets: { rects: [], cells: [] } } },
    commitAutoPaintTargetsChange: commit,
    addToast: vi.fn(),
  } as unknown as AutoPaintPointerDeps;
  const cleared = vi.spyOn(globalThis, 'clearTimeout');
  try {
    handleAutoPaintClick(deps, { x: 0, y: 199 });
    const { params } = postMessage.mock.calls[0][0];
    expect(params.snapshot).toBeNull();
    expect(params.cluster).toMatchObject({ x: 0, y: 199, factionId: 1 });
    expect(captureAutoPaint(params)).toMatchObject({ capturedCells: 300 });
    deps.autoPaintDraftRef.current = null;
    await vi.waitFor(() => expect(cleared).toHaveBeenCalled());
    expect(commit).not.toHaveBeenCalled();
    expect(deps.addToast).not.toHaveBeenCalled();
  } finally {
    cleared.mockRestore();
  }
});

it('四隅の角ハンドルで一軸だけ移動して確定しても他軸が伸びず、盤端でも正確に戻る', () => {
  const canvasRect = { left: 0, top: 0, width: 200, height: 200 };
  const cam = { cx: 10, cy: 10, zoom: 10 };
  const screenToBoard = (clientX: number, clientY: number) => ({
    x: Math.floor((clientX - canvasRect.width * 0.5) / cam.zoom + cam.cx),
    y: Math.floor((clientY - canvasRect.height * 0.5) / cam.zoom + cam.cy),
  });
  const boardToScreen = (bx: number, by: number) => ({
    clientX: (bx - cam.cx) * cam.zoom + canvasRect.width * 0.5,
    clientY: (by - cam.cy) * cam.zoom + canvasRect.height * 0.5,
  });
  const renderer = { screenToBoard, camera: cam } as unknown as BoardGLRenderer;

  const cases: Array<{
    name: string;
    orig: { x1: number; y1: number; x2: number; y2: number };
    downBoard: [number, number];
    moveBoard: [number, number];
    expected: { x1: number; y1: number; x2: number; y2: number };
  }> = [
    {
      name: 'se X軸のみ +2',
      orig: { x1: 5, y1: 5, x2: 8, y2: 7 },
      downBoard: [9, 8], // 外縁ハンドルちょうど
      moveBoard: [11, 8],
      expected: { x1: 5, y1: 5, x2: 10, y2: 7 },
    },
    {
      name: 'ne Y軸のみ -2',
      orig: { x1: 5, y1: 5, x2: 8, y2: 7 },
      downBoard: [9, 5],
      moveBoard: [9, 3],
      expected: { x1: 5, y1: 3, x2: 8, y2: 7 },
    },
    {
      name: 'sw X軸のみ -2',
      orig: { x1: 5, y1: 5, x2: 8, y2: 7 },
      downBoard: [5, 8],
      moveBoard: [3, 8],
      expected: { x1: 3, y1: 5, x2: 8, y2: 7 },
    },
    {
      name: 'nw Y軸のみ +1',
      orig: { x1: 5, y1: 5, x2: 8, y2: 7 },
      downBoard: [5, 5],
      moveBoard: [5, 6],
      expected: { x1: 5, y1: 6, x2: 8, y2: 7 },
    },
    {
      name: '盤端 se 外縁から X軸のみ -2 縮小',
      orig: { x1: 15, y1: 15, x2: 19, y2: 19 },
      downBoard: [20, 20],
      moveBoard: [18, 20],
      expected: { x1: 15, y1: 15, x2: 17, y2: 19 },
    },
  ];

  for (const tc of cases) {
    const commit = vi.fn();
    const draft = { targets: { rects: [{ ...tc.orig }], cells: [] } };
    const deps = {
      rendererRef: { current: renderer },
      stateRef: { current: { boardWidth: 20, boardHeight: 20, boardLoaded: true } },
      autoPaintEditActiveRef: { current: true },
      autoPaintSavingRef: { current: false },
      autoPaintSpacePanRef: { current: false },
      autoPaintEditToolRef: { current: 'rect' },
      autoPaintDraftRef: { current: draft },
      autoPaintSelectedRectIndexRef: { current: 0 },
      autoPaintRectTransformRef: { current: null },
      autoPaintRectDragRef: { current: { active: false, pointerId: -1, startX: 0, startY: 0, curX: 0, curY: 0 } },
      autoPaintCellStrokeRef: { current: { active: false, pointerId: -1 } },
      timelapseModeRef: { current: false },
      setAutoPaintSelectedRectIndex: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      addToast: vi.fn(),
      commitAutoPaintTargetsChange: commit,
      hitTestSelectedAutoPaintRectHandle: (cx: number, cy: number) =>
        hitTestRectHandle(draft.targets.rects[0], cx, cy, canvasRect, cam),
      computeTransformedAutoPaintRect: computeTransformedRect,
    } as unknown as AutoPaintPointerDeps;

    const downPt = boardToScreen(tc.downBoard[0], tc.downBoard[1]);
    const movePt = boardToScreen(tc.moveBoard[0], tc.moveBoard[1]);
    const downEv = { pointerId: 1, pointerType: 'mouse', altKey: false, shiftKey: false, ...downPt } as PointerEvent;
    const moveEv = { pointerId: 1, pointerType: 'mouse', ...movePt } as PointerEvent;
    const upEv = { pointerId: 1, pointerType: 'mouse', ...movePt } as PointerEvent;

    Object.assign(renderer, { cameraVersion: 1 });
    expect(handleAutoPaintPointerDown(deps, downEv, false)).toBe(true);
    handleAutoPaintPointerMove(deps, moveEv, renderer);
    Object.assign(renderer, { cameraVersion: 2 });
    expect(handleAutoPaintPointerUp(deps, upEv)).toBe(true);
    expect(commit).not.toHaveBeenCalled();
    expect(deps.autoPaintRectTransformRef.current).toBeNull();
    expect(handleAutoPaintPointerDown(deps, downEv, false), tc.name).toBe(true);
    expect(handleAutoPaintPointerMove(deps, moveEv, renderer), tc.name).toBe(true);
    expect(handleAutoPaintPointerUp(deps, upEv), tc.name).toBe(true);
    expect(commit, tc.name).toHaveBeenCalledTimes(1);
    expect(commit.mock.calls[0][0].rects[0], tc.name).toEqual(tc.expected);
  }
});

it('上限いっぱいの矩形と同じ座標を別色でドラッグ確定すると上限超過にならず色だけ更新できる', () => {
  const commit = vi.fn();
  const addToast = vi.fn();
  const draft = {
    targets: {
      rects: [{ x1: 0, y1: 0, x2: 249, y2: 199, color_id: 1 }], // 50,000マス（上限いっぱい）
      cells: [],
    },
  };
  const deps = {
    rendererRef: { current: { screenToBoard: () => ({ x: 249, y: 199 }) } },
    stateRef: { current: { boardWidth: 300, boardHeight: 300, boardLoaded: true } },
    autoPaintEditActiveRef: { current: true },
    autoPaintSavingRef: { current: false },
    autoPaintSpacePanRef: { current: false },
    autoPaintEditToolRef: { current: 'rect' },
    autoPaintDraftRef: { current: draft },
    autoPaintBrushColorRef: { current: 5 },
    autoPaintSelectedRectIndexRef: { current: 0 },
    autoPaintRectTransformRef: { current: null },
    autoPaintRectDragRef: {
      current: {
        active: true,
        kind: 'rect',
        pointerId: 1,
        startX: 0,
        startY: 0,
        curX: 249,
        curY: 199,
        moved: true,
      },
    },
    autoPaintCellStrokeRef: { current: { active: false, pointerId: -1 } },
    setAutoPaintSelectedRectIndex: vi.fn(),
    requestOverlayRedraw: vi.fn(),
    addToast,
    commitAutoPaintTargetsChange: commit,
  } as unknown as AutoPaintPointerDeps;

  expect(handleAutoPaintPointerUp(deps, { pointerId: 1 } as PointerEvent)).toBe(true);
  expect(commit).toHaveBeenCalledTimes(1);
  expect(commit.mock.calls[0][0].rects).toEqual([{ x1: 0, y1: 0, x2: 249, y2: 199, color_id: 5 }]);
  expect(addToast).toHaveBeenCalledWith(expect.stringContaining('色を更新'), 'success');
});

it('移動中に矩形が削除されて別矩形が繰り上がっても上書き・Undo巻き戻しを行わない', () => {
  const rectA = { x1: 1, y1: 1, x2: 3, y2: 3, color_id: 2 };
  const rectB = { x1: 10, y1: 10, x2: 12, y2: 12, color_id: 4 };

  // rectA(index 0) が削除されて rectB が index 0 に繰り上がった状態
  const res = resolveTransformedAutoPaintRectCommit(
    [rectB],
    0,
    rectA,
    { x1: 2, y1: 2, x2: 4, y2: 4, color_id: 2 }
  );
  expect(res).toEqual({ kind: 'unchanged' });

  // 下書き版が変わった状態での pointerup でも確定されない
  const origDraft = { targets: { rects: [rectA, rectB], cells: [] } };
  const afterDeleteDraft = { targets: { rects: [rectB], cells: [] } };
  const commit = vi.fn();
  const deps = {
    autoPaintDraftRef: { current: afterDeleteDraft },
    autoPaintRectTransformRef: {
      current: {
        active: true,
        pointerId: 1,
        rectIndex: 0,
        mode: 'move',
        startX: 2,
        startY: 2,
        origRect: { ...rectA },
        curRect: { x1: 2, y1: 2, x2: 4, y2: 4, color_id: 2 },
        origDraft,
        origTargetsSnapshot: { rects: [rectA, rectB], cells: [] },
        moved: true,
      },
    },
    autoPaintRectDragRef: { current: null },
    autoPaintCellStrokeRef: { current: null },
    commitAutoPaintTargetsChange: commit,
    requestOverlayRedraw: vi.fn(),
    addToast: vi.fn(),
  } as unknown as AutoPaintPointerDeps;

  expect(handleAutoPaintPointerUp(deps, { pointerId: 1 } as PointerEvent)).toBe(true);
  expect(commit).not.toHaveBeenCalled();
  expect(deps.autoPaintRectTransformRef.current).toBeNull();
});

it('同じ下書きのキャプチャ処理中は isAutoPaintCapturePending が true となり完了後に false に戻る', async () => {
  const rawCells = new Uint8Array(10 * 10 * 8);
  rawCells[0] = 1;
  rawCells[4] = 1;
  let capturedReply: MessagePort | null = null;
  let capturedParams: CaptureRequest | null = null;
  const postMessage = vi.fn(({ params, reply }: { params: CaptureRequest; reply: MessagePort }) => {
    capturedParams = params;
    capturedReply = reply;
  });
  const draft = { targets: { rects: [], cells: [] } };
  const commit = vi.fn();
  const deps = {
    stateRef: { current: { boardWidth: 10, boardHeight: 10, boardLoaded: true, user: { id: 1, faction_id: 1 } } },
    buffersRef: { current: { boardWidth: 10, boardHeight: 10, rawCells } },
    logicWorkerRef: { current: { postMessage } },
    autoPaintEditActiveRef: { current: true },
    autoPaintSavingRef: { current: false },
    autoPaintSpacePanRef: { current: false },
    autoPaintEditToolRef: { current: 'capture' },
    autoPaintCaptureSelectModeRef: { current: 'cluster' },
    autoPaintCaptureColorModeRef: { current: 'faction' },
    autoPaintDraftRef: { current: draft },
    commitAutoPaintTargetsChange: commit,
    addToast: vi.fn(),
  } as unknown as AutoPaintPointerDeps;

  expect(isAutoPaintCapturePending(draft as never)).toBe(false);
  handleAutoPaintClick(deps, { x: 0, y: 0 });
  expect(isAutoPaintCapturePending(draft as never)).toBe(true);

  capturedReply!.postMessage(captureAutoPaint(capturedParams!));
  capturedReply!.close();
  await vi.waitFor(() => expect(isAutoPaintCapturePending(draft as never)).toBe(false));
  expect(commit).toHaveBeenCalledTimes(1);
});

it('タッチ1本目で自動塗り消去/変更した直後に未移動でピンチへ移ると下書きと履歴を復元する', () => {
  const origTargets = { rects: [{ x1: 1, y1: 1, x2: 3, y2: 3 }], cells: [{ x: 5, y: 5 }] };
  const draft = { targets: origTargets };
  const commit = vi.fn();
  const syncHistory = vi.fn();
  const finishStroke = vi.fn();
  const setSelIdx = vi.fn();
  const deps = {
    stateRef: { current: { boardWidth: 10, boardHeight: 10, boardLoaded: true, user: { id: 1, faction_id: 1 } } },
    rendererRef: { current: { screenToBoard: () => ({ x: 2, y: 2 }) } },
    timelapseModeRef: { current: false },
    autoPaintEditActiveRef: { current: true },
    autoPaintSavingRef: { current: false },
    autoPaintEditToolRef: { current: 'erase' },
    autoPaintSpacePanRef: { current: false },
    autoPaintDraftRef: { current: draft },
    autoPaintSelectedRectIndexRef: { current: 0 },
    autoPaintRectDragRef: { current: null },
    autoPaintRectTransformRef: { current: null },
    autoPaintCellStrokeRef: { current: null },
    autoPaintUndoStackRef: { current: [] },
    autoPaintRedoStackRef: { current: [] },
    setAutoPaintSelectedRectIndex: setSelIdx,
    syncAutoPaintHistoryCounts: syncHistory,
    commitAutoPaintTargetsChange: commit,
    finishAutoPaintCellStroke: finishStroke,
    applyAutoPaintEraseAt: vi.fn(() => ({ changed: true, erasedKind: 'rect' as const })),
    addToast: vi.fn(),
  } as unknown as AutoPaintPointerDeps;

  // タッチ1本目で消去が発生
  const handled = handleAutoPaintPointerDown(
    deps,
    { pointerId: 1, pointerType: 'touch', clientX: 20, clientY: 20, altKey: false } as PointerEvent,
    false
  );
  expect(handled).toBe(true);
  expect(deps.autoPaintCellStrokeRef.current?.mutated).toBe(true);

  // 未移動のまま2本目の指でピンチに移行 → 下書きを復元し、Undo履歴は積まない
  interruptAutoPaintForPinch(deps);
  expect(commit).toHaveBeenCalledWith(origTargets, { pushUndo: false });
  expect(deps.autoPaintUndoStackRef.current).toHaveLength(0);
  expect(syncHistory).not.toHaveBeenCalled();
  expect(finishStroke).not.toHaveBeenCalled();
  expect(setSelIdx).toHaveBeenCalledWith(0);
});

it('タッチ1本目の仮編集中に別操作で下書きが変わった後のピンチでは変更結果を上書きしない', () => {
  const origTargets = { rects: [{ x1: 1, y1: 1, x2: 3, y2: 3 }], cells: [{ x: 5, y: 5 }] };
  const afterStrokeTargets = { rects: [], cells: [{ x: 5, y: 5 }] };
  const afterUndoTargets = { rects: [{ x1: 1, y1: 1, x2: 3, y2: 3 }], cells: [] };
  const draft = { targets: origTargets };
  const commit = vi.fn();
  const deps = {
    stateRef: { current: { boardWidth: 10, boardHeight: 10, boardLoaded: true, user: { id: 1, faction_id: 1 } } },
    rendererRef: { current: { screenToBoard: () => ({ x: 2, y: 2 }) } },
    timelapseModeRef: { current: false },
    autoPaintEditActiveRef: { current: true },
    autoPaintSavingRef: { current: false },
    autoPaintEditToolRef: { current: 'erase' },
    autoPaintSpacePanRef: { current: false },
    autoPaintDraftRef: { current: draft },
    autoPaintSelectedRectIndexRef: { current: 0 },
    autoPaintRectDragRef: { current: null },
    autoPaintRectTransformRef: { current: null },
    autoPaintCellStrokeRef: { current: null },
    autoPaintUndoStackRef: { current: [] },
    autoPaintRedoStackRef: { current: [] },
    setAutoPaintSelectedRectIndex: vi.fn(),
    syncAutoPaintHistoryCounts: vi.fn(),
    commitAutoPaintTargetsChange: commit,
    finishAutoPaintCellStroke: vi.fn(),
    applyAutoPaintEraseAt: vi.fn(() => {
      deps.autoPaintDraftRef.current = { targets: afterStrokeTargets } as never;
      return { changed: true, erasedKind: 'rect' as const };
    }),
    addToast: vi.fn(),
  } as unknown as AutoPaintPointerDeps;

  handleAutoPaintPointerDown(
    deps,
    { pointerId: 1, pointerType: 'touch', clientX: 20, clientY: 20, altKey: false } as PointerEvent,
    false
  );
  // 1本目押下後に外部操作（Undo等）で下書きが差し替わった状況を再現
  deps.autoPaintDraftRef.current = { targets: afterUndoTargets } as never;

  // 2本目の指でピンチへ移行しても afterUndoTargets を origTargets で上書きしない
  interruptAutoPaintForPinch(deps);
  expect(commit).not.toHaveBeenCalled();
});

it('キャプチャ範囲ドラッグ中は保存抑止対象となり、保存中は解放やクリックでも新たな取り込みを始めない', () => {
  const rawCells = new Uint8Array(10 * 10 * 8);
  rawCells.set([1, 1, 0, 0, 1, 0], (2 * 10 + 2) * 8);
  const draft = { targets: { rects: [], cells: [] } };
  const postMessage = vi.fn();
  const deps = {
    stateRef: { current: { boardWidth: 10, boardHeight: 10, boardLoaded: true, user: { id: 1, faction_id: 1 } } },
    buffersRef: { current: { boardWidth: 10, boardHeight: 10, rawCells } },
    rendererRef: { current: { screenToBoard: () => ({ x: 2, y: 2 }) } },
    logicWorkerRef: { current: { postMessage } },
    timelapseModeRef: { current: false },
    autoPaintEditActiveRef: { current: true },
    autoPaintSavingRef: { current: false },
    autoPaintSpacePanRef: { current: false },
    autoPaintEditToolRef: { current: 'capture' },
    autoPaintCaptureSelectModeRef: { current: 'rect' },
    autoPaintCaptureColorModeRef: { current: 'faction' },
    autoPaintCaptureMergeModeRef: { current: 'merge' },
    autoPaintDraftRef: { current: draft },
    autoPaintSelectedRectIndexRef: { current: null },
    setAutoPaintSelectedRectIndex: vi.fn(),
    autoPaintRectDragRef: { current: null },
    autoPaintRectTransformRef: { current: null },
    autoPaintCellStrokeRef: { current: null },
    requestOverlayRedraw: vi.fn(),
    commitAutoPaintTargetsChange: vi.fn(),
    addToast: vi.fn(),
  } as unknown as AutoPaintPointerDeps;

  // 順序1: キャプチャ範囲をドラッグ開始すると Worker 依頼前でも保存抑止判定が true になる
  const started = handleAutoPaintPointerDown(
    deps,
    { pointerId: 1, pointerType: 'touch', clientX: 20, clientY: 20, altKey: false } as PointerEvent,
    false
  );
  expect(started).toBe(true);
  expect(isAutoPaintCaptureBusy(draft as never, deps.autoPaintRectDragRef.current)).toBe(true);
  expect(
    isAutoPaintCaptureBusy(draft as never, { active: true, kind: 'rect' })
  ).toBe(false);

  // 順序2: 保存中になった後にキャプチャ範囲を離しても新たな取り込みは開始されない
  deps.autoPaintSavingRef.current = true;
  expect(
    handleAutoPaintPointerUp(
      deps,
      { pointerId: 1, clientX: 40, clientY: 40 } as PointerEvent
    )
  ).toBe(true);
  expect(deps.autoPaintRectDragRef.current).toBeNull();
  expect(postMessage).not.toHaveBeenCalled();

  // 保存中の塊キャプチャクリックでも取り込みを始めない
  deps.autoPaintCaptureSelectModeRef.current = 'cluster';
  expect(handleAutoPaintClick(deps, { x: 2, y: 2 })).toBe(true);
  expect(postMessage).not.toHaveBeenCalled();
});

it.each(['rect', 'move', 'capture', 'replace'])('%s は視点が変わった場合だけ確定を取り消す', async mode => {
  const rawCells = new Uint8Array(20 * 20 * 8);
  rawCells.set([1, 7, 0, 0, 1, 0], (3 * 20 + 3) * 8);
  const renderer = { cameraVersion: 1, screenToBoard: (x: number, y: number) => ({ x, y }) } as unknown as BoardGLRenderer;
  const draft = { targets: { cells: [], rects: [{ x1: 1, x2: 4, y1: 1, y2: 4 }] } };
  const commit = vi.fn();
  const postMessage = vi.fn(({ params, reply }: { params: CaptureRequest; reply: MessagePort }) => {
    reply.postMessage(captureAutoPaint(params));
    reply.close();
  });
  const board = { boardWidth: 20, boardHeight: 20 };
  const deps = {
    logicWorkerRef: { current: { postMessage } }, rendererRef: { current: renderer }, buffersRef: { current: { ...board, rawCells } },
    stateRef: { current: { ...board, boardLoaded: true, user: { faction_id: 1 } } },
    autoPaintEditActiveRef: { current: true }, autoPaintSavingRef: { current: false },
    autoPaintSpacePanRef: { current: false }, autoPaintBrushColorRef: { current: null },
    autoPaintEditToolRef: { current: mode === 'rect' || mode === 'move' ? 'rect' : 'capture' },
    autoPaintCaptureSelectModeRef: { current: 'rect' }, autoPaintCaptureColorModeRef: { current: 'colors' },
    autoPaintCaptureMergeModeRef: { current: mode === 'replace' ? 'replace' : 'merge' },
    autoPaintDraftRef: { current: draft }, autoPaintSelectedRectIndexRef: { current: mode === 'move' ? 0 : null },
    autoPaintRectTransformRef: { current: null }, autoPaintRectDragRef: { current: null },
    autoPaintCellStrokeRef: { current: null }, timelapseModeRef: { current: false },
    setAutoPaintSelectedRectIndex: vi.fn(), requestOverlayRedraw: vi.fn(), addToast: vi.fn(),
    commitAutoPaintTargetsChange: commit, hitTestSelectedAutoPaintRectHandle: () => null,
    computeTransformedAutoPaintRect: computeTransformedRect,
  } as unknown as AutoPaintPointerDeps;
  const event = (n: number) => ({ clientX: n, clientY: n, pointerId: 1, pointerType: 'mouse' } as PointerEvent);
  for (const changed of [true, false]) {
    handleAutoPaintPointerDown(deps, event(2), false);
    handleAutoPaintPointerMove(deps, event(6), renderer);
    if (changed) Object.assign(renderer, { cameraVersion: 2 });
    handleAutoPaintPointerUp(deps, event(6));
    if (mode === 'capture' || mode === 'replace') {
      expect(postMessage).toHaveBeenCalledTimes(changed ? 0 : 1);
      if (!changed) await vi.waitFor(() => expect(commit).toHaveBeenCalledOnce());
    }
    expect(commit).toHaveBeenCalledTimes(changed ? 0 : 1);
    expect(deps.autoPaintRectDragRef.current).toBeNull();
    expect(deps.autoPaintRectTransformRef.current).toBeNull();
  }
});

it.each(['cell', 'erase'])('%s は盤外移動を端に投影せず再進入までを一履歴にする', tool => {
  const renderer = { cameraVersion: 1, screenToBoard: (x: number, y: number) => ({ x, y }) } as BoardGLRenderer;
  const touched: number[][] = [];
  const deps = {
    rendererRef: { current: renderer },
    stateRef: { current: { boardWidth: 32, boardHeight: 32, boardLoaded: true } },
    autoPaintEditActiveRef: { current: true }, autoPaintSavingRef: { current: false },
    autoPaintSpacePanRef: { current: false }, autoPaintEditToolRef: { current: tool },
    autoPaintDraftRef: { current: { targets: { rects: [], cells: [] } } },
    autoPaintSelectedRectIndexRef: { current: null }, autoPaintBrushColorRef: { current: null },
    autoPaintRectTransformRef: { current: null }, autoPaintRectDragRef: { current: null },
    autoPaintCellStrokeRef: { current: null }, timelapseModeRef: { current: false },
    autoPaintUndoStackRef: { current: [] }, autoPaintRedoStackRef: { current: [] },
    syncAutoPaintHistoryCounts: vi.fn(), finishAutoPaintCellStroke: vi.fn(),
    hitTestSelectedAutoPaintRectHandle: () => null,
    applyAutoPaintEraseAt(x: number, y: number) { touched.push([x, y]); return { changed: true }; },
    applyAutoPaintCellStrokeBatch(points: {x:number; y:number}[]) {
      for (const { x, y } of points) touched.push([x, y]);
      return { changed: true };
    },
  } as unknown as AutoPaintPointerDeps;
  const ev = (clientX: number, clientY: number) => ({ clientX, clientY, pointerId: 1, pointerType: 'mouse' } as PointerEvent);
  handleAutoPaintPointerDown(deps, ev(0, 2), false);
  handleAutoPaintPointerMove(deps, ev(-2, 2), renderer);
  handleAutoPaintPointerMove(deps, ev(-2, 20), renderer);
  expect(touched).toEqual([[0, 2]]);
  handleAutoPaintPointerMove(deps, ev(2, 24), renderer);
  handleAutoPaintPointerMove(deps, ev(4, 24), renderer);
  handleAutoPaintPointerUp(deps, ev(4, 24));
  expect(touched).toEqual([[0, 2], [0, 22], [1, 23], [2, 24], [3, 24], [4, 24]]);
  expect(deps.autoPaintUndoStackRef.current).toHaveLength(1);
  expect(deps.finishAutoPaintCellStroke).toHaveBeenCalledOnce();
});
