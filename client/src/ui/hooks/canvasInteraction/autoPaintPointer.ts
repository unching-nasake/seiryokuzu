import { captureBoardId } from '../../../shared/sab';
import type { ClusterSource } from '../../../workers/captureAutoPaint';
import { Dispatch, StateUpdater } from 'preact/hooks';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import {
  AutoPaintCaptureColorMode,
  AutoPaintCaptureLimitReason,
  AutoPaintCaptureMergeMode,
  AutoPaintCaptureSelectMode,
  AutoPaintEditTool,
  AutoPaintRectHandle,
  calcProjectedTransformedRectsArea,
  calcProjectedUpsertRectsArea,
  type CaptureAutoPaintTargetsResult,
  cloneAutoPaintTargets,
  findTopAutoPaintRectAt,
  MAX_AUTO_PAINT_CELLS,
  MAX_AUTO_PAINT_RECTS,
  MAX_AUTO_PAINT_TOTAL_CELLS,
  OwnedColorGridSnapshot,
  pushAutoPaintUndo,
  rasterizeLine,
  scanOwnedColorsInRect,
  trimOwnedColorGrid,
  upsertAutoPaintRect,
} from '../../../shared/autoPaint';
import { clampRectToBoard } from '../../../shared/multiPaint';
import {
  CELL_BYTES,
  AutoPaintDraft,
  AutoPaintRect,
  AutoPaintTargets,
  UserProfile,
} from '../../../shared/protocol';
import { sabTrySnapshotRead, SharedBoardBuffers } from '../../../shared/sab';
import { playSelectSound } from '../../../shared/sound';
import {
  AutoPaintCellStrokeState,
  AutoPaintRectDragState,
  AutoPaintRectTransformState,
} from '../useAutoPaintEditor';
import { AddToastFn, RefBox } from '../useNotificationController';

// 呼び出し側で盤面内に切り詰めた矩形だけをコピーし、再試行でも同じ領域を使う。
export function captureOwnedRect(
  buf: SharedBoardBuffers, myFid: number,
  x1: number, y1: number, x2: number, y2: number,
  mode: AutoPaintCaptureColorMode
): OwnedColorGridSnapshot | null | undefined {
  if (!buf.ctrl) {
    return trimOwnedColorGrid(scanOwnedColorsInRect(
      buf.rawCells, buf.boardWidth, myFid, x1, y1, x2, y2, mode, buf.boardHeight
    ));
  }
  const width = x2 - x1 + 1;
  const height = y2 - y1 + 1;
  const stride = width * CELL_BYTES;
  const bytes = new Uint8Array(stride * height);
  const snap = sabTrySnapshotRead(buf.ctrl, () => {
    for (let row = 0; row < height; row++) {
      const offset = ((y1 + row) * buf.boardWidth + x1) * CELL_BYTES;
      bytes.set(buf.rawCells.subarray(offset, offset + stride), row * stride);
    }
  }, 4);
  if (!snap.ok) return undefined;
  const grid = trimOwnedColorGrid(scanOwnedColorsInRect(
    bytes, width, myFid, 0, 0, width - 1, height - 1, mode, height
  ));
  if (grid) {
    grid.minX += x1;
    grid.minY += y1;
  }
  return grid;
}

export interface AutoPaintPointerDeps {
  logicWorkerRef: RefBox<Worker | null>;
  rendererRef: RefBox<BoardGLRenderer | null>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    boardLoaded: boolean;
    user: UserProfile | null;
  }>;
  timelapseModeRef: RefBox<boolean>;
  autoPaintEditActiveRef: RefBox<boolean>;
  autoPaintSavingRef: RefBox<boolean>;
  autoPaintEditToolRef: RefBox<AutoPaintEditTool>;
  autoPaintSpacePanRef: RefBox<boolean>;
  autoPaintDraftRef: RefBox<AutoPaintDraft | null>;
  autoPaintBrushColorRef: RefBox<number | null>;
  autoPaintCaptureColorModeRef: RefBox<AutoPaintCaptureColorMode>;
  autoPaintCaptureMergeModeRef: RefBox<AutoPaintCaptureMergeMode>;
  autoPaintCaptureSelectModeRef: RefBox<AutoPaintCaptureSelectMode>;
  autoPaintSelectedRectIndexRef: RefBox<number | null>;
  autoPaintRectDragRef: RefBox<AutoPaintRectDragState | null>;
  autoPaintRectTransformRef: RefBox<AutoPaintRectTransformState | null>;
  autoPaintCellStrokeRef: RefBox<AutoPaintCellStrokeState | null>;
  autoPaintUndoStackRef: RefBox<AutoPaintTargets[]>;
  autoPaintRedoStackRef: RefBox<AutoPaintTargets[]>;
  setAutoPaintSelectedRectIndex: Dispatch<StateUpdater<number | null>>;
  setAutoPaintHoverHandle: Dispatch<StateUpdater<AutoPaintRectHandle | null>>;
  syncAutoPaintHistoryCounts: () => void;
  commitAutoPaintTargetsChange: (
    nextTargets: AutoPaintTargets,
    opts?: { pushUndo?: boolean; prevSnapshot?: AutoPaintTargets }
  ) => void;
  hitTestSelectedAutoPaintRectHandle: (
    clientX: number,
    clientY: number,
    isTouch?: boolean
  ) => AutoPaintRectHandle | null;
  computeTransformedAutoPaintRect: (
    tr: {
      mode: 'move' | AutoPaintRectHandle;
      startX: number;
      startY: number;
      origRect: AutoPaintRect;
    },
    curBx: number,
    curBy: number,
    boardWidth: number,
    boardHeight?: number
  ) => AutoPaintRect;
  applyAutoPaintCellStrokeBatch: (
    points: ReadonlyArray<{ x: number; y: number }>,
    mode: 'paint' | 'remove'
  ) => { changed: boolean; hitLimit: boolean };
  finishAutoPaintCellStroke: () => void;
  pickAutoPaintBrushAt: (bx: number, by: number) => void;
  applyAutoPaintEraseAt: (
    bx: number,
    by: number,
    rectsAllowed?: boolean,
    pushUndo?: boolean
  ) => { changed: boolean; erasedKind: 'cell' | 'rect' | null };
  requestOverlayRedraw: () => void;
  addToast: AddToastFn;
}

