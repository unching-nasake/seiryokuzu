import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { rasterizeLine } from '../../../shared/autoPaint';
import {
  CessionEditTool,
  collectConnectedFactionCluster,
  collectFactionCellKeysInRect,
} from '../../../shared/cession';
import { cellKey } from '../../../shared/multiPaint';
import { CELL_BYTES, CessionDirection, UserProfile } from '../../../shared/protocol';
import { sabTrySnapshotRead, SharedBoardBuffers } from '../../../shared/sab';
import { playSelectSound } from '../../../shared/sound';
import { CessionCellStrokeState, CessionRectDragState } from '../useCessionController';
import { AddToastFn, RefBox } from '../useNotificationController';

export interface CessionPointerDeps {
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
  cessionEditDirectionRef: RefBox<CessionDirection>;
  cessionTargetFactionIdRef: RefBox<number>;
  cessionTargetLockedRef?: RefBox<boolean>;
  requestAdjacentFactionIdSetRef: RefBox<ReadonlySet<number>>;
  cessionEditToolRef: RefBox<CessionEditTool>;
  cessionSpacePanRef: RefBox<boolean>;
  cessionSelectedKeysRef: RefBox<Set<number>>;
  cessionRectDragRef: RefBox<CessionRectDragState | null>;
  cessionCellStrokeRef: RefBox<CessionCellStrokeState | null>;
  cessionEditEpochRef?: RefBox<number>;
  readRawCellsSnapshot: (buf: SharedBoardBuffers) => { ok: true; value: Uint8Array } | { ok: false };
  syncCessionSelectedKeys: (nextSet: Set<number>) => void;
  onAutoSelectRequestSourceFaction: (factionId: number) => void;
  readCellOwnerAndTerrain: (
    x: number,
    y: number
  ) => { terrain: number; factionId: number; hasOldCore: boolean } | null;
  requestOverlayRedraw: () => void;
  addToast: AddToastFn;
}

/** 矩形内で最も多くの領土マスを持つ隣接勢力と該当セルキーを抽出する（同数時は最小 fid 優先） */
export function findMajorityAdjacentFactionKeysInRect(
  rawCells: Uint8Array,
  boardWidth: number,
  startX: number,
  startY: number,
  endX: number,
  endY: number,
  myFactionId: number,
  adjacentFactionIds: ReadonlySet<number>,
  boardHeight = boardWidth
): { keys: number[]; autoFid: number } {
  const rx1 = Math.max(0, Math.min(startX, endX));
  const rx2 = Math.min(boardWidth - 1, Math.max(startX, endX));
  const ry1 = Math.max(0, Math.min(startY, endY));
  const ry2 = Math.min(boardHeight - 1, Math.max(startY, endY));
  const byFaction = new Map<number, number[]>();
  for (let y = ry1; y <= ry2; y++) {
    const rowBase = y * boardWidth;
    for (let x = rx1; x <= rx2; x++) {
      const k = rowBase + x;
      const off = k * CELL_BYTES;
      if ((rawCells[off] & 1) === 0) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid <= 0 || fid === myFactionId || !adjacentFactionIds.has(fid)) continue;
      let list = byFaction.get(fid);
      if (!list) {
        list = [];
        byFaction.set(fid, list);
      }
      list.push(k);
    }
  }
  let bestFid = 0;
  let bestKeys: number[] = [];
  for (const [fid, list] of byFaction.entries()) {
    if (list.length > bestKeys.length || (list.length === bestKeys.length && fid < bestFid)) {
      bestFid = fid;
      bestKeys = list;
    }
  }
  return { keys: bestKeys, autoFid: bestFid };
}

/** 要求モードで未選択時に対象セルの隣接勢力を自動選択する（rect/cell/cluster 共通） */
function tryAutoSelectRequestSourceFaction(
  deps: CessionPointerDeps,
  meta: { terrain: number; factionId: number } | null,
  isRequest: boolean,
  myFid: number,
  ownerFid: number
): number {
  if (deps.cessionTargetLockedRef?.current) {
    return ownerFid;
  }
  if (
    isRequest &&
    deps.cessionSelectedKeysRef.current.size === 0 &&
    meta &&
    meta.terrain === 1 &&
    meta.factionId > 0 &&
    meta.factionId !== myFid &&
    meta.factionId !== ownerFid &&
    deps.requestAdjacentFactionIdSetRef.current.has(meta.factionId)
  ) {
    deps.onAutoSelectRequestSourceFaction(meta.factionId);
    return meta.factionId;
  }
  return ownerFid;
}

