import { Dispatch, StateUpdater } from 'preact/hooks';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import {
  collectConnectedFactionCluster,
  collectConnectedFactionClusterTargets,
} from '../../../shared/cession';
import { sabTrySnapshotRead, SharedBoardBuffers } from '../../../shared/sab';
import { rasterizeLine } from '../../../shared/autoPaint';
import {
  cellKey,
  collectRectAddCells,
  collectRectRemoveCells,
  collectRectUpsertCells,
  MultiSelectCell,
  MultiSelectTool,
  resolveMultiSelectMaxCells,
} from '../../../shared/multiPaint';
import { ActionMode, CELL_BYTES, SeasonStatus, UserProfile } from '../../../shared/protocol';
import { playSelectSound } from '../../../shared/sound';
import {
  MultiSelectCellStrokeState,
  MultiSelectRectDragState,
} from '../../useMultiSelectController';
import { AddToastFn, RefBox } from '../useNotificationController';

export interface MultiSelectPointerDeps {
  buffersRef: RefBox<SharedBoardBuffers | null>;
  rendererRef: RefBox<BoardGLRenderer | null>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    user: UserProfile | null;
    season: SeasonStatus;
    actionMode: ActionMode;
    paintColorId: number | null;
    eyedropperActive: boolean;
  }>;
  timelapseModeRef: RefBox<boolean>;
  autoPaintEditActiveRef: RefBox<boolean>;
  multiSelectActiveRef: RefBox<boolean>;
  multiSelectRunningRef: RefBox<boolean>;
  multiSelectToolRef: RefBox<MultiSelectTool>;
  multiSelectSpacePanRef: RefBox<boolean>;
  multiSelectCellsRef: RefBox<Map<number, MultiSelectCell>>;
  multiSelectSelectionGenRef?: RefBox<number>;
  multiSelectRectDragRef: RefBox<MultiSelectRectDragState | null>;
  multiSelectCellStrokeRef: RefBox<MultiSelectCellStrokeState | null>;
  setMultiSelectCells: Dispatch<StateUpdater<Map<number, MultiSelectCell>>>;
  invalidateMultiSelectPlan?: () => void;
  addMultiSelectCells: (cells: MultiSelectCell[], notifyLimit?: boolean) => number;
  removeMultiSelectCells: (cells: MultiSelectCell[]) => number;
  requestOverlayRedraw: () => void;
  addToast: AddToastFn;
}

/** 2本指ピンチ開始時に直前の単発タップ由来のセルストロークを巻き戻すべきか判定する */
export function shouldRollbackMultiSelectStrokeOnPinch(
  movedCell: boolean,
  startedAt: number,
  nowMs: number
): boolean {
  return !movedCell && nowMs - startedAt < 400;
}

/** 複数選択のセルストローク開始時のモード（追加 / 解除）を決定する */
export function resolveMultiSelectCellStrokeMode(
  existingCell: MultiSelectCell | undefined,
  actionMode: ActionMode,
  effPaintColor: number | null
): 'add' | 'remove' {
  const existingColor =
    existingCell && typeof existingCell.colorId === 'number' ? existingCell.colorId : null;
  return existingCell && (actionMode !== 0 || existingColor === effPaintColor)
    ? 'remove'
    : 'add';
}

/** 複数選択パン操作によるクリック抑止フラグを判定する */
export function shouldSuppressMultiSelectClick(
  deps: Pick<
    MultiSelectPointerDeps,
    'multiSelectActiveRef' | 'multiSelectToolRef' | 'multiSelectSpacePanRef'
  >,
  isMiddleMouse: boolean
): boolean {
  return Boolean(
    !isMiddleMouse &&
      deps.multiSelectActiveRef.current &&
      (deps.multiSelectToolRef.current === 'pan' || deps.multiSelectSpacePanRef.current)
  );
}

/** pointerup 時に複数選択パン由来のクリックを抑止すべきか判定する */
export function isMultiSelectPanClick(
  deps: Pick<
    MultiSelectPointerDeps,
    'multiSelectActiveRef' | 'multiSelectToolRef' | 'multiSelectSpacePanRef'
  >,
  suppressedMultiSelectClick: boolean
): boolean {
  return suppressedMultiSelectClick || shouldSuppressMultiSelectClick(deps, false);
}