export type TransformedAutoPaintRectCommitResult =
  | { kind: 'unchanged' }
  | { kind: 'area_exceeded' }
  | {
      kind: 'commit';
      nextRects: AutoPaintRect[];
      mergedDuplicate: boolean;
      newSelectedIndex: number;
    };

/** 矩形の移動・リサイズ確定結果（重複統合・選択インデックス補正・面積上限判定）を計算する */
export function resolveTransformedAutoPaintRectCommit(
  rects: readonly AutoPaintRect[],
  rectIndex: number,
  origRect: AutoPaintRect,
  nextRect: AutoPaintRect,
  maxTotalCells: number = MAX_AUTO_PAINT_TOTAL_CELLS
): TransformedAutoPaintRectCommitResult {
  if (rectIndex < 0 || rectIndex >= rects.length) {
    return { kind: 'unchanged' };
  }
  const currentRect = rects[rectIndex];
  if (
    currentRect.x1 !== origRect.x1 ||
    currentRect.y1 !== origRect.y1 ||
    currentRect.x2 !== origRect.x2 ||
    currentRect.y2 !== origRect.y2 ||
    (currentRect.color_id ?? null) !== (origRect.color_id ?? null)
  ) {
    return { kind: 'unchanged' };
  }
  const changed =
    nextRect.x1 !== origRect.x1 ||
    nextRect.y1 !== origRect.y1 ||
    nextRect.x2 !== origRect.x2 ||
    nextRect.y2 !== origRect.y2;
  if (!changed) {
    return { kind: 'unchanged' };
  }
  const nx1 = Math.min(nextRect.x1, nextRect.x2);
  const nx2 = Math.max(nextRect.x1, nextRect.x2);
  const ny1 = Math.min(nextRect.y1, nextRect.y2);
  const ny2 = Math.max(nextRect.y1, nextRect.y2);
  const normalizedNextRect: AutoPaintRect = {
    ...nextRect,
    x1: nx1,
    y1: ny1,
    x2: nx2,
    y2: ny2,
  };
  const dupIdx = rects.findIndex((r, i) => {
    if (i === rectIndex) return false;
    return (
      Math.min(r.x1, r.x2) === nx1 &&
      Math.max(r.x1, r.x2) === nx2 &&
      Math.min(r.y1, r.y2) === ny1 &&
      Math.max(r.y1, r.y2) === ny2
    );
  });
  const nextRects =
    dupIdx >= 0
      ? rects
          .map((r, i) => (i === rectIndex ? normalizedNextRect : r))
          .filter((_, i) => i !== dupIdx)
      : rects.map((r, i) => (i === rectIndex ? normalizedNextRect : r));
  if (calcProjectedTransformedRectsArea(rects, rectIndex, normalizedNextRect) > maxTotalCells) {
    return { kind: 'area_exceeded' };
  }
  const newSelectedIndex =
    dupIdx >= 0 ? (dupIdx < rectIndex ? rectIndex - 1 : rectIndex) : rectIndex;
  return {
    kind: 'commit',
    nextRects,
    mergedDuplicate: dupIdx >= 0,
    newSelectedIndex,
  };
}

/** 進行中のセルストロークを履歴へ確定する（ピンチ中断・キャンセル・pointerup で共通） */
function finalizeAutoPaintCellStroke(
  deps: AutoPaintPointerDeps,
  cellStroke: AutoPaintCellStrokeState | null
): void {
  if (!cellStroke?.mutated) return;
  deps.autoPaintUndoStackRef.current = pushAutoPaintUndo(
    deps.autoPaintUndoStackRef.current,
    cellStroke.snapshotBefore
  );
  deps.autoPaintRedoStackRef.current = [];
  deps.syncAutoPaintHistoryCounts();
  deps.finishAutoPaintCellStroke();
}

// 同じ下書きに対する処理の重複と、編集後に届いた結果の上書きを防ぐ。
const pendingCaptures = new WeakSet<AutoPaintDraft>();