/** 2本指ピンチ開始時に直前のタッチ1本目由来の割譲セル選択を巻き戻すべきか判定する */
export function shouldRollbackCessionStrokeOnPinch(
  stroke: Pick<CessionCellStrokeState, 'isTouch' | 'movedCell' | 'startedAt'>,
  nowMs: number
): boolean {
  return (
    Boolean(stroke.isTouch) &&
    !stroke.movedCell &&
    stroke.startedAt !== undefined &&
    nowMs - stroke.startedAt < 400
  );
}

/** ピンチ開始時に進行中の割譲編集ドラッグ・ストロークを中断する */
export function interruptCessionForPinch(deps: CessionPointerDeps): void {
  const curEpoch = deps.cessionEditEpochRef?.current;
  const rectDrag = deps.cessionRectDragRef.current;
  deps.cessionRectDragRef.current = null;
  if (
    rectDrag &&
    (curEpoch === undefined || rectDrag.editEpoch === curEpoch) &&
    deps.cessionEditDirectionRef.current === 'request' &&
    rectDrag.autoSelectedTargetFactionId !== undefined &&
    rectDrag.prevTargetFactionId !== undefined &&
    deps.cessionTargetFactionIdRef.current === rectDrag.autoSelectedTargetFactionId
  ) {
    deps.onAutoSelectRequestSourceFaction(rectDrag.prevTargetFactionId);
  }
  const stroke = deps.cessionCellStrokeRef.current;
  deps.cessionCellStrokeRef.current = null;
  if (
    stroke &&
    (curEpoch === undefined || stroke.editEpoch === curEpoch) &&
    stroke.snapshotBefore &&
    shouldRollbackCessionStrokeOnPinch(stroke, performance.now())
  ) {
    deps.syncCessionSelectedKeys(stroke.snapshotBefore);
    if (
      deps.cessionEditDirectionRef.current === 'request' &&
      stroke.autoSelectedTargetFactionId !== undefined &&
      stroke.prevTargetFactionId !== undefined &&
      deps.cessionTargetFactionIdRef.current === stroke.autoSelectedTargetFactionId
    ) {
      deps.onAutoSelectRequestSourceFaction(stroke.prevTargetFactionId);
    }
  }
}