/** ピンチ開始時に進行中の複数選択ドラッグ・ストロークを中断する */
export function interruptMultiSelectForPinch(deps: MultiSelectPointerDeps): void {
  deps.multiSelectRectDragRef.current = null;
  const stroke = deps.multiSelectCellStrokeRef.current;
  const sameGen =
    stroke?.selectionGen === undefined ||
    deps.multiSelectSelectionGenRef === undefined ||
    stroke.selectionGen === deps.multiSelectSelectionGenRef.current;
  if (
    stroke &&
    sameGen &&
    shouldRollbackMultiSelectStrokeOnPinch(stroke.movedCell, stroke.startedAt, performance.now())
  ) {
    deps.multiSelectCellsRef.current = stroke.snapshotBefore;
    deps.invalidateMultiSelectPlan?.();
    deps.setMultiSelectCells(stroke.snapshotBefore);
  }
  deps.multiSelectCellStrokeRef.current = null;
}

/** パン・ピンチと区別できたクリック／タップだけで塊を切り替える。 */
export function handleMultiSelectClusterClick(
  deps: MultiSelectPointerDeps,
  pos: { x: number; y: number }
): boolean {
  const cur = deps.stateRef.current;
  const isEyedropperNow =
    cur.eyedropperActive &&
    (cur.actionMode === 1 || (cur.actionMode === 0 && Boolean(cur.user?.permissions.can_recolor)));
  if (
    !deps.multiSelectActiveRef.current ||
    deps.multiSelectToolRef.current !== 'cluster' ||
    deps.multiSelectRunningRef.current ||
    deps.multiSelectSpacePanRef.current ||
    isEyedropperNow
  ) return false;

  const buf = deps.buffersRef.current;
  if (!buf || buf.boardWidth !== cur.boardWidth || buf.boardHeight !== cur.boardHeight) return true;
  const { boardWidth: width, boardHeight: height, rawCells, ctrl } = buf;
  const selected = deps.multiSelectCellsRef.current;
  const startKey = cellKey(pos.x, pos.y, width);
  const removing = selected.has(startKey);
  const total = width * height;
  const maxLimit = resolveMultiSelectMaxCells(cur.season, cur.user) + 1;
  const snapshot = removing
    ? sabTrySnapshotRead(ctrl, () => {
        if (rawCells.byteLength < total * CELL_BYTES) return [] as number[];
        const startOff = startKey * CELL_BYTES;
        if ((rawCells[startOff] & 1) === 0) return [] as number[];
        const startFid = rawCells[startOff + 4] | (rawCells[startOff + 5] << 8);
        if (!startFid) return [] as number[];
        // 解除対象になり得る「選択済みかつ起点と同じ勢力の陸地」だけ先に集める。
        // 全盤面コピー(4MB/8MB)をせず、1マス選択時や連続選択時は全領土BFSも回避できる。
        const targetKeys = new Set<number>();
        for (const key of selected.keys()) {
          if (key < 0 || key >= total) continue;
          const off = key * CELL_BYTES;
          if ((rawCells[off] & 1) === 0) continue;
          if ((rawCells[off + 4] | (rawCells[off + 5] << 8)) === startFid) {
            targetKeys.add(key);
          }
        }
        if (targetKeys.size <= 1) return [startKey];
        return collectConnectedFactionClusterTargets(
          rawCells,
          width,
          pos.x,
          pos.y,
          startFid,
          targetKeys,
          height
        );
      }, 4)
    : sabTrySnapshotRead(
        ctrl,
        () => collectConnectedFactionCluster(rawCells, width, pos.x, pos.y, null, height, maxLimit),
        4
      );
  if (!snapshot.ok) {
    deps.addToast('盤面更新中のため領土を取得できませんでした。再度お試しください', 'info');
    return true;
  }
  const keys = snapshot.value;
  if (!keys.length) {
    deps.addToast('塊選択では勢力の領土を選んでください', 'info');
    return true;
  }
  const colorId = cur.actionMode === 0 && cur.user?.permissions.can_recolor ? cur.paintColorId : null;
  const cells: MultiSelectCell[] = [];
  for (const key of keys) {
    if (removing && !selected.has(key)) continue;
    cells.push({ x: key % width, y: Math.floor(key / width), colorId });
  }
  const changed = removing ? deps.removeMultiSelectCells(cells) : deps.addMultiSelectCells(cells);
  if (changed > 0) playSelectSound();
  return true;
}