/** 指定した下書きに対する自動塗りキャプチャ処理が進行中か返す */
export function isAutoPaintCapturePending(draft: AutoPaintDraft | null): boolean {
  return draft !== null && pendingCaptures.has(draft);
}

/** キャプチャの Worker 処理中またはキャプチャ範囲のドラッグ選択中なら true */
export function isAutoPaintCaptureBusy(
  draft: AutoPaintDraft | null,
  rectDrag: Pick<AutoPaintRectDragState, 'active' | 'kind'> | null
): boolean {
  if (isAutoPaintCapturePending(draft)) return true;
  return Boolean(rectDrag && rectDrag.active && rectDrag.kind === 'capture');
}
function applyCaptureSnapshotResult(
  deps: AutoPaintPointerDeps,
  curDraft: AutoPaintDraft,
  source: OwnedColorGridSnapshot | ClusterSource,
  colorMode: AutoPaintCaptureColorMode,
  mergeMode: AutoPaintCaptureMergeMode,
  replaceBounds: { x1: number; y1: number; x2: number; y2: number } | null
): void {
  const worker = deps.logicWorkerRef.current;
  const owner = deps.stateRef.current.user;
  if (!worker || !owner || deps.autoPaintSavingRef.current) return;
  if (pendingCaptures.has(curDraft)) {
    deps.addToast('キャプチャ処理中です', 'info');
    return;
  }
  const requestedBoard = deps.buffersRef.current;
  const requestedTerrain = requestedBoard?.terrainRev;
  pendingCaptures.add(curDraft);
  const { port1, port2 } = new MessageChannel();
  const finish = (result: CaptureAutoPaintTargetsResult | string | null) => {
    clearTimeout(timeout);
    port1.close();
    pendingCaptures.delete(curDraft);
    const user = deps.stateRef.current.user;
    if (deps.buffersRef.current !== requestedBoard || requestedTerrain !== requestedBoard?.terrainRev) return;
    if (deps.logicWorkerRef.current !== worker || deps.autoPaintDraftRef.current !== curDraft ||
        !deps.autoPaintEditActiveRef.current || deps.autoPaintSavingRef.current ||
        user?.id !== owner.id || user.faction_id !== owner.faction_id) return;
    if (typeof result === 'string') {
      deps.addToast(result, 'info');
      return;
    }
    if (!result) {
      deps.addToast('キャプチャ処理に失敗しました', 'error');
      return;
    }
    applyCaptureResult(deps, result, colorMode);
  };
  const timeout = setTimeout(() => finish(null), 30000);
  port1.onmessage = (event: MessageEvent<CaptureAutoPaintTargetsResult | string | null>) => finish(event.data);
  port1.onmessageerror = () => finish(null);
  try {
    const snapshot = 'colors' in source ? source : null;
    const cluster = 'rawCells' in source ? source : undefined;
    worker.postMessage({
      type: 'captureAutoPaint',
      params: { existingTargets: curDraft.targets, snapshot, cluster, colorMode, mergeMode, replaceBounds },
      reply: port2,
    }, snapshot ? [port2, snapshot.colors.buffer] : [port2]);
  } catch {
    port2.close();
    finish(null);
  }
}

function applyCaptureResult(
  deps: AutoPaintPointerDeps,
  res: CaptureAutoPaintTargetsResult,
  colorMode: AutoPaintCaptureColorMode
): void {
  const limitLabel = (reason: AutoPaintCaptureLimitReason): string => {
    if (reason === 'rects') return '矩形件数上限';
    if (reason === 'area') return '矩形面積上限';
    return '個別マス上限';
  };
  if (res.changed) {
    deps.commitAutoPaintTargetsChange(res.targets);
    playSelectSound();
    if (res.truncatedCells > 0) {
      const kept = res.capturedCells - res.truncatedCells;
      deps.addToast(
        `自領土 ${kept.toLocaleString()} マスをキャプチャしました（${limitLabel(res.limitReason)}のため ${res.truncatedCells.toLocaleString()} マスは省略）`,
        'info'
      );
    } else {
      const colorLabel = colorMode === 'colors' ? '色状態含む' : '勢力色';
      deps.addToast(
        `自領土 ${res.capturedCells.toLocaleString()} マス（${colorLabel}）をキャプチャしました（矩形 ${res.generatedRects} 件・個別マス ${res.generatedCells} 件）`,
        'success'
      );
    }
  } else if (res.truncatedCells > 0) {
    deps.addToast(
      `${limitLabel(res.limitReason)}に達しているためキャプチャできませんでした`,
      'error'
    );
  } else {
    deps.addToast(
      colorMode === 'colors'
        ? '選択範囲の自領土はすでに同じ色で登録されています'
        : '選択範囲の自領土はすでに登録されています',
      'info'
    );
  }
}

/** 2本指ピンチ開始時に直前のタッチ1本目由来の仮編集ストロークを巻き戻すべきか判定する */
export function shouldRollbackAutoPaintStrokeOnPinch(
  cellStroke: Pick<AutoPaintCellStrokeState, 'isTouch' | 'movedCell' | 'startedAt'>,
  nowMs: number
): boolean {
  return (
    Boolean(cellStroke.isTouch) &&
    !cellStroke.movedCell &&
    cellStroke.startedAt !== undefined &&
    nowMs - cellStroke.startedAt < 400
  );
}

