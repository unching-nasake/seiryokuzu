import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { rasterizeLine } from '../../../shared/autoPaint';
import { cellKey } from '../../../shared/multiPaint';
import { CELL_BYTES, UserProfile } from '../../../shared/protocol';
import { sabTrySnapshotRead, SharedBoardBuffers } from '../../../shared/sab';
import { playSelectSound } from '../../../shared/sound';
import {
  AbandonCellStrokeState,
  AbandonEditTool,
  AbandonRectDragState,
} from '../useAbandonController';
import { RefBox } from '../useNotificationController';

export interface AbandonPointerDeps {
  rendererRef: RefBox<BoardGLRenderer | null>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    user: UserProfile | null;
  }>;
  timelapseModeRef: RefBox<boolean>;
  autoPaintEditActiveRef: RefBox<boolean>;
  cessionEditActiveRef: RefBox<boolean>;
  abandonEditActiveRef?: RefBox<boolean>;
  abandonBusyRef?: RefBox<boolean>;
  abandonPreviewOpenRef?: RefBox<boolean>;
  abandonEditToolRef?: RefBox<AbandonEditTool>;
  abandonSpacePanRef?: RefBox<boolean>;
  abandonSelectedKeysRef?: RefBox<Set<number>>;
  abandonRectDragRef?: RefBox<AbandonRectDragState | null>;
  abandonCellStrokeRef?: RefBox<AbandonCellStrokeState | null>;
  abandonEditEpochRef?: RefBox<number>;
  syncAbandonSelectedKeys?: (nextSet: Set<number>) => void;
  requestOverlayRedraw: () => void;
}

function isOwnOccupied(raw: Uint8Array, key: number, myFid: number): boolean {
  const off = key * CELL_BYTES;
  if (off + CELL_BYTES > raw.length) return false;
  const terrain = raw[off] & 0x01;
  const isCore = (raw[off + 3] & 0x01) !== 0;
  const fid = raw[off + 4] | (raw[off + 5] << 8);
  return terrain === 1 && fid === myFid && !isCore;
}

function collectOwnOccupiedKeysInRect(
  raw: Uint8Array,
  bw: number,
  bh: number,
  x0: number,
  y0: number,
  x1: number,
  y1: number,
  myFid: number
): number[] {
  const minX = Math.max(0, Math.min(x0, x1));
  const maxX = Math.min(bw - 1, Math.max(x0, x1));
  const minY = Math.max(0, Math.min(y0, y1));
  const maxY = Math.min(bh - 1, Math.max(y0, y1));
  const out: number[] = [];
  for (let y = minY; y <= maxY; y++) {
    const row = y * bw;
    for (let x = minX; x <= maxX; x++) {
      const k = row + x;
      if (isOwnOccupied(raw, k, myFid)) out.push(k);
    }
  }
  return out;
}

export function interruptAbandonForPinch(deps: AbandonPointerDeps): void {
  if (!deps.abandonRectDragRef || !deps.abandonCellStrokeRef) return;
  const curEpoch = deps.abandonEditEpochRef?.current;
  deps.abandonRectDragRef.current = null;
  const stroke = deps.abandonCellStrokeRef.current;
  deps.abandonCellStrokeRef.current = null;
  if (
    stroke &&
    (curEpoch === undefined || stroke.editEpoch === curEpoch) &&
    stroke.snapshotBefore &&
    stroke.isTouch &&
    !stroke.movedCell &&
    stroke.startedAt !== undefined &&
    performance.now() - stroke.startedAt < 400
  ) {
    deps.syncAbandonSelectedKeys?.(stroke.snapshotBefore);
  }
}

export function cancelAbandonPointer(deps: AbandonPointerDeps, pointerId: number): void {
  if (deps.abandonRectDragRef?.current?.pointerId === pointerId) {
    deps.abandonRectDragRef.current = null;
    deps.requestOverlayRedraw();
  }
  if (deps.abandonCellStrokeRef?.current?.pointerId === pointerId) {
    deps.abandonCellStrokeRef.current = null;
  }
}