/** 複数選択の pointerdown を処理する。消費した場合 true を返す */
export function handleMultiSelectPointerDown(
  deps: MultiSelectPointerDeps,
  e: PointerEvent,
  isMiddleMouse: boolean
): boolean {
  if (
    isMiddleMouse ||
    !deps.multiSelectActiveRef.current ||
    deps.multiSelectRunningRef.current ||
    deps.timelapseModeRef.current ||
    deps.autoPaintEditActiveRef.current
  ) {
    return false;
  }
  const renderer = deps.rendererRef.current;
  const bw = deps.stateRef.current.boardWidth;
  const bh = deps.stateRef.current.boardHeight;
  if (!renderer || bw <= 0 || bh <= 0) return false;

  const tool = deps.multiSelectToolRef.current;
  const cur = deps.stateRef.current;
  const isEyedropperNow =
    cur.eyedropperActive &&
    (cur.actionMode === 1 || (cur.actionMode === 0 && Boolean(cur.user?.permissions.can_recolor)));
  if (deps.multiSelectSpacePanRef.current || isEyedropperNow) {
    // Space一時パン中またはスポイト中はドラッグ移動を通常パンとして扱う
    return false;
  }

  if (tool === 'rect' || tool === 'rect-remove') {
    const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
    deps.multiSelectRectDragRef.current = {
      active: true,
      pointerId: e.pointerId,
      mode: tool === 'rect-remove' || (e.pointerType === 'mouse' && e.altKey) ? 'remove' : 'add',
      startX: rawPos.x,
      startY: rawPos.y,
      curX: rawPos.x,
      curY: rawPos.y,
      selectionGen: deps.multiSelectSelectionGenRef?.current,
    };
    deps.requestOverlayRedraw();
    return true;
  }

  if (tool === 'cell') {
    const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
    if (rawPos.x >= 0 && rawPos.x < bw && rawPos.y >= 0 && rawPos.y < bh) {
      const k = cellKey(rawPos.x, rawPos.y, bw);
      const effPaintColor =
        cur.actionMode === 0 && cur.user?.permissions.can_recolor ? cur.paintColorId : null;
      const existingCell = deps.multiSelectCellsRef.current.get(k);
      const strokeMode = resolveMultiSelectCellStrokeMode(
        existingCell,
        cur.actionMode,
        effPaintColor
      );
      const stroke: MultiSelectCellStrokeState = {
        active: true,
        pointerId: e.pointerId,
        pointerType: e.pointerType,
        mode: strokeMode,
        visited: new Set([k]),
        cameraVersion: renderer.cameraVersion,
        lastX: rawPos.x,
        lastY: rawPos.y,
        snapshotBefore: new Map(deps.multiSelectCellsRef.current),
        startedAt: performance.now(),
        movedCell: false,
        lastSoundAt: 0,
        limitNotified: false,
        selectionGen: deps.multiSelectSelectionGenRef?.current,
      };
      deps.multiSelectCellStrokeRef.current = stroke;
      let changed = false;
      if (strokeMode === 'add') {
        const maxCells = resolveMultiSelectMaxCells(
          deps.stateRef.current.season,
          deps.stateRef.current.user
        );
        if (!existingCell && deps.multiSelectCellsRef.current.size >= maxCells) {
          stroke.limitNotified = true;
          deps.addToast(`複数選択は最大 ${maxCells} マスまでです`, 'info');
        } else {
          changed = deps.addMultiSelectCells(
            [{ x: rawPos.x, y: rawPos.y, colorId: effPaintColor }],
            false
          ) > 0;
        }
      } else {
        changed = deps.removeMultiSelectCells([{ x: rawPos.x, y: rawPos.y }]) > 0;
      }
      if (changed) {
        // 自分の追加・解除で進んだ世代を次の移動とピンチ判定の基準にする。
        stroke.selectionGen = deps.multiSelectSelectionGenRef?.current;
        stroke.lastSoundAt = performance.now();
        playSelectSound();
      }
      return true;
    }
  }

  return false;
}

/** 複数選択の pointercancel を処理する */
export function cancelMultiSelectPointer(deps: MultiSelectPointerDeps, pointerId: number): void {
  if (deps.multiSelectRectDragRef.current?.pointerId === pointerId) {
    deps.multiSelectRectDragRef.current = null;
    deps.requestOverlayRedraw();
  }
  if (deps.multiSelectCellStrokeRef.current?.pointerId === pointerId) {
    deps.multiSelectCellStrokeRef.current = null;
  }
}