/** ピンチ開始時に進行中の自動塗り編集ドラッグ・ストロークを中断する */
export function interruptAutoPaintForPinch(deps: AutoPaintPointerDeps): void {
  deps.autoPaintRectDragRef.current = null;
  if (deps.autoPaintRectTransformRef.current) {
    deps.autoPaintRectTransformRef.current = null;
  }
  const cellStroke = deps.autoPaintCellStrokeRef.current;
  deps.autoPaintCellStrokeRef.current = null;
  if (cellStroke && shouldRollbackAutoPaintStrokeOnPinch(cellStroke, performance.now())) {
    const targetsMatch =
      !cellStroke.expectedTargets ||
      deps.autoPaintDraftRef.current?.targets === cellStroke.expectedTargets;
    if (cellStroke.mutated && targetsMatch) {
      deps.commitAutoPaintTargetsChange(cloneAutoPaintTargets(cellStroke.snapshotBefore), {
        pushUndo: false,
      });
      if (cellStroke.prevSelectedRectIndex !== undefined) {
        deps.autoPaintSelectedRectIndexRef.current = cellStroke.prevSelectedRectIndex;
        deps.setAutoPaintSelectedRectIndex(cellStroke.prevSelectedRectIndex);
      }
    }
    return;
  }
  finalizeAutoPaintCellStroke(deps, cellStroke);
}