/** 割譲エディタの pointerdown を処理する。消費した場合 true を返す */
export function handleCessionPointerDown(
  deps: CessionPointerDeps,
  e: PointerEvent,
  isMiddleMouse: boolean
): boolean {
  if (
    isMiddleMouse ||
    !deps.cessionEditActiveRef.current ||
    deps.timelapseModeRef.current ||
    deps.autoPaintEditActiveRef.current
  ) {
    return false;
  }
  const renderer = deps.rendererRef.current;
  const bw = deps.stateRef.current.boardWidth;
  const bh = deps.stateRef.current.boardHeight;
  const myFid = deps.stateRef.current.user?.faction_id ?? 0;
  const isRequest = deps.cessionEditDirectionRef.current === 'request';
  let ownerFid = isRequest ? deps.cessionTargetFactionIdRef.current : myFid;
  const tool = deps.cessionEditToolRef.current;
  if (!renderer || bw <= 0 || bh <= 0 || myFid <= 0 || deps.cessionSpacePanRef.current || tool === 'pan') {
    return false;
  }

  const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
  const bx = Math.max(0, Math.min(bw - 1, rawPos.x));
  const by = Math.max(0, Math.min(bh - 1, rawPos.y));
  const inBoard = rawPos.x >= 0 && rawPos.x < bw && rawPos.y >= 0 && rawPos.y < bh;

  if (tool === 'rect' && (ownerFid > 0 || isRequest)) {
    const prevTargetFactionId = deps.cessionTargetFactionIdRef.current;
    let autoSelectedTargetFactionId: number | undefined;
    if (isRequest && !e.altKey && deps.cessionSelectedKeysRef.current.size === 0 && inBoard) {
      const meta = deps.readCellOwnerAndTerrain(bx, by);
      ownerFid = tryAutoSelectRequestSourceFaction(deps, meta, isRequest, myFid, ownerFid);
      if (ownerFid !== prevTargetFactionId && deps.cessionTargetFactionIdRef.current === ownerFid) {
        autoSelectedTargetFactionId = ownerFid;
      }
    }
    deps.cessionRectDragRef.current = {
      active: true,
      pointerId: e.pointerId,
      mode: e.altKey ? 'remove' : 'add',
      startX: bx,
      startY: by,
      curX: bx,
      curY: by,
      ...(autoSelectedTargetFactionId !== undefined
        ? { prevTargetFactionId, autoSelectedTargetFactionId }
        : {}),
      ...(deps.cessionEditEpochRef ? { editEpoch: deps.cessionEditEpochRef.current } : {}),
    };
    deps.requestOverlayRedraw();
    return true;
  }

  if (tool === 'cell' || tool === 'erase') {
    const snapshotBefore = new Set(deps.cessionSelectedKeysRef.current);
    const prevTargetFactionId = deps.cessionTargetFactionIdRef.current;
    let autoSelectedTargetFactionId: number | undefined;
    const key = cellKey(bx, by, bw);
    const strokeMode: 'add' | 'remove' =
      tool === 'erase' || e.altKey
        ? 'remove'
        : inBoard && deps.cessionSelectedKeysRef.current.has(key)
          ? 'remove'
          : 'add';
    const visited = new Set<number>();
    if (inBoard) {
      visited.add(key);
      const meta = deps.readCellOwnerAndTerrain(bx, by);
      if (strokeMode === 'add') {
        ownerFid = tryAutoSelectRequestSourceFaction(deps, meta, isRequest, myFid, ownerFid);
        if (
          isRequest &&
          ownerFid !== prevTargetFactionId &&
          deps.cessionTargetFactionIdRef.current === ownerFid
        ) {
          autoSelectedTargetFactionId = ownerFid;
        }
      }
      if (ownerFid > 0 && meta && meta.terrain === 1 && meta.factionId === ownerFid) {
        const nextSet = new Set(deps.cessionSelectedKeysRef.current);
        let changed = false;
        if (strokeMode === 'add' && !nextSet.has(key)) {
          nextSet.add(key);
          changed = true;
        } else if (strokeMode === 'remove' && nextSet.has(key)) {
          nextSet.delete(key);
          changed = true;
        }
        if (changed) {
          deps.syncCessionSelectedKeys(nextSet);
          playSelectSound();
        }
      }
    }
    deps.cessionCellStrokeRef.current = {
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
      ...(autoSelectedTargetFactionId !== undefined
        ? { prevTargetFactionId, autoSelectedTargetFactionId }
        : {}),
      ...(deps.cessionEditEpochRef ? { editEpoch: deps.cessionEditEpochRef.current } : {}),
    };
    return true;
  }

  // tool === 'cluster' はドラッグパンと両立させるため handlePointerUp のクリック判定で処理する
  return false;
}

/** 割譲エディタの pointercancel を処理する */
export function cancelCessionPointer(deps: CessionPointerDeps, pointerId: number): void {
  if (deps.cessionRectDragRef.current?.pointerId === pointerId) {
    deps.cessionRectDragRef.current = null;
    deps.requestOverlayRedraw();
  }
  if (deps.cessionCellStrokeRef.current?.pointerId === pointerId) {
    deps.cessionCellStrokeRef.current = null;
  }
}