/** セル中心を結ぶ線分を盤面の外周で切り、盤外の距離に比例する走査を避ける。 */
function strokeSegment(x: number, y: number, endX: number, endY: number, w: number, h: number) {
  const dx = endX - x;
  const dy = endY - y;
  if (!Number.isFinite(dx) || !Number.isFinite(dy) || w <= 0 || h <= 0) return [];
  if (x >= 0 && x < w && y >= 0 && y < h && endX >= 0 && endX < w && endY >= 0 && endY < h) {
    return rasterizeLine(x, y, endX, endY);
  }
  let enter = 0;
  let exit = 1;
  function clipAxis(start: number, delta: number, size: number) {
    if (delta === 0) return start >= 0 && start < size;
    const a = (-0.5 - start) / delta;
    const b = (size - 0.5 - start) / delta;
    enter = Math.max(enter, Math.min(a, b));
    exit = Math.min(exit, Math.max(a, b));
    return enter < exit;
  }
  if (!clipAxis(x, dx, w) || !clipAxis(y, dy, h)) return [];
  const cell = (value: number, size: number) => Math.max(0, Math.min(size - 1, Math.round(value)));
  return rasterizeLine(
    cell(x + enter * dx, w), cell(y + enter * dy, h),
    cell(x + exit * dx, w), cell(y + exit * dy, h)
  );
}