/** 自動塗りエディタの pointerdown を処理する。パンへフォールスルーしない場合 true を返す */
export function handleAutoPaintPointerDown(
  deps: AutoPaintPointerDeps,
  e: PointerEvent,
  isMiddleMouse: boolean
): boolean {
  if (isMiddleMouse || !deps.autoPaintEditActiveRef.current || deps.timelapseModeRef.current) {
    return false;
  }
  if (deps.autoPaintSavingRef.current) return true;
  const tool = deps.autoPaintEditToolRef.current;
  const spacePan = deps.autoPaintSpacePanRef.current;
  const renderer = deps.rendererRef.current;
  const bw = deps.stateRef.current.boardWidth;
  const bh = deps.stateRef.current.boardHeight;
  if (spacePan || tool === 'pan' || !renderer || bw <= 0 || bh <= 0) {
    return false;
  }

  const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
  const bx = Math.max(0, Math.min(bw - 1, rawPos.x));
  const by = Math.max(0, Math.min(bh - 1, rawPos.y));
  const inBoard = rawPos.x >= 0 && rawPos.x < bw && rawPos.y >= 0 && rawPos.y < bh;
  const curDraft = deps.autoPaintDraftRef.current;

  // Alt押下中（rect/cell/capture時）または erase ツール時は削除動作
  const effectiveErase = e.altKey && (tool === 'rect' || tool === 'cell' || tool === 'capture');
  if (tool === 'erase' || effectiveErase) {
    if (inBoard && curDraft) {
      const snapshot = cloneAutoPaintTargets(curDraft.targets);
      const prevSelectedRectIndex = deps.autoPaintSelectedRectIndexRef.current;
      const firstRes = deps.applyAutoPaintEraseAt(bx, by, true, false);
      deps.autoPaintCellStrokeRef.current = {
        active: true,
        pointerId: e.pointerId,
        mode: 'erase',
        visited: new Set([`${bx},${by}`]),
        cameraVersion: renderer.cameraVersion,
        lastX: bx,
        lastY: by,
        limitNotified: false,
        rectsAllowed: firstRes.erasedKind !== 'rect',
        snapshotBefore: snapshot,
        mutated: firstRes.changed,
        isTouch: e.pointerType !== 'mouse',
        startedAt: performance.now(),
        movedCell: false,
        prevSelectedRectIndex,
        expectedTargets: deps.autoPaintDraftRef.current?.targets,
      };
    }
    return true;
  }

  if (tool === 'capture') {
    if (deps.autoPaintSelectedRectIndexRef.current !== null) {
      deps.autoPaintSelectedRectIndexRef.current = null;
      deps.setAutoPaintSelectedRectIndex(null);
    }
    if (deps.autoPaintCaptureSelectModeRef.current === 'rect') {
      deps.autoPaintRectDragRef.current = {
        cameraVersion: renderer.cameraVersion,
        active: true,
        kind: 'capture',
        pointerId: e.pointerId,
        startX: rawPos.x,
        startY: rawPos.y,
        curX: rawPos.x,
        curY: rawPos.y,
        moved: false,
      };
      deps.requestOverlayRedraw();
      return true;
    }
    // 'cluster' 選択時はクリックでの塊抽出とドラッグでのマップパンを両立するため通常パン追跡へ流す
  }

  // 選択中矩形の四隅リサイズハンドル判定（矩形ツール中のみ）
  const hitHandle =
    tool === 'rect'
      ? deps.hitTestSelectedAutoPaintRectHandle(
          e.clientX,
          e.clientY,
          e.pointerType === 'touch' || e.pointerType === 'pen'
        )
      : null;
  const selIdx = deps.autoPaintSelectedRectIndexRef.current;
  if (
    tool === 'rect' &&
    hitHandle &&
    curDraft &&
    selIdx !== null &&
    selIdx >= 0 &&
    selIdx < curDraft.targets.rects.length
  ) {
    const origRect = curDraft.targets.rects[selIdx];
    deps.autoPaintRectTransformRef.current = {
      cameraVersion: renderer.cameraVersion,
      active: true,
      pointerId: e.pointerId,
      rectIndex: selIdx,
      mode: hitHandle,
      startX: rawPos.x,
      startY: rawPos.y,
      origRect: { ...origRect },
      curRect: { ...origRect },
      origDraft: curDraft,
      origTargetsSnapshot: cloneAutoPaintTargets(curDraft.targets),
      moved: false,
    };
    deps.requestOverlayRedraw();
    return true;
  }

  if (tool === 'eyedropper' && inBoard) {
    deps.pickAutoPaintBrushAt(bx, by);
    return true;
  }

  const effectiveRectMode = tool === 'rect' || (tool === 'cell' && e.shiftKey);
  if (effectiveRectMode) {
    // 既に選択中の矩形内部のドラッグ開始なら矩形移動へ
    if (
      tool === 'rect' &&
      !e.shiftKey &&
      curDraft &&
      selIdx !== null &&
      selIdx >= 0 &&
      selIdx < curDraft.targets.rects.length
    ) {
      const selRect = curDraft.targets.rects[selIdx];
      const rx1 = Math.min(selRect.x1, selRect.x2);
      const rx2 = Math.max(selRect.x1, selRect.x2);
      const ry1 = Math.min(selRect.y1, selRect.y2);
      const ry2 = Math.max(selRect.y1, selRect.y2);
      if (bx >= rx1 && bx <= rx2 && by >= ry1 && by <= ry2) {
        deps.autoPaintRectTransformRef.current = {
          cameraVersion: renderer.cameraVersion,
          active: true,
          pointerId: e.pointerId,
          rectIndex: selIdx,
          mode: 'move',
          startX: bx,
          startY: by,
          origRect: { ...selRect },
          curRect: { ...selRect },
          origDraft: curDraft,
          origTargetsSnapshot: cloneAutoPaintTargets(curDraft.targets),
          moved: false,
        };
        deps.requestOverlayRedraw();
        return true;
      }
    }

    deps.autoPaintRectDragRef.current = {
      cameraVersion: renderer.cameraVersion,
      active: true,
      kind: 'rect',
      pointerId: e.pointerId,
      startX: rawPos.x,
      startY: rawPos.y,
      curX: rawPos.x,
      curY: rawPos.y,
      moved: false,
    };
    deps.requestOverlayRedraw();
    return true;
  }

  if (tool === 'cell' && inBoard && curDraft) {
    const brushCid = deps.autoPaintBrushColorRef.current;
    const existing = curDraft.targets.cells.find((c) => c.x === bx && c.y === by);
    const strokeMode: 'paint' | 'remove' =
      existing && (existing.color_id ?? null) === brushCid ? 'remove' : 'paint';
    if (
      strokeMode === 'paint' &&
      !existing &&
      curDraft.targets.cells.length >= MAX_AUTO_PAINT_CELLS
    ) {
      deps.addToast(`個別マスは最大 ${MAX_AUTO_PAINT_CELLS} 件まで指定できます`, 'error');
      return true;
    }
    const snapshot = cloneAutoPaintTargets(curDraft.targets);
    const prevSelectedRectIndex = deps.autoPaintSelectedRectIndexRef.current;
    const firstRes = deps.applyAutoPaintCellStrokeBatch([{ x: bx, y: by }], strokeMode);
    deps.autoPaintCellStrokeRef.current = {
      active: true,
      pointerId: e.pointerId,
      mode: strokeMode,
      visited: new Set([`${bx},${by}`]),
      cameraVersion: renderer.cameraVersion,
      lastX: bx,
      lastY: by,
      limitNotified: firstRes.hitLimit,
      rectsAllowed: false,
      snapshotBefore: snapshot,
      mutated: firstRes.changed,
      isTouch: e.pointerType !== 'mouse',
      startedAt: performance.now(),
      movedCell: false,
      prevSelectedRectIndex,
      expectedTargets: deps.autoPaintDraftRef.current?.targets,
    };
    return true;
  }

  return false;
}

/** 自動塗りエディタの pointercancel を処理する */
export function cancelAutoPaintPointer(deps: AutoPaintPointerDeps, pointerId: number): void {
  if (deps.autoPaintRectTransformRef.current?.pointerId === pointerId) {
    deps.autoPaintRectTransformRef.current = null;
    deps.requestOverlayRedraw();
  }
  if (deps.autoPaintRectDragRef.current?.pointerId === pointerId) {
    deps.autoPaintRectDragRef.current = null;
    deps.requestOverlayRedraw();
  }
  if (deps.autoPaintCellStrokeRef.current?.pointerId === pointerId) {
    const cellStroke = deps.autoPaintCellStrokeRef.current;
    deps.autoPaintCellStrokeRef.current = null;
    finalizeAutoPaintCellStroke(deps, cellStroke);
  }
}