export function handleAbandonPointerDown(
  deps: AbandonPointerDeps,
  e: PointerEvent,
  isMiddleMouse: boolean
): boolean {
  if (
    isMiddleMouse ||
    !deps.abandonEditActiveRef?.current ||
    deps.abandonBusyRef?.current ||
    deps.abandonPreviewOpenRef?.current ||
    deps.timelapseModeRef.current ||
    deps.autoPaintEditActiveRef.current ||
    deps.cessionEditActiveRef.current
  ) {
    return false;
  }
  const renderer = deps.rendererRef.current;
  const buf = deps.buffersRef.current;
  const bw = deps.stateRef.current.boardWidth;
  const bh = deps.stateRef.current.boardHeight;
  const myFid = deps.stateRef.current.user?.faction_id ?? 0;
  const tool = deps.abandonEditToolRef?.current ?? 'rect';
  if (
    !renderer ||
    !buf ||
    bw <= 0 ||
    bh <= 0 ||
    myFid <= 0 ||
    deps.abandonSpacePanRef?.current ||
    tool === 'pan' ||
    !deps.abandonSelectedKeysRef ||
    !deps.abandonRectDragRef ||
    !deps.abandonCellStrokeRef ||
    !deps.syncAbandonSelectedKeys
  ) {
    return false;
  }

  const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
  const bx = Math.max(0, Math.min(bw - 1, rawPos.x));
  const by = Math.max(0, Math.min(bh - 1, rawPos.y));
  const inBoard = rawPos.x >= 0 && rawPos.x < bw && rawPos.y >= 0 && rawPos.y < bh;

  if (tool === 'rect') {
    deps.abandonRectDragRef.current = {
      active: true,
      pointerId: e.pointerId,
      mode: e.altKey ? 'remove' : 'add',
      startX: bx,
      startY: by,
      curX: bx,
      curY: by,
      ...(deps.abandonEditEpochRef ? { editEpoch: deps.abandonEditEpochRef.current } : {}),
    };
    deps.requestOverlayRedraw();
    return true;
  }

  if (tool === 'cell' || tool === 'erase') {
    const snapshotBefore = new Set(deps.abandonSelectedKeysRef.current);
    const key = cellKey(bx, by, bw);
    const strokeMode: 'add' | 'remove' =
      tool === 'erase' || e.altKey
        ? 'remove'
        : inBoard && deps.abandonSelectedKeysRef.current.has(key)
          ? 'remove'
          : 'add';
    const visited = new Set<number>();
    if (inBoard) {
      visited.add(key);
      const snap = sabTrySnapshotRead(buf.ctrl, () => isOwnOccupied(buf.rawCells, key, myFid));
      if (snap.ok && snap.value) {
        const nextSet = new Set(deps.abandonSelectedKeysRef.current);
        let changed = false;
        if (strokeMode === 'add' && !nextSet.has(key)) {
          nextSet.add(key);
          changed = true;
        } else if (strokeMode === 'remove' && nextSet.has(key)) {
          nextSet.delete(key);
          changed = true;
        }
        if (changed) {
          deps.syncAbandonSelectedKeys(nextSet);
          playSelectSound();
        }
      }
    }
    deps.abandonCellStrokeRef.current = {
      active: true,
      pointerId: e.pointerId,
      mode: strokeMode,
      visited,
      lastX: bx,
      lastY: by,
      isTouch: e.pointerType !== 'mouse',
      startedAt: performance.now(),
      movedCell: false,
      snapshotBefore,
      ...(deps.abandonEditEpochRef ? { editEpoch: deps.abandonEditEpochRef.current } : {}),
    };
    return true;
  }

  return false;
}