/** 複数選択の pointermove を処理する。消費した場合 true を返す */
export function handleMultiSelectPointerMove(
  deps: MultiSelectPointerDeps,
  e: PointerEvent,
  renderer: BoardGLRenderer
): boolean {
  const multiRectDrag = deps.multiSelectRectDragRef.current;
  if (multiRectDrag && multiRectDrag.active && multiRectDrag.pointerId === e.pointerId) {
    if (
      multiRectDrag.selectionGen !== undefined &&
      deps.multiSelectSelectionGenRef !== undefined &&
      multiRectDrag.selectionGen !== deps.multiSelectSelectionGenRef.current
    ) {
      deps.multiSelectRectDragRef.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
    const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
    if (multiRectDrag.curX !== rawPos.x || multiRectDrag.curY !== rawPos.y) {
      multiRectDrag.curX = rawPos.x;
      multiRectDrag.curY = rawPos.y;
      deps.requestOverlayRedraw();
    }
    return true;
  }

  // 複数ボタンを押すと、左だけの解放は pointerup ではなく pointermove で届く。
  const stroke = deps.multiSelectCellStrokeRef.current;
  if (stroke?.active && stroke.pointerId === e.pointerId && e.pointerType === 'mouse' && !(e.buttons & 1)) {
    deps.multiSelectCellStrokeRef.current = null;
    return true;
  }
  return extendCellStroke(deps, e, renderer);
}

function extendCellStroke(deps: MultiSelectPointerDeps, e: PointerEvent, renderer: BoardGLRenderer): boolean {
  const multiStroke = deps.multiSelectCellStrokeRef.current;
  if (multiStroke && multiStroke.active && multiStroke.pointerId === e.pointerId) {
    if (deps.multiSelectToolRef.current !== 'cell' || deps.multiSelectSpacePanRef.current) {
      deps.multiSelectCellStrokeRef.current = null;
      return true;
    }
    if (
      multiStroke.selectionGen !== undefined &&
      deps.multiSelectSelectionGenRef !== undefined &&
      multiStroke.selectionGen !== deps.multiSelectSelectionGenRef.current
    ) {
      deps.multiSelectCellStrokeRef.current = null;
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const pos = renderer.screenToBoard(e.clientX, e.clientY);
    const sameCamera = multiStroke.cameraVersion === renderer.cameraVersion;
    multiStroke.cameraVersion = renderer.cameraVersion;
    if (pos.x !== multiStroke.lastX || pos.y !== multiStroke.lastY) {
      multiStroke.movedCell = true;
      const pts = sameCamera
        ? strokeSegment(multiStroke.lastX, multiStroke.lastY, pos.x, pos.y, bw, bh) : [pos];
      multiStroke.lastX = pos.x;
      multiStroke.lastY = pos.y;
      const curSt = deps.stateRef.current;
      const effPaintColor =
        curSt.actionMode === 0 && curSt.user?.permissions.can_recolor ? curSt.paintColorId : null;
      const batchCells: MultiSelectCell[] = [];
      for (const pt of pts) {
        if (pt.x < 0 || pt.x >= bw || pt.y < 0 || pt.y >= bh) continue;
        const k = cellKey(pt.x, pt.y, bw);
        if (multiStroke.visited.has(k)) continue;
        multiStroke.visited.add(k);
        batchCells.push({ x: pt.x, y: pt.y, colorId: effPaintColor });
      }
      if (batchCells.length > 0) {
        let changed = false;
        if (multiStroke.mode === 'add') {
          const newCandidateCount = batchCells.reduce(
            (acc, c) => acc + (deps.multiSelectCellsRef.current.has(cellKey(c.x, c.y, bw)) ? 0 : 1),
            0
          );
          const maxCells = resolveMultiSelectMaxCells(
            deps.stateRef.current.season,
            deps.stateRef.current.user
          );
          const remainCap = Math.max(0, maxCells - deps.multiSelectCellsRef.current.size);
          changed = deps.addMultiSelectCells(batchCells, false) > 0;
          if (newCandidateCount > remainCap && !multiStroke.limitNotified) {
            multiStroke.limitNotified = true;
            deps.addToast(`複数選択は最大 ${maxCells} マスまでです`, 'info');
          }
        } else {
          changed = deps.removeMultiSelectCells(batchCells) > 0;
        }
        if (changed) {
          multiStroke.selectionGen = deps.multiSelectSelectionGenRef?.current;
          const nowMs = performance.now();
          if (nowMs - multiStroke.lastSoundAt >= 80) {
            multiStroke.lastSoundAt = nowMs;
            playSelectSound();
          }
        }
      }
    }
    return true;
  }

  return false;
}

/** 複数選択の pointerup を処理する。消費した場合 true を返す */
export function handleMultiSelectPointerUp(deps: MultiSelectPointerDeps, e: PointerEvent): boolean {
  const multiRectDrag = deps.multiSelectRectDragRef.current;
  if (multiRectDrag && multiRectDrag.active && multiRectDrag.pointerId === e.pointerId) {
    if (
      multiRectDrag.selectionGen !== undefined &&
      deps.multiSelectSelectionGenRef !== undefined &&
      multiRectDrag.selectionGen !== deps.multiSelectSelectionGenRef.current
    ) {
      deps.multiSelectRectDragRef.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const renderer = deps.rendererRef.current;
    if (renderer && bw > 0 && bh > 0) {
      const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
      const curSt = deps.stateRef.current;
      if (multiRectDrag.mode === 'add') {
        const maxCells = resolveMultiSelectMaxCells(curSt.season, curSt.user);
        const buf = deps.buffersRef.current;
        // 海マスは上限計数前に除外し、残り枠を陸地セルへ正しく割り当てる
        const isLandCell =
          buf && buf.rawCells.length >= bw * bh * CELL_BYTES
            ? (x: number, y: number) => (buf.rawCells[(y * bw + x) * CELL_BYTES] & 1) === 1
            : undefined;
        if (curSt.actionMode === 0) {
          const effPaintColor = curSt.user?.permissions.can_recolor ? curSt.paintColorId : null;
          const res = collectRectUpsertCells(
            multiRectDrag.startX,
            multiRectDrag.startY,
            rawPos.x,
            rawPos.y,
            bw,
            deps.multiSelectCellsRef.current,
            effPaintColor,
            maxCells,
            bh,
            isLandCell
          );
          if (res.upsertCells.length > 0) {
            const changed = deps.addMultiSelectCells(res.upsertCells, false);
            if (changed > 0) playSelectSound();
          }
          if (res.hitLimit) {
            deps.addToast(`複数選択は最大 ${maxCells} マスまでです`, 'info');
          }
        } else {
          const res = collectRectAddCells(
            multiRectDrag.startX,
            multiRectDrag.startY,
            rawPos.x,
            rawPos.y,
            bw,
            deps.multiSelectCellsRef.current,
            maxCells,
            bh,
            isLandCell
          );
          if (res.cells.length > 0) {
            const added = deps.addMultiSelectCells(res.cells, false);
            if (added > 0) playSelectSound();
          }
          if (res.hitLimit) {
            deps.addToast(`複数選択は最大 ${maxCells} マスまでです`, 'info');
          }
        }
      } else {
        const cells = collectRectRemoveCells(
          multiRectDrag.startX,
          multiRectDrag.startY,
          rawPos.x,
          rawPos.y,
          bw,
          deps.multiSelectCellsRef.current,
          bh
        );
        if (cells.length > 0) {
          const removed = deps.removeMultiSelectCells(cells);
          if (removed > 0) playSelectSound();
        }
      }
    }
    deps.multiSelectRectDragRef.current = null;
    deps.requestOverlayRedraw();
    return true;
  }

  const multiStroke = deps.multiSelectCellStrokeRef.current;
  if (multiStroke && multiStroke.active && multiStroke.pointerId === e.pointerId) {
    // 同じ入力の主ボタンを通常解放した場合だけ終点まで補間する。
    const renderer = deps.rendererRef.current;
    if (renderer && e.pointerType === multiStroke.pointerType && e.button === 0 && e.buttons === 0) {
      extendCellStroke(deps, e, renderer);
    }
    deps.multiSelectCellStrokeRef.current = null;
    return true;
  }

  return false;
}