function discardStaleRectangle(deps: AutoPaintPointerDeps, pointerId: number) {
  for (const ref of [deps.autoPaintRectTransformRef, deps.autoPaintRectDragRef]) {
    const drag = ref.current;
    if (drag?.active && drag.pointerId === pointerId && drag.cameraVersion !== undefined &&
        drag.cameraVersion !== deps.rendererRef.current?.cameraVersion) {
      ref.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
  }
  return false;
}

/** 自動塗りエディタの pointermove を処理する。消費した場合 true を返す */
export function handleAutoPaintPointerMove(
  deps: AutoPaintPointerDeps,
  e: PointerEvent,
  renderer: BoardGLRenderer
): boolean {
  if (discardStaleRectangle(deps, e.pointerId)) return true;
  const rectTransform = deps.autoPaintRectTransformRef.current;
  if (rectTransform && rectTransform.active && rectTransform.pointerId === e.pointerId) {
    if (rectTransform.origDraft && deps.autoPaintDraftRef.current !== rectTransform.origDraft) {
      deps.autoPaintRectTransformRef.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
    const nextRect = deps.computeTransformedAutoPaintRect(
      rectTransform,
      rectTransform.mode === 'move' ? Math.max(0, Math.min(bw - 1, rawPos.x)) : rawPos.x,
      rectTransform.mode === 'move' ? Math.max(0, Math.min(bh - 1, rawPos.y)) : rawPos.y,
      bw,
      bh
    );
    if (
      nextRect.x1 !== rectTransform.curRect.x1 ||
      nextRect.y1 !== rectTransform.curRect.y1 ||
      nextRect.x2 !== rectTransform.curRect.x2 ||
      nextRect.y2 !== rectTransform.curRect.y2
    ) {
      rectTransform.curRect = nextRect;
      rectTransform.moved = true;
      deps.requestOverlayRedraw();
    }
    return true;
  }

  const rectDrag = deps.autoPaintRectDragRef.current;
  if (rectDrag && rectDrag.active && rectDrag.pointerId === e.pointerId) {
    const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
    if (rectDrag.curX !== rawPos.x || rectDrag.curY !== rawPos.y) {
      rectDrag.curX = rawPos.x;
      rectDrag.curY = rawPos.y;
      rectDrag.moved = true;
      deps.requestOverlayRedraw();
    }
    return true;
  }

  const cellStroke = deps.autoPaintCellStrokeRef.current;
  if (cellStroke && cellStroke.active && cellStroke.pointerId === e.pointerId) {
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
    const tx = Math.max(0, Math.min(bw - 1, rawPos.x));
    const ty = Math.max(0, Math.min(bh - 1, rawPos.y));
    if (bw > 0 && bh > 0) {
      if (tx !== cellStroke.lastX || ty !== cellStroke.lastY) {
        cellStroke.movedCell = true;
      }
      const pts = cellStroke.cameraVersion === renderer.cameraVersion
        ? rasterizeLine(cellStroke.lastX, cellStroke.lastY, tx, ty) : [{ x: tx, y: ty }];
      cellStroke.cameraVersion = renderer.cameraVersion;
      cellStroke.lastX = tx;
      cellStroke.lastY = ty;
      if (cellStroke.mode === 'erase') {
        for (const pt of pts) {
          if (pt.x < 0 || pt.x >= bw || pt.y < 0 || pt.y >= bh) continue;
          const key = `${pt.x},${pt.y}`;
          if (cellStroke.visited.has(key)) continue;
          cellStroke.visited.add(key);
          const eraseRes = deps.applyAutoPaintEraseAt(
            pt.x,
            pt.y,
            cellStroke.rectsAllowed,
            false
          );
          if (eraseRes.changed) {
            cellStroke.mutated = true;
            if (eraseRes.erasedKind === 'rect') {
              cellStroke.rectsAllowed = false;
            }
          }
        }
      } else {
        const batchPts: Array<{ x: number; y: number }> = [];
        for (const pt of pts) {
          if (pt.x < 0 || pt.x >= bw || pt.y < 0 || pt.y >= bh) continue;
          const key = `${pt.x},${pt.y}`;
          if (cellStroke.visited.has(key)) continue;
          cellStroke.visited.add(key);
          batchPts.push(pt);
        }
        if (batchPts.length > 0) {
          const batchRes = deps.applyAutoPaintCellStrokeBatch(batchPts, cellStroke.mode);
          if (batchRes.changed) {
            cellStroke.mutated = true;
          }
          if (batchRes.hitLimit && !cellStroke.limitNotified) {
            cellStroke.limitNotified = true;
            deps.addToast(`個別マスは最大 ${MAX_AUTO_PAINT_CELLS} 件まで指定できます`, 'error');
          }
        }
      }
    }
    return true;
  }

  return false;
}

/** マウスホバー中の選択矩形リサイズハンドルカーソル状態を更新する */
export function syncAutoPaintHoverHandle(
  deps: AutoPaintPointerDeps,
  e: PointerEvent,
  isPanDragging: boolean
): void {
  if (
    deps.autoPaintEditActiveRef.current &&
    deps.autoPaintEditToolRef.current === 'rect' &&
    !deps.autoPaintSpacePanRef.current &&
    !deps.timelapseModeRef.current &&
    !isPanDragging
  ) {
    const nextHandle = deps.hitTestSelectedAutoPaintRectHandle(e.clientX, e.clientY);
    deps.setAutoPaintHoverHandle((prev) => (prev === nextHandle ? prev : nextHandle));
  } else {
    deps.setAutoPaintHoverHandle((prev) => (prev === null ? prev : null));
  }
}

/** 自動塗りエディタの pointerup を処理する。消費した場合 true を返す */
export function handleAutoPaintPointerUp(deps: AutoPaintPointerDeps, e: PointerEvent): boolean {
  if (discardStaleRectangle(deps, e.pointerId)) return true;
  const rectTransform = deps.autoPaintRectTransformRef.current;
  if (rectTransform && rectTransform.active && rectTransform.pointerId === e.pointerId) {
    const curDraft = deps.autoPaintDraftRef.current;
    if (rectTransform.origDraft && curDraft !== rectTransform.origDraft) {
      deps.autoPaintRectTransformRef.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
    if (curDraft && !rectTransform.moved) {
      const renderer = deps.rendererRef.current;
      const bw = deps.stateRef.current.boardWidth;
      const bh = deps.stateRef.current.boardHeight;
      if (renderer && bw > 0 && bh > 0) {
        const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
        if (rawPos.x >= 0 && rawPos.x < bw && rawPos.y >= 0 && rawPos.y < bh) {
          const hitIdx = findTopAutoPaintRectAt(curDraft.targets.rects, rawPos.x, rawPos.y);
          if (hitIdx >= 0 && hitIdx !== rectTransform.rectIndex) {
            deps.autoPaintSelectedRectIndexRef.current = hitIdx;
            deps.setAutoPaintSelectedRectIndex(hitIdx);
          }
        }
      }
    } else if (curDraft && rectTransform.moved) {
      const commitRes = resolveTransformedAutoPaintRectCommit(
        curDraft.targets.rects,
        rectTransform.rectIndex,
        rectTransform.origRect,
        rectTransform.curRect
      );
      if (commitRes.kind === 'area_exceeded') {
        deps.addToast(
          `矩形範囲の合計面積は最大 ${MAX_AUTO_PAINT_TOTAL_CELLS.toLocaleString()} マスまで指定できます`,
          'error'
        );
      } else if (commitRes.kind === 'commit') {
        if (commitRes.mergedDuplicate) {
          deps.autoPaintSelectedRectIndexRef.current = commitRes.newSelectedIndex;
          deps.setAutoPaintSelectedRectIndex(commitRes.newSelectedIndex);
        }
        deps.commitAutoPaintTargetsChange(
          { ...curDraft.targets, rects: commitRes.nextRects },
          { prevSnapshot: rectTransform.origTargetsSnapshot }
        );
        if (commitRes.mergedDuplicate) {
          deps.addToast('同一座標の矩形範囲と統合しました', 'info');
        }
      }
    }
    deps.autoPaintRectTransformRef.current = null;
    deps.requestOverlayRedraw();
    return true;
  }

  const rectDrag = deps.autoPaintRectDragRef.current;
  if (rectDrag && rectDrag.active && rectDrag.pointerId === e.pointerId) {
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const renderer = deps.rendererRef.current;
    if (renderer && bw > 0 && bh > 0) {
      const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
      const clamped = clampRectToBoard(
        rectDrag.startX,
        rectDrag.startY,
        rawPos.x,
        rawPos.y,
        bw,
        bh
      );
      if (!clamped) {
        deps.autoPaintRectDragRef.current = null;
        deps.requestOverlayRedraw();
        return true;
      }
      const { minX: x1, minY: y1, maxX: x2, maxY: y2 } = clamped;
      const curDraft = deps.autoPaintDraftRef.current;
      if (deps.autoPaintSavingRef.current) {
        deps.autoPaintRectDragRef.current = null;
        deps.requestOverlayRedraw();
        return true;
      }
      if (rectDrag.kind === 'capture') {
        const myFid = deps.stateRef.current.user?.faction_id ?? 0;
        const buf = deps.buffersRef.current;
        if (curDraft && myFid > 0) {
          if (
            !deps.stateRef.current.boardLoaded ||
            !buf ||
            buf.boardWidth !== bw ||
            buf.boardHeight !== bh
          ) {
            deps.addToast('盤面の読み込み完了後にキャプチャできます', 'info');
          } else {
            const colorMode = deps.autoPaintCaptureColorModeRef.current;
            const mergeMode = deps.autoPaintCaptureMergeModeRef.current;
            const gridSnapshot = captureOwnedRect(buf, myFid, x1, y1, x2, y2, colorMode);
            if (gridSnapshot === undefined) {
              deps.addToast('盤面更新中のためキャプチャできませんでした。もう一度お試しください', 'info');
            } else {
              if (!gridSnapshot) {
                deps.addToast('選択範囲内に自勢力の領土マスがありません', 'info');
              } else {
                applyCaptureSnapshotResult(
                  deps,
                  curDraft,
                  gridSnapshot,
                  colorMode,
                  mergeMode,
                  mergeMode === 'replace' ? { x1, y1, x2, y2 } : null
                );
              }
            }
          }
        }
        deps.autoPaintRectDragRef.current = null;
        deps.requestOverlayRedraw();
        return true;
      }
      const isSingleCellClick =
        !rectDrag.moved &&
        x1 === x2 &&
        y1 === y2 &&
        deps.autoPaintEditToolRef.current === 'rect';

      if (curDraft && isSingleCellClick) {
        const hitIdx = findTopAutoPaintRectAt(curDraft.targets.rects, x1, y1);
        if (hitIdx >= 0) {
          deps.autoPaintSelectedRectIndexRef.current = hitIdx;
          deps.setAutoPaintSelectedRectIndex(hitIdx);
        } else if (deps.autoPaintSelectedRectIndexRef.current !== null) {
          deps.autoPaintSelectedRectIndexRef.current = null;
          deps.setAutoPaintSelectedRectIndex(null);
        }
        deps.autoPaintRectDragRef.current = null;
        deps.requestOverlayRedraw();
        return true;
      }

      if (curDraft) {
        const brushCid = deps.autoPaintBrushColorRef.current;
        const newRect: AutoPaintRect = {
          x1,
          y1,
          x2,
          y2,
          ...(brushCid !== null ? { color_id: brushCid } : {}),
        };
        const upsertRes = upsertAutoPaintRect(curDraft.targets.rects, newRect);
        if (upsertRes.status !== 'added') {
          if (upsertRes.status === 'unchanged') {
            deps.autoPaintSelectedRectIndexRef.current = upsertRes.selectedIndex;
            deps.setAutoPaintSelectedRectIndex(upsertRes.selectedIndex);
            deps.addToast('同じ矩形範囲がすでに登録されています', 'info');
          } else {
            deps.commitAutoPaintTargetsChange({
              ...curDraft.targets,
              rects: upsertRes.rects,
            });
            deps.autoPaintSelectedRectIndexRef.current = upsertRes.selectedIndex;
            deps.setAutoPaintSelectedRectIndex(upsertRes.selectedIndex);
            deps.addToast(
              upsertRes.movedToFront
                ? '既存の矩形範囲を最前面へ移動し更新しました'
                : '既存の矩形範囲の色を更新しました',
              'success'
            );
          }
        } else if (curDraft.targets.rects.length >= MAX_AUTO_PAINT_RECTS) {
          deps.addToast(`矩形範囲は最大 ${MAX_AUTO_PAINT_RECTS} 件まで指定できます`, 'error');
        } else if (
          calcProjectedUpsertRectsArea(curDraft.targets.rects, newRect) > MAX_AUTO_PAINT_TOTAL_CELLS
        ) {
          deps.addToast(
            `矩形範囲の合計面積は最大 ${MAX_AUTO_PAINT_TOTAL_CELLS.toLocaleString()} マスまで指定できます`,
            'error'
          );
        } else {
          const nextRects = [...curDraft.targets.rects, newRect];
          deps.commitAutoPaintTargetsChange({
            ...curDraft.targets,
            rects: nextRects,
          });
          deps.autoPaintSelectedRectIndexRef.current = nextRects.length - 1;
          deps.setAutoPaintSelectedRectIndex(nextRects.length - 1);
        }
      }
    }
    deps.autoPaintRectDragRef.current = null;
    deps.requestOverlayRedraw();
    return true;
  }

  const cellStroke = deps.autoPaintCellStrokeRef.current;
  if (cellStroke && cellStroke.active && cellStroke.pointerId === e.pointerId) {
    deps.autoPaintCellStrokeRef.current = null;
    finalizeAutoPaintCellStroke(deps, cellStroke);
    return true;
  }

  return false;
}

/** 自動塗りエディタのクリック（塊キャプチャ）を処理する。自動塗り編集中なら true を返す */
export function handleAutoPaintClick(
  deps: AutoPaintPointerDeps,
  pos: { x: number; y: number }
): boolean {
  if (!deps.autoPaintEditActiveRef.current) return false;
  if (deps.autoPaintSavingRef.current) return true;
  if (
    deps.autoPaintEditToolRef.current === 'capture' &&
    deps.autoPaintCaptureSelectModeRef.current === 'cluster' &&
    !deps.autoPaintSpacePanRef.current
  ) {
    const curDraft = deps.autoPaintDraftRef.current;
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const myFid = deps.stateRef.current.user?.faction_id ?? 0;
    const buf = deps.buffersRef.current;
    if (curDraft && myFid > 0) {
      if (
        !deps.stateRef.current.boardLoaded ||
        !buf ||
        buf.boardWidth !== bw ||
        buf.boardHeight !== bh
      ) {
        deps.addToast('盤面の読み込み完了後にキャプチャできます', 'info');
        return true;
      }
      const colorMode = deps.autoPaintCaptureColorModeRef.current;
      applyCaptureSnapshotResult(deps, curDraft, {
        rawCells: buf.rawCells, ctrl: buf.ctrl, boardWidth: bw, boardHeight: bh,
        captureId: captureBoardId(buf), terrainRev: buf.terrainRev,
        factionId: myFid, x: pos.x, y: pos.y,
      }, colorMode, 'merge', null);
    }
  }
  return true;
}