export function handleAbandonPointerMove(
  deps: AbandonPointerDeps,
  e: PointerEvent,
  renderer: BoardGLRenderer
): boolean {
  const curEpoch = deps.abandonEditEpochRef?.current;
  const rectDrag = deps.abandonRectDragRef?.current;
  if (rectDrag && rectDrag.active && rectDrag.pointerId === e.pointerId) {
    if (
      deps.abandonBusyRef?.current ||
      deps.abandonPreviewOpenRef?.current ||
      (curEpoch !== undefined && rectDrag.editEpoch !== curEpoch)
    ) {
      deps.abandonRectDragRef!.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
    const bx = Math.max(0, Math.min(bw - 1, rawPos.x));
    const by = Math.max(0, Math.min(bh - 1, rawPos.y));
    if (rectDrag.curX !== bx || rectDrag.curY !== by) {
      rectDrag.curX = bx;
      rectDrag.curY = by;
      deps.requestOverlayRedraw();
    }
    return true;
  }

  const stroke = deps.abandonCellStrokeRef?.current;
  if (stroke && stroke.active && stroke.pointerId === e.pointerId) {
    if (
      deps.abandonBusyRef?.current ||
      deps.abandonPreviewOpenRef?.current ||
      (curEpoch !== undefined && stroke.editEpoch !== curEpoch)
    ) {
      deps.abandonCellStrokeRef!.current = null;
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const myFid = deps.stateRef.current.user?.faction_id ?? 0;
    const buf = deps.buffersRef.current;
    if (buf && bw > 0 && bh > 0 && myFid > 0 && deps.abandonSelectedKeysRef && deps.syncAbandonSelectedKeys) {
      const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
      const tx = Math.max(0, Math.min(bw - 1, rawPos.x));
      const ty = Math.max(0, Math.min(bh - 1, rawPos.y));
      if (tx !== stroke.lastX || ty !== stroke.lastY) {
        stroke.movedCell = true;
      }
      const pts = rasterizeLine(stroke.lastX, stroke.lastY, tx, ty);
      stroke.lastX = tx;
      stroke.lastY = ty;
      const candidateKeys: number[] = [];
      for (const pt of pts) {
        if (pt.x < 0 || pt.x >= bw || pt.y < 0 || pt.y >= bh) continue;
        const k = cellKey(pt.x, pt.y, bw);
        if (stroke.visited.has(k)) continue;
        candidateKeys.push(k);
      }
      if (candidateKeys.length > 0) {
        const snap = sabTrySnapshotRead(buf.ctrl, () =>
          candidateKeys.filter((k) => isOwnOccupied(buf.rawCells, k, myFid))
        );
        if (snap.ok) {
          for (const k of candidateKeys) stroke.visited.add(k);
          if (snap.value.length > 0) {
            const nextSet = new Set(deps.abandonSelectedKeysRef.current);
            let changed = false;
            for (const k of snap.value) {
              if (stroke.mode === 'add') {
                if (!nextSet.has(k)) {
                  nextSet.add(k);
                  changed = true;
                }
              } else if (nextSet.has(k)) {
                nextSet.delete(k);
                changed = true;
              }
            }
            if (changed) deps.syncAbandonSelectedKeys(nextSet);
          }
        }
      }
    }
    return true;
  }

  return false;
}

export function handleAbandonPointerUp(deps: AbandonPointerDeps, e: PointerEvent): boolean {
  const curEpoch = deps.abandonEditEpochRef?.current;
  const rectDrag = deps.abandonRectDragRef?.current;
  if (rectDrag && rectDrag.active && rectDrag.pointerId === e.pointerId) {
    if (
      deps.abandonBusyRef?.current ||
      deps.abandonPreviewOpenRef?.current ||
      (curEpoch !== undefined && rectDrag.editEpoch !== curEpoch)
    ) {
      deps.abandonRectDragRef!.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const myFid = deps.stateRef.current.user?.faction_id ?? 0;
    const buf = deps.buffersRef.current;
    const renderer = deps.rendererRef.current;
    if (
      buf &&
      renderer &&
      bw > 0 &&
      bh > 0 &&
      myFid > 0 &&
      deps.abandonSelectedKeysRef &&
      deps.syncAbandonSelectedKeys
    ) {
      const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
      const bx = Math.max(0, Math.min(bw - 1, rawPos.x));
      const by = Math.max(0, Math.min(bh - 1, rawPos.y));
      const snap = sabTrySnapshotRead(buf.ctrl, () =>
        collectOwnOccupiedKeysInRect(
          buf.rawCells,
          buf.boardWidth,
          buf.boardHeight,
          rectDrag.startX,
          rectDrag.startY,
          bx,
          by,
          myFid
        )
      );
      if (snap.ok && snap.value.length > 0) {
        const nextSet = new Set(deps.abandonSelectedKeysRef.current);
        let changed = false;
        for (const k of snap.value) {
          if (rectDrag.mode === 'add') {
            if (!nextSet.has(k)) {
              nextSet.add(k);
              changed = true;
            }
          } else if (nextSet.has(k)) {
            nextSet.delete(k);
            changed = true;
          }
        }
        if (changed) {
          deps.syncAbandonSelectedKeys(nextSet);
          playSelectSound();
        }
      }
    }
    deps.abandonRectDragRef!.current = null;
    deps.requestOverlayRedraw();
    return true;
  }

  const stroke = deps.abandonCellStrokeRef?.current;
  if (stroke && stroke.active && stroke.pointerId === e.pointerId) {
    deps.abandonCellStrokeRef!.current = null;
    return true;
  }

  return false;
}