/** 割譲エディタの pointermove を処理する。消費した場合 true を返す */
export function handleCessionPointerMove(
  deps: CessionPointerDeps,
  e: PointerEvent,
  renderer: BoardGLRenderer
): boolean {
  const curEpoch = deps.cessionEditEpochRef?.current;
  const cessionRectDrag = deps.cessionRectDragRef.current;
  if (cessionRectDrag && cessionRectDrag.active && cessionRectDrag.pointerId === e.pointerId) {
    if (curEpoch !== undefined && cessionRectDrag.editEpoch !== curEpoch) {
      deps.cessionRectDragRef.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
    const bx = Math.max(0, Math.min(bw - 1, rawPos.x));
    const by = Math.max(0, Math.min(bh - 1, rawPos.y));
    if (cessionRectDrag.curX !== bx || cessionRectDrag.curY !== by) {
      cessionRectDrag.curX = bx;
      cessionRectDrag.curY = by;
      deps.requestOverlayRedraw();
    }
    return true;
  }

  const cessionStroke = deps.cessionCellStrokeRef.current;
  if (cessionStroke && cessionStroke.active && cessionStroke.pointerId === e.pointerId) {
    if (curEpoch !== undefined && cessionStroke.editEpoch !== curEpoch) {
      deps.cessionCellStrokeRef.current = null;
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const myFid = deps.stateRef.current.user?.faction_id ?? 0;
    const ownerFid =
      deps.cessionEditDirectionRef.current === 'request'
        ? deps.cessionTargetFactionIdRef.current
        : myFid;
    const buf = deps.buffersRef.current;
    if (buf && bw > 0 && bh > 0 && myFid > 0 && ownerFid > 0) {
      const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
      const tx = Math.max(0, Math.min(bw - 1, rawPos.x));
      const ty = Math.max(0, Math.min(bh - 1, rawPos.y));
      if (tx !== cessionStroke.lastX || ty !== cessionStroke.lastY) {
        cessionStroke.movedCell = true;
      }
      const pts = rasterizeLine(cessionStroke.lastX, cessionStroke.lastY, tx, ty);
      cessionStroke.lastX = tx;
      cessionStroke.lastY = ty;
      const candidateKeys: number[] = [];
      for (const pt of pts) {
        if (pt.x < 0 || pt.x >= bw || pt.y < 0 || pt.y >= bh) continue;
        const k = cellKey(pt.x, pt.y, bw);
        if (cessionStroke.visited.has(k)) continue;
        candidateKeys.push(k);
      }
      if (candidateKeys.length > 0) {
        const snap = sabTrySnapshotRead(buf.ctrl, () => {
          const owned: number[] = [];
          const raw = buf.rawCells;
          for (const k of candidateKeys) {
            const off = k * CELL_BYTES;
            const terrain = raw[off] & 1;
            const fid = raw[off + 4] | (raw[off + 5] << 8);
            if (terrain === 1 && fid === ownerFid) {
              owned.push(k);
            }
          }
          return owned;
        });
        if (snap.ok) {
          // 安定読取が成功した候補だけを訪問済みにし、読取競合した区間は同一ストローク内で再試行できるようにする
          for (const k of candidateKeys) {
            cessionStroke.visited.add(k);
          }
          const curEpochAfterRead = deps.cessionEditEpochRef?.current;
          if (curEpochAfterRead !== undefined && cessionStroke.editEpoch !== curEpochAfterRead) {
            deps.cessionCellStrokeRef.current = null;
            return true;
          }
          if (snap.value.length > 0) {
            const nextSet = new Set(deps.cessionSelectedKeysRef.current);
            let changed = false;
            for (const k of snap.value) {
              if (cessionStroke.mode === 'add') {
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
              deps.syncCessionSelectedKeys(nextSet);
            }
          }
        }
      }
    }
    return true;
  }

  return false;
}

/** 割譲エディタの pointerup を処理する。消費した場合 true を返す */
export function handleCessionPointerUp(deps: CessionPointerDeps, e: PointerEvent): boolean {
  const curEpoch = deps.cessionEditEpochRef?.current;
  const cessionRectDrag = deps.cessionRectDragRef.current;
  if (cessionRectDrag && cessionRectDrag.active && cessionRectDrag.pointerId === e.pointerId) {
    if (curEpoch !== undefined && cessionRectDrag.editEpoch !== curEpoch) {
      deps.cessionRectDragRef.current = null;
      deps.requestOverlayRedraw();
      return true;
    }
    const bw = deps.stateRef.current.boardWidth;
    const bh = deps.stateRef.current.boardHeight;
    const myFid = deps.stateRef.current.user?.faction_id ?? 0;
    const isRequest = deps.cessionEditDirectionRef.current === 'request';
    const ownerFid = isRequest ? deps.cessionTargetFactionIdRef.current : myFid;
    const buf = deps.buffersRef.current;
    const renderer = deps.rendererRef.current;
    if (buf && renderer && bw > 0 && bh > 0 && myFid > 0 && (ownerFid > 0 || isRequest)) {
      const rawPos = renderer.screenToBoard(e.clientX, e.clientY);
      const bx = Math.max(0, Math.min(bw - 1, rawPos.x));
      const by = Math.max(0, Math.min(bh - 1, rawPos.y));
      const canAutoSelect =
        !deps.cessionTargetLockedRef?.current &&
        isRequest &&
        cessionRectDrag.mode === 'add' &&
        deps.cessionSelectedKeysRef.current.size === 0;
      const snap = sabTrySnapshotRead(buf.ctrl, () => {
        const primaryKeys =
          ownerFid > 0
            ? collectFactionCellKeysInRect(
                buf.rawCells,
                buf.boardWidth,
                cessionRectDrag.startX,
                cessionRectDrag.startY,
                bx,
                by,
                ownerFid,
                buf.boardHeight
              )
            : [];
        if (primaryKeys.length > 0 || !canAutoSelect) {
          return { keys: primaryKeys, autoFid: 0 };
        }
        return findMajorityAdjacentFactionKeysInRect(
          buf.rawCells,
          buf.boardWidth,
          cessionRectDrag.startX,
          cessionRectDrag.startY,
          bx,
          by,
          myFid,
          deps.requestAdjacentFactionIdSetRef.current,
          buf.boardHeight
        );
      });
      const curEpochAfterRead = deps.cessionEditEpochRef?.current;
      if (curEpochAfterRead !== undefined && cessionRectDrag.editEpoch !== curEpochAfterRead) {
        deps.cessionRectDragRef.current = null;
        deps.requestOverlayRedraw();
        return true;
      }
      if (snap.ok && snap.value.keys.length > 0) {
        if (snap.value.autoFid > 0 && snap.value.autoFid !== ownerFid) {
          deps.onAutoSelectRequestSourceFaction(snap.value.autoFid);
        }
        const nextSet = new Set(deps.cessionSelectedKeysRef.current);
        let changed = false;
        for (const k of snap.value.keys) {
          if (cessionRectDrag.mode === 'add') {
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
          deps.syncCessionSelectedKeys(nextSet);
          playSelectSound();
        }
      }
    }
    deps.cessionRectDragRef.current = null;
    deps.requestOverlayRedraw();
    return true;
  }

  const cessionStroke = deps.cessionCellStrokeRef.current;
  if (cessionStroke && cessionStroke.active && cessionStroke.pointerId === e.pointerId) {
    deps.cessionCellStrokeRef.current = null;
    return true;
  }

  return false;
}

/** 割譲エディタのクリック（塊トグル選択）を処理する。割譲編集中なら true を返す */
export function handleCessionClick(
  deps: CessionPointerDeps,
  pos: { x: number; y: number }
): boolean {
  if (!deps.cessionEditActiveRef.current) return false;
  const myFid = deps.stateRef.current.user?.faction_id ?? 0;
  const isRequest = deps.cessionEditDirectionRef.current === 'request';
  let ownerFid = isRequest ? deps.cessionTargetFactionIdRef.current : myFid;
  const buf = deps.buffersRef.current;
  if (
    myFid > 0 &&
    buf &&
    !deps.cessionSpacePanRef.current &&
    deps.cessionEditToolRef.current === 'cluster'
  ) {
    const meta = deps.readCellOwnerAndTerrain(pos.x, pos.y);
    ownerFid = tryAutoSelectRequestSourceFaction(deps, meta, isRequest, myFid, ownerFid);
    if (ownerFid <= 0) {
      deps.addToast('要求先の隣接勢力を選択してください', 'info');
      return true;
    }
    const snap = deps.readRawCellsSnapshot(buf);
    if (!snap.ok) {
      deps.addToast('盤面更新中のため領土を取得できませんでした。再度お試しください', 'info');
      return true;
    }
    const cluster = collectConnectedFactionCluster(
      snap.value, buf.boardWidth, pos.x, pos.y, ownerFid, buf.boardHeight
    );
    if (cluster.length === 0) {
      deps.addToast(
        isRequest
          ? '選択中の要求先勢力の領土マスを選ぶと陸続きの領域を選択できます'
          : '自勢力の領土マスを選ぶと陸続きの領域を選択できます',
        'info'
      );
      return true;
    }
    const clickedKey = cellKey(pos.x, pos.y, buf.boardWidth);
    const nextSet = new Set(deps.cessionSelectedKeysRef.current);
    const removing = nextSet.has(clickedKey);
    for (const k of cluster) {
      if (removing) {
        nextSet.delete(k);
      } else {
        nextSet.add(k);
      }
    }
    deps.syncCessionSelectedKeys(nextSet);
    playSelectSound();
  }
  return true;
}
