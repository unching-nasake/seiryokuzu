import { useCallback, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { BoardGLRenderer } from '../../renderer/glRenderer';
import { api, ApiError } from '../../shared/api';
import {
  areAutoPaintDraftsEqual,
  areAutoPaintTargetsEqual,
  AutoPaintCaptureColorMode,
  AutoPaintCaptureMergeMode,
  AutoPaintCaptureSelectMode,
  AutoPaintEditTool,
  AutoPaintRectHandle,
  AutoPaintTargetsSummary,
  buildAutoPaintDraftFromUser,
  resumeAutoPaintDraft,
  autoPaintPatchVersions,
  calcAutoPaintRectsArea,
  cloneAutoPaintTargets,
  eraseAutoPaintTargetAt,
  findTopAutoPaintRectAt,
  formatAutoPaintApSummary,
  MAX_AUTO_PAINT_CELLS,
  pushAutoPaintUndo,
  reorderAutoPaintRect,
  summarizeAutoPaintTargets,
} from '../../shared/autoPaint';
import {
  AutoPaintDraft,
  AutoPaintRect,
  AutoPaintTargets,
  CELL_BYTES,
  FactionSummary,
  normalizeAutoPaintTargets,
  SeasonPhase,
  UserProfile,
} from '../../shared/protocol';
import { sabTrySnapshotRead, SharedBoardBuffers } from '../../shared/sab';
import { loadBoolPref } from '../appHelpers';
import {
  computeTransformedRect,
  hitTestRectHandle,
  MOUSE_RECT_HANDLE_THRESHOLD_PX,
  TOUCH_RECT_HANDLE_THRESHOLD_PX,
} from './autoPaintGeometry';
import { isAutoPaintCaptureBusy } from './canvasInteraction/autoPaintPointer';
import { AddToastFn, RefBox } from './useNotificationController';

export interface AutoPaintRectDragState {
  active: boolean;
  kind: 'rect' | 'capture';
  pointerId: number;
  startX: number;
  startY: number;
  curX: number;
  curY: number;
  moved: boolean;
}

export interface AutoPaintRectTransformState {
  active: boolean;
  pointerId: number;
  rectIndex: number;
  mode: 'move' | AutoPaintRectHandle;
  startX: number;
  startY: number;
  origRect: AutoPaintRect;
  curRect: AutoPaintRect;
  origDraft?: AutoPaintDraft;
  origTargetsSnapshot: AutoPaintTargets;
  moved: boolean;
}

export interface AutoPaintCellStrokeState {
  active: boolean;
  pointerId: number;
  mode: 'paint' | 'remove' | 'erase';
  visited: Set<string>;
  lastX: number;
  lastY: number;
  limitNotified: boolean;
  rectsAllowed: boolean;
  snapshotBefore: AutoPaintTargets;
  mutated: boolean;
  isTouch?: boolean;
  startedAt?: number;
  movedCell?: boolean;
  prevSelectedRectIndex?: number | null;
  expectedTargets?: AutoPaintTargets;
}

export interface UseAutoPaintEditorParams {
  stateRef: RefBox<{
    user: UserProfile | null;
    factions: FactionSummary[];
    myWarSet: Set<number>;
  }>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  canvasRef: RefBox<HTMLCanvasElement | null>;
  rendererRef: RefBox<BoardGLRenderer | null>;
  user: UserProfile | null;
  seasonPhase: SeasonPhase;
  boardWidth: number;
  boardHeight: number;
  boardLoaded: boolean;
  myWarSet: Set<number>;
  maxLayers: number;
  autoPaintEditActiveRef: RefBox<boolean>;
  timelapseModeRef?: RefBox<boolean>;
  resetAutoPaintEditSessionRef: RefBox<() => void>;
  resetCessionStateRef: RefBox<() => void>;
  exitMultiSelectModeRef: RefBox<() => void>;
  multiSelectRunningRef: RefBox<boolean>;
  scheduleAutoPaintSummaryRefreshRef: RefBox<() => void>;
  forceRefreshMetadataRef: RefBox<() => Promise<void>>;
  clientInstanceIdRef: RefBox<string>;
  syncUserAutoPaint: (payload: unknown) => UserProfile | null;
  requestOverlayRedraw: () => void;
  closeModal: () => void;
  openAutoPaintModal: () => void;
  addToast: AddToastFn;
  recordRecentColor: (colorId: number) => void;
}

/**
 * 自動塗り範囲・マスマップエディタの編集状態、Undo/Redo、ブラシ操作、保存を一括管理するフック
 */
const EMPTY_AUTO_PAINT_SUMMARY: AutoPaintTargetsSummary = {
  rectAreaTotal: 0,
  uniqueCells: 0,
  landCells: 0,
  seaCells: 0,
  actionableExpand: 0,
  actionableReinforce: 0,
  actionableRecolor: 0,
  nonWarEnemyCells: 0,
  alreadyDoneCells: 0,
};

/** 自動塗り個別マス一覧へストローク（追加/色変更/削除）を適用した結果を返す */
export function applyAutoPaintCellStrokeToTargets(
  cells: ReadonlyArray<{ x: number; y: number; color_id?: number | null }>,
  points: ReadonlyArray<{ x: number; y: number }>,
  mode: 'paint' | 'remove',
  brushCid: number | null,
  maxCells = MAX_AUTO_PAINT_CELLS
): {
  cells: Array<{ x: number; y: number; color_id?: number | null }>;
  changed: boolean;
  hitLimit: boolean;
} {
  if (points.length === 0) {
    return { cells: cells.slice(), changed: false, hitLimit: false };
  }
  if (mode === 'paint') {
    const nextCells = cells.slice();
    const idxByCoord = new Map<string, number>();
    for (let i = 0; i < nextCells.length; i++) {
      idxByCoord.set(`${nextCells[i].x},${nextCells[i].y}`, i);
    }
    let changed = false;
    let hitLimit = false;
    for (const pt of points) {
      const key = `${pt.x},${pt.y}`;
      const existingIdx = idxByCoord.get(key);
      const nextCell = {
        x: pt.x,
        y: pt.y,
        ...(brushCid !== null ? { color_id: brushCid } : {}),
      };
      if (existingIdx !== undefined) {
        const prevCid = nextCells[existingIdx].color_id ?? null;
        if (prevCid !== brushCid) {
          nextCells[existingIdx] = nextCell;
          changed = true;
        }
      } else if (nextCells.length >= maxCells) {
        hitLimit = true;
      } else {
        idxByCoord.set(key, nextCells.length);
        nextCells.push(nextCell);
        changed = true;
      }
    }
    return { cells: nextCells, changed, hitLimit };
  }

  const removeKeys = new Set(points.map((pt) => `${pt.x},${pt.y}`));
  const nextCells = cells.filter((c) => !removeKeys.has(`${c.x},${c.y}`));
  return {
    cells: nextCells,
    changed: nextCells.length !== cells.length,
    hitLimit: false,
  };
}

export function useAutoPaintEditor({
  stateRef,
  buffersRef,
  canvasRef,
  rendererRef,
  user,
  seasonPhase,
  boardWidth: boardW,
  boardHeight: boardH,
  boardLoaded,
  myWarSet,
  maxLayers,
  autoPaintEditActiveRef,
  timelapseModeRef,
  resetAutoPaintEditSessionRef,
  resetCessionStateRef,
  exitMultiSelectModeRef,
  multiSelectRunningRef,
  scheduleAutoPaintSummaryRefreshRef,
  forceRefreshMetadataRef,
  clientInstanceIdRef,
  syncUserAutoPaint,
  requestOverlayRedraw,
  closeModal,
  openAutoPaintModal,
  addToast,
  recordRecentColor,
}: UseAutoPaintEditorParams) {
  const [showAutoPaintTargets, setShowAutoPaintTargets] = useState<boolean>(() =>
    loadBoolPref('seiryokuzu_show_auto_paint_targets', true)
  );
  const showAutoPaintTargetsRef = useRef<boolean>(showAutoPaintTargets);
  showAutoPaintTargetsRef.current = showAutoPaintTargets;

  const [autoPaintEditActive, setAutoPaintEditActive] = useState<boolean>(false);
  autoPaintEditActiveRef.current = autoPaintEditActive;

  const [autoPaintEditTool, setAutoPaintEditTool] = useState<AutoPaintEditTool>('rect');
  const autoPaintEditToolRef = useRef<AutoPaintEditTool>('rect');
  autoPaintEditToolRef.current = autoPaintEditTool;
  const autoPaintPrevDrawToolRef = useRef<'rect' | 'cell' | 'capture'>('rect');

  const [autoPaintBrushColor, setAutoPaintBrushColor] = useState<number | null>(null);
  const autoPaintBrushColorRef = useRef<number | null>(null);
  autoPaintBrushColorRef.current = autoPaintBrushColor;

  const canRecolorPerm = Boolean(user?.permissions.can_recolor);
  const prevCanRecolorPermRef = useRef<boolean>(canRecolorPerm);
  const [autoPaintCaptureColorMode, setAutoPaintCaptureColorMode] =
    useState<AutoPaintCaptureColorMode>(() => (canRecolorPerm ? 'colors' : 'faction'));
  const autoPaintCaptureColorModeRef = useRef<AutoPaintCaptureColorMode>(autoPaintCaptureColorMode);
  autoPaintCaptureColorModeRef.current = autoPaintCaptureColorMode;

  const [autoPaintCaptureMergeMode, setAutoPaintCaptureMergeMode] =
    useState<AutoPaintCaptureMergeMode>('merge');
  const autoPaintCaptureMergeModeRef = useRef<AutoPaintCaptureMergeMode>('merge');
  autoPaintCaptureMergeModeRef.current = autoPaintCaptureMergeMode;

  const [autoPaintCaptureSelectMode, setAutoPaintCaptureSelectMode] =
    useState<AutoPaintCaptureSelectMode>('rect');
  const autoPaintCaptureSelectModeRef = useRef<AutoPaintCaptureSelectMode>('rect');
  autoPaintCaptureSelectModeRef.current = autoPaintCaptureSelectMode;

  useEffect(() => {
    if (prevCanRecolorPermRef.current !== canRecolorPerm) {
      prevCanRecolorPermRef.current = canRecolorPerm;
      const fallback: AutoPaintCaptureColorMode = canRecolorPerm ? 'colors' : 'faction';
      autoPaintCaptureColorModeRef.current = fallback;
      setAutoPaintCaptureColorMode(fallback);
    }
  }, [canRecolorPerm]);

  const [autoPaintDraft, setAutoPaintDraft] = useState<AutoPaintDraft | null>(null);
  const autoPaintDraftRef = useRef<AutoPaintDraft | null>(null);
  autoPaintDraftRef.current = autoPaintDraft;
  const autoPaintDraftFactionIdRef = useRef<number | null>(null);
  const autoPaintDraftRevRef = useRef<number>(0);
  const autoPaintModalSaveIdRef = useRef<number>(0);

  const [autoPaintSaving, setAutoPaintSaving] = useState<boolean>(false);
  const autoPaintSavingRef = useRef<boolean>(false);
  const saveGeneration = useRef(0);
  useEffect(() => () => {
    saveGeneration.current += 1;
  }, []);
  const autoPaintEditFromModalRef = useRef<boolean>(false);

  const autoPaintUndoStackRef = useRef<AutoPaintTargets[]>([]);
  const autoPaintRedoStackRef = useRef<AutoPaintTargets[]>([]);
  const [autoPaintHistoryCounts, setAutoPaintHistoryCounts] = useState<{
    undo: number;
    redo: number;
  }>({ undo: 0, redo: 0 });

  const [autoPaintSelectedRectIndex, setAutoPaintSelectedRectIndex] = useState<number | null>(null);
  const autoPaintSelectedRectIndexRef = useRef<number | null>(null);
  autoPaintSelectedRectIndexRef.current = autoPaintSelectedRectIndex;

  const [autoPaintSpacePan, setAutoPaintSpacePan] = useState<boolean>(false);
  const autoPaintSpacePanRef = useRef<boolean>(false);
  autoPaintSpacePanRef.current = autoPaintSpacePan;

  const [autoPaintHoverHandle, setAutoPaintHoverHandle] = useState<AutoPaintRectHandle | null>(
    null
  );
  const autoPaintRectDragRef = useRef<AutoPaintRectDragState | null>(null);
  const autoPaintRectTransformRef = useRef<AutoPaintRectTransformState | null>(null);
  const autoPaintCellStrokeRef = useRef<AutoPaintCellStrokeState | null>(null);
  const lastAutoPaintSummaryRef = useRef<AutoPaintTargetsSummary | null>(null);
  const [autoPaintStrokeEndSeq, setAutoPaintStrokeEndSeq] = useState<number>(0);

  const finishAutoPaintCellStroke = useCallback(() => {
    setAutoPaintStrokeEndSeq((s) => s + 1);
  }, []);

  const syncAutoPaintHistoryCounts = useCallback(() => {
    setAutoPaintHistoryCounts({
      undo: autoPaintUndoStackRef.current.length,
      redo: autoPaintRedoStackRef.current.length,
    });
  }, []);

  const commitAutoPaintTargetsChange = useCallback(
    (
      nextTargets: AutoPaintTargets,
      opts?: { pushUndo?: boolean; prevSnapshot?: AutoPaintTargets }
    ) => {
      const curDraft = autoPaintDraftRef.current;
      if (!curDraft || autoPaintSavingRef.current) return;
      if (opts?.pushUndo !== false) {
        const snapshot = opts?.prevSnapshot ?? curDraft.targets;
        autoPaintUndoStackRef.current = pushAutoPaintUndo(autoPaintUndoStackRef.current, snapshot);
        autoPaintRedoStackRef.current = [];
        syncAutoPaintHistoryCounts();
      }
      const next: AutoPaintDraft = {
        ...curDraft,
        targets: nextTargets,
      };
      // 下書き変更（Delete/Undo/Redo等）で進行中の矩形変形を即座に失効させる
      autoPaintRectTransformRef.current = null;
      autoPaintDraftRef.current = next;
      setAutoPaintDraft(next);
      const curSel = autoPaintSelectedRectIndexRef.current;
      if (curSel !== null && curSel >= nextTargets.rects.length) {
        autoPaintSelectedRectIndexRef.current = null;
        setAutoPaintSelectedRectIndex(null);
      }
      requestOverlayRedraw();
    },
    [requestOverlayRedraw, syncAutoPaintHistoryCounts]
  );

  const handleAutoPaintUndo = useCallback(() => {
    const curDraft = autoPaintDraftRef.current;
    if (!curDraft || autoPaintSavingRef.current) return;
    if (
      autoPaintCellStrokeRef.current?.active ||
      autoPaintRectTransformRef.current?.active ||
      autoPaintRectDragRef.current?.active
    ) {
      return;
    }
    const undoStack = autoPaintUndoStackRef.current;
    if (undoStack.length === 0) return;
    const prevTargets = undoStack[undoStack.length - 1];
    autoPaintUndoStackRef.current = undoStack.slice(0, -1);
    autoPaintRedoStackRef.current = pushAutoPaintUndo(
      autoPaintRedoStackRef.current,
      curDraft.targets
    );
    syncAutoPaintHistoryCounts();
    commitAutoPaintTargetsChange(cloneAutoPaintTargets(prevTargets), { pushUndo: false });
  }, [commitAutoPaintTargetsChange, syncAutoPaintHistoryCounts]);

  const handleAutoPaintRedo = useCallback(() => {
    const curDraft = autoPaintDraftRef.current;
    if (!curDraft || autoPaintSavingRef.current) return;
    if (
      autoPaintCellStrokeRef.current?.active ||
      autoPaintRectTransformRef.current?.active ||
      autoPaintRectDragRef.current?.active
    ) {
      return;
    }
    const redoStack = autoPaintRedoStackRef.current;
    if (redoStack.length === 0) return;
    const nextTargets = redoStack[redoStack.length - 1];
    autoPaintRedoStackRef.current = redoStack.slice(0, -1);
    autoPaintUndoStackRef.current = pushAutoPaintUndo(
      autoPaintUndoStackRef.current,
      curDraft.targets
    );
    syncAutoPaintHistoryCounts();
    commitAutoPaintTargetsChange(cloneAutoPaintTargets(nextTargets), { pushUndo: false });
  }, [commitAutoPaintTargetsChange, syncAutoPaintHistoryCounts]);

  const resetAutoPaintEditSession = useCallback(() => {
    saveGeneration.current += 1;
    autoPaintSavingRef.current = false;
    setAutoPaintSaving(false);
    autoPaintEditFromModalRef.current = false;
    autoPaintRectDragRef.current = null;
    autoPaintRectTransformRef.current = null;
    autoPaintCellStrokeRef.current = null;
    autoPaintUndoStackRef.current = [];
    autoPaintRedoStackRef.current = [];
    setAutoPaintHistoryCounts({ undo: 0, redo: 0 });
    autoPaintSelectedRectIndexRef.current = null;
    setAutoPaintSelectedRectIndex(null);
    autoPaintSpacePanRef.current = false;
    setAutoPaintSpacePan(false);
    setAutoPaintHoverHandle(null);
    autoPaintEditActiveRef.current = false;
    setAutoPaintEditActive(false);
    autoPaintDraftFactionIdRef.current = null;
    autoPaintDraftRef.current = null;
    autoPaintDraftRevRef.current += 1;
    setAutoPaintDraft(null);
    requestOverlayRedraw();
  }, [requestOverlayRedraw]);
  resetAutoPaintEditSessionRef.current = resetAutoPaintEditSession;

  const exitAutoPaintEditMode = useCallback(
    (restoreModal: boolean) => {
      autoPaintRectDragRef.current = null;
      autoPaintRectTransformRef.current = null;
      autoPaintCellStrokeRef.current = null;
      autoPaintSpacePanRef.current = false;
      setAutoPaintSpacePan(false);
      setAutoPaintHoverHandle(null);
      autoPaintEditActiveRef.current = false;
      setAutoPaintEditActive(false);
      // 未編集のまま範囲編集を終了した場合は、他端末からの同期を妨げないよう下書きを破棄する
      const curDraft = autoPaintDraftRef.current;
      if (
        curDraft !== null &&
        areAutoPaintDraftsEqual(curDraft, buildAutoPaintDraftFromUser(stateRef.current.user))
      ) {
        autoPaintDraftFactionIdRef.current = null;
        autoPaintDraftRef.current = null;
        autoPaintDraftRevRef.current += 1;
        setAutoPaintDraft(null);
      }
      if (restoreModal && autoPaintEditFromModalRef.current) {
        openAutoPaintModal();
      }
      requestOverlayRedraw();
    },
    [openAutoPaintModal, requestOverlayRedraw, stateRef]
  );

  const startAutoPaintEditFromModal = useCallback(
    (draft: AutoPaintDraft, initialTool: 'rect' | 'cell' | 'capture' = 'rect') => {
      if (timelapseModeRef?.current) {
        addToast(
          'タイムラプス再生中はマップ上で自動塗り範囲を編集できません。再生を終了してから操作してください',
          'info'
        );
        return;
      }
      if (multiSelectRunningRef.current) {
        addToast('一括実行中は自動塗り範囲編集へ切り替えできません', 'info');
        return;
      }
      resetCessionStateRef.current();
      exitMultiSelectModeRef.current();
      const curFactionId = stateRef.current.user?.faction_id ?? null;
      const prevDraft = autoPaintDraftRef.current;
      const sameSession =
        prevDraft !== null &&
        autoPaintDraftFactionIdRef.current !== null &&
        autoPaintDraftFactionIdRef.current === curFactionId;
      const normalized: AutoPaintDraft = {
        ...draft,
        editBase: draft.editBase ?? buildAutoPaintDraftFromUser(stateRef.current.user),
        baseVersion: draft.baseVersion ?? stateRef.current.user?.auto_paint_version,
        targets: normalizeAutoPaintTargets(draft.targets),
      };
      autoPaintEditFromModalRef.current = true;
      autoPaintDraftFactionIdRef.current = curFactionId;
      autoPaintDraftRef.current = normalized;
      autoPaintDraftRevRef.current += 1;
      setAutoPaintDraft(normalized);
      if (!sameSession) {
        autoPaintUndoStackRef.current = [];
        autoPaintRedoStackRef.current = [];
        setAutoPaintHistoryCounts({ undo: 0, redo: 0 });
      } else if (!areAutoPaintTargetsEqual(prevDraft.targets, normalized.targets)) {
        autoPaintUndoStackRef.current = pushAutoPaintUndo(
          autoPaintUndoStackRef.current,
          prevDraft.targets
        );
        autoPaintRedoStackRef.current = [];
        syncAutoPaintHistoryCounts();
      }
      autoPaintSelectedRectIndexRef.current = null;
      setAutoPaintSelectedRectIndex(null);
      autoPaintSpacePanRef.current = false;
      setAutoPaintSpacePan(false);
      setAutoPaintHoverHandle(null);
      autoPaintPrevDrawToolRef.current = initialTool;
      setAutoPaintEditTool(initialTool);
      if (!stateRef.current.user?.permissions.can_recolor) {
        autoPaintCaptureColorModeRef.current = 'faction';
        setAutoPaintCaptureColorMode('faction');
      }
      autoPaintEditActiveRef.current = true;
      setAutoPaintEditActive(true);
      closeModal();
      requestOverlayRedraw();
    },
    [
      addToast,
      closeModal,
      exitMultiSelectModeRef,
      multiSelectRunningRef,
      requestOverlayRedraw,
      resetCessionStateRef,
      stateRef,
      syncAutoPaintHistoryCounts,
      timelapseModeRef,
    ]
  );

  useEffect(() => {
    if (!autoPaintEditActive && !autoPaintDraft) return;
    if (
      !user ||
      user.faction_id <= 0 ||
      seasonPhase !== 'active' ||
      (autoPaintDraftFactionIdRef.current !== null &&
        user.faction_id !== autoPaintDraftFactionIdRef.current)
    ) {
      const wasEditing = autoPaintEditActive;
      resetAutoPaintEditSession();
      if (wasEditing) {
        addToast(
          seasonPhase !== 'active'
            ? 'フェーズが切り替わったため自動塗り範囲編集を終了しました'
            : '所属勢力の状態が変化したため自動塗り範囲編集を終了しました',
          'info'
        );
      }
    } else if (user.faction_allow_auto_paint === false) {
      const wasEditing = autoPaintEditActive;
      resetAutoPaintEditSession();
      if (wasEditing) {
        addToast('所属勢力で自動塗りが禁止されたため範囲編集を終了しました', 'info');
      }
    }
  }, [autoPaintEditActive, autoPaintDraft, user, seasonPhase, resetAutoPaintEditSession, addToast]);

  const hitTestSelectedAutoPaintRectHandle = useCallback(
    (clientX: number, clientY: number, isTouch = false): AutoPaintRectHandle | null => {
      const selIdx = autoPaintSelectedRectIndexRef.current;
      const curDraft = autoPaintDraftRef.current;
      const renderer = rendererRef.current;
      const canvas = canvasRef.current;
      if (
        selIdx === null ||
        !curDraft ||
        !renderer ||
        !canvas ||
        selIdx < 0 ||
        selIdx >= curDraft.targets.rects.length
      ) {
        return null;
      }
      return hitTestRectHandle(
        curDraft.targets.rects[selIdx],
        clientX,
        clientY,
        canvas.getBoundingClientRect(),
        renderer.camera,
        isTouch ? TOUCH_RECT_HANDLE_THRESHOLD_PX : MOUSE_RECT_HANDLE_THRESHOLD_PX
      );
    },
    [canvasRef, rendererRef]
  );

  const computeTransformedAutoPaintRect = useCallback(
    (
      tr: {
        mode: 'move' | AutoPaintRectHandle;
        startX: number;
        startY: number;
        origRect: AutoPaintRect;
      },
      curBx: number,
      curBy: number,
      boardWidth: number,
      boardHeight = boardWidth
    ): AutoPaintRect => computeTransformedRect(tr, curBx, curBy, boardWidth, boardHeight),
    []
  );

  const applyAutoPaintCellStrokeBatch = useCallback(
    (
      points: ReadonlyArray<{ x: number; y: number }>,
      mode: 'paint' | 'remove'
    ): { changed: boolean; hitLimit: boolean } => {
      const curDraft = autoPaintDraftRef.current;
      if (!curDraft || points.length === 0) return { changed: false, hitLimit: false };
      const res = applyAutoPaintCellStrokeToTargets(
        curDraft.targets.cells,
        points,
        mode,
        autoPaintBrushColorRef.current
      );
      if (res.changed) {
        const next: AutoPaintDraft = {
          ...curDraft,
          targets: {
            ...curDraft.targets,
            cells: res.cells,
          },
        };
        autoPaintDraftRef.current = next;
        setAutoPaintDraft(next);
      }
      return { changed: res.changed, hitLimit: res.hitLimit };
    },
    []
  );

  const pickAutoPaintBrushAt = useCallback(
    (bx: number, by: number) => {
      const curDraft = autoPaintDraftRef.current;
      let matchedTarget = false;
      let pickedColor: number | null = null;
      if (curDraft) {
        const matchedCell = [...curDraft.targets.cells]
          .reverse()
          .find((c) => c.x === bx && c.y === by);
        if (matchedCell) {
          matchedTarget = true;
          pickedColor = typeof matchedCell.color_id === 'number' ? matchedCell.color_id : null;
        } else {
          const hitRectIdx = findTopAutoPaintRectAt(curDraft.targets.rects, bx, by);
          if (hitRectIdx >= 0) {
            matchedTarget = true;
            const matchedRect = curDraft.targets.rects[hitRectIdx];
            pickedColor = typeof matchedRect.color_id === 'number' ? matchedRect.color_id : null;
          }
        }
      }

      if (!matchedTarget) {
        const buf = buffersRef.current;
        const bufW = buf?.boardWidth ?? 0;
        const bufH = buf?.boardHeight ?? 0;
        if (buf && bx >= 0 && bx < bufW && by >= 0 && by < bufH) {
          const snap = sabTrySnapshotRead(buf.ctrl, () => {
            const off = (by * bufW + bx) * CELL_BYTES;
            const raw = buf.rawCells;
            return {
              terrain: raw[off] & 1,
              fid: raw[off + 4] | (raw[off + 5] << 8),
              colorId: raw[off + 1] & 0xff,
            };
          });
          if (snap.ok && snap.value.terrain === 1 && snap.value.fid !== 0) {
            pickedColor = snap.value.colorId;
          }
        }
      }

      if (!matchedTarget && pickedColor === null) {
        addToast('指定済み範囲・マスまたは盤面の領土色から色を取得できます', 'info');
        return;
      }
      autoPaintBrushColorRef.current = pickedColor;
      setAutoPaintBrushColor(pickedColor);
      if (pickedColor !== null) {
        recordRecentColor(pickedColor);
      }
      setAutoPaintEditTool(autoPaintPrevDrawToolRef.current);
      addToast(
        pickedColor !== null
          ? `ブラシ色を #${pickedColor} に設定しました`
          : 'ブラシ色を勢力色（色指定なし）に設定しました',
        'info'
      );
    },
    [addToast, buffersRef, recordRecentColor]
  );

  const applyAutoPaintEraseAt = useCallback(
    (
      bx: number,
      by: number,
      rectsAllowed: boolean = true,
      pushUndo: boolean = true
    ): { changed: boolean; erasedKind: 'cell' | 'rect' | null } => {
      const curDraft = autoPaintDraftRef.current;
      if (!curDraft) return { changed: false, erasedKind: null };
      const res = eraseAutoPaintTargetAt(curDraft.targets, bx, by, { rectsAllowed });
      if (!res.changed) return { changed: false, erasedKind: null };
      if (res.erasedKind === 'rect' && res.erasedRectIndex >= 0) {
        const curSel = autoPaintSelectedRectIndexRef.current;
        if (curSel !== null) {
          const nextSel =
            curSel === res.erasedRectIndex
              ? null
              : curSel > res.erasedRectIndex
                ? curSel - 1
                : curSel;
          if (nextSel !== curSel) {
            autoPaintSelectedRectIndexRef.current = nextSel;
            setAutoPaintSelectedRectIndex(nextSel);
          }
        }
      }
      if (pushUndo) {
        commitAutoPaintTargetsChange(res.targets);
      } else {
        const next: AutoPaintDraft = {
          ...curDraft,
          targets: res.targets,
        };
        autoPaintDraftRef.current = next;
        setAutoPaintDraft(next);
        const curSel = autoPaintSelectedRectIndexRef.current;
        if (curSel !== null && curSel >= res.targets.rects.length) {
          autoPaintSelectedRectIndexRef.current = null;
          setAutoPaintSelectedRectIndex(null);
        }
        requestOverlayRedraw();
      }
      return { changed: true, erasedKind: res.erasedKind };
    },
    [commitAutoPaintTargetsChange, requestOverlayRedraw]
  );

  const handleSaveAutoPaintFromEditor = useCallback(async () => {
    const curDraft = autoPaintDraftRef.current;
    if (!curDraft || autoPaintSavingRef.current) return;
    if (isAutoPaintCaptureBusy(curDraft, autoPaintRectDragRef.current)) {
      addToast('キャプチャ処理が完了してから保存してください', 'info');
      return;
    }
    if (stateRef.current.user?.faction_allow_auto_paint === false) {
      addToast('所属勢力で自動塗り機能が禁止されているため保存できません', 'error');
      resetAutoPaintEditSession();
      return;
    }
    if (
      curDraft.enabled &&
      curDraft.targets.rects.length === 0 &&
      curDraft.targets.cells.length === 0
    ) {
      addToast(
        '自動塗りを ON のまま保存するには、範囲またはマスを1つ以上指定してください',
        'error'
      );
      return;
    }
    const owner = stateRef.current.user;
    if (!owner) return;
    const generation = ++saveGeneration.current;
    const stillEditing = () =>
      generation === saveGeneration.current &&
      stateRef.current.user?.id === owner.id &&
      stateRef.current.user?.logout_id === owner.logout_id &&
      stateRef.current.user?.faction_id === owner.faction_id &&
      autoPaintDraftRef.current === curDraft;
    autoPaintSavingRef.current = true;
    setAutoPaintSaving(true);
    try {
      const baseDraft = curDraft.editBase ?? buildAutoPaintDraftFromUser(owner);
      const patchPayload: Parameters<typeof api.updateAutoPaint>[0] = {
        expected_faction_id: owner.faction_id,
      };
      if (curDraft.enabled !== baseDraft.enabled) {
        patchPayload.enabled = curDraft.enabled;
      }
      if (curDraft.pct !== baseDraft.pct) {
        patchPayload.pct = curDraft.pct;
      }
      if (curDraft.ap_mode !== baseDraft.ap_mode) {
        patchPayload.ap_mode = curDraft.ap_mode;
      }
      if (curDraft.reserve_ap !== baseDraft.reserve_ap) {
        patchPayload.reserve_ap = curDraft.reserve_ap;
      }
      if (baseDraft.mode !== 'targeted') {
        patchPayload.mode = 'targeted';
      }
      if (curDraft.target_layers !== baseDraft.target_layers) {
        patchPayload.target_layers = curDraft.target_layers;
      }
      if (!areAutoPaintTargetsEqual(curDraft.targets, baseDraft.targets)) {
        patchPayload.targets = curDraft.targets;
      }
      Object.assign(patchPayload, autoPaintPatchVersions(patchPayload, curDraft));
      const res = await api.updateAutoPaint(patchPayload, {
        actor: owner,
        clientId: clientInstanceIdRef.current,
      });
      if (!stillEditing()) return;
      syncUserAutoPaint(res);
      const savedTargets = normalizeAutoPaintTargets(res.auto_paint_targets);
      const savedEnabled = res.auto_paint_enabled;
      const savedApMode = res.auto_paint_ap_mode === 'reserve' ? 'reserve' : 'ratio';
      const savedPct = res.auto_paint_pct;
      const savedReserveAp = res.auto_paint_reserve_ap;
      resetAutoPaintEditSession();
      void forceRefreshMetadataRef.current().catch(() => {});
      if (savedEnabled) {
        addToast(
          `自動塗り（ON / ${formatAutoPaintApSummary(savedApMode, savedPct, savedReserveAp)}）の範囲指定を保存しました（矩形 ${savedTargets.rects.length} 件 / 個別マス ${savedTargets.cells.length} 件）`,
          'success'
        );
      } else {
        addToast(
          '範囲指定を保存しました（自動塗りは現在 OFF です）',
          'info'
        );
      }
    } catch (err) {
      if (stillEditing() && err instanceof ApiError && err.status === 409) {
        // 地図上の案を保持したまま、設定画面で最新値と比較できるようにする。
        const conflict = { ...curDraft, conflictVersion: curDraft.baseVersion ?? 0 };
        autoPaintDraftRef.current = conflict;
        setAutoPaintDraft(conflict);
        autoPaintDraftRevRef.current += 1;
        exitAutoPaintEditMode(false);
        openAutoPaintModal();
        addToast(err.message, 'error');
        void forceRefreshMetadataRef.current().catch(() => {});
      }
      if (stillEditing()) addToast((err as Error).message, 'error');
    } finally {
      if (generation === saveGeneration.current) {
        autoPaintSavingRef.current = false;
        setAutoPaintSaving(false);
      }
    }
  }, [addToast, clientInstanceIdRef, exitAutoPaintEditMode, openAutoPaintModal, forceRefreshMetadataRef, resetAutoPaintEditSession, stateRef, syncUserAutoPaint]);

  const summarizeAutoPaintTargetsSafely = useCallback(
    (
      targets: AutoPaintTargets,
      targetLayers: number
    ): AutoPaintTargetsSummary => {
      const buf = buffersRef.current;
      const raw =
        boardLoaded && buf && buf.boardWidth === boardW && buf.boardHeight === boardH
          ? buf.rawCells
          : null;
      const baseArgs = {
        targets,
        boardWidth: boardW,
        boardHeight: boardH,
        myFactionId: user?.faction_id ?? 0,
        warFactionIds: myWarSet,
        maxLayers,
        targetLayers,
        canRecolor: Boolean(user?.permissions.can_recolor),
      };
      if (!raw) {
        return summarizeAutoPaintTargets({ ...baseArgs, rawCells: null });
      }
      // 対象セルの集計中に書き込みがあれば結果を捨て、次の更新で再試行する。
      const snap = sabTrySnapshotRead(buf?.ctrl, () =>
        summarizeAutoPaintTargets({ ...baseArgs, rawCells: raw }), 1
      );
      if (snap.ok) {
        lastAutoPaintSummaryRef.current = snap.value;
        return snap.value;
      }
      scheduleAutoPaintSummaryRefreshRef.current();
      return lastAutoPaintSummaryRef.current ??
        summarizeAutoPaintTargets({ ...baseArgs, rawCells: null });
    },
    [
      buffersRef,
      boardLoaded,
      boardW,
      boardH,
      user?.faction_id,
      user?.permissions.can_recolor,
      myWarSet,
      maxLayers,
      scheduleAutoPaintSummaryRefreshRef,
    ]
  );

  const autoPaintSummary = useCallback(() => {
    if (!autoPaintEditActive || !autoPaintDraft) {
      return EMPTY_AUTO_PAINT_SUMMARY;
    }
    // なぞり描画中は 50,000 マスの同期走査をスキップし、ストローク終了時に最新値へ再計算する
    if (autoPaintCellStrokeRef.current?.active && lastAutoPaintSummaryRef.current) {
      return {
        ...lastAutoPaintSummaryRef.current,
        rectAreaTotal: calcAutoPaintRectsArea(autoPaintDraft.targets.rects),
      };
    }
    return summarizeAutoPaintTargetsSafely(
      autoPaintDraft.targets,
      autoPaintDraft.target_layers ?? 0
    );
  }, [
    autoPaintEditActive,
    autoPaintDraft,
    autoPaintStrokeEndSeq,
    summarizeAutoPaintTargetsSafely,
  ]);

  useEffect(() => {
    const draft = autoPaintDraftRef.current;
    if (!autoPaintEditActive || !draft || !user || autoPaintSavingRef.current) return;
    const next = resumeAutoPaintDraft(draft, buildAutoPaintDraftFromUser(user), user?.auto_paint_version);
    if (!areAutoPaintDraftsEqual(next, draft) ||
        JSON.stringify(next.fieldVersions) !== JSON.stringify(draft.fieldVersions)) {
      autoPaintDraftRef.current = next;
      setAutoPaintDraft(next);
    }
  }, [autoPaintEditActive, user, autoPaintSaving]);

  const autoPaintHasUnsavedChanges = useMemo(() => {
    if (!autoPaintDraft) return false;
    return !areAutoPaintDraftsEqual(buildAutoPaintDraftFromUser(user), autoPaintDraft);
  }, [
    autoPaintDraft,
    user?.auto_paint_enabled,
    user?.auto_paint_pct,
    user?.auto_paint_ap_mode,
    user?.auto_paint_reserve_ap,
    user?.auto_paint_mode,
    user?.auto_paint_target_layers,
    user?.auto_paint_targets,
    user?.auto_paint_strategy,
    user?.auto_paint_strategy_faction_id,
  ]);

  const toggleDraftEnabled = useCallback(() => {
    const cur = autoPaintDraftRef.current;
    if (!cur || autoPaintSavingRef.current) return;
    const next: AutoPaintDraft = { ...cur, enabled: !cur.enabled };
    autoPaintDraftRef.current = next;
    setAutoPaintDraft(next);
  }, []);

  const changeEditorTool = useCallback(
    (nextTool: AutoPaintEditTool) => {
      if (nextTool === 'cell' || nextTool === 'rect' || nextTool === 'capture') {
        autoPaintPrevDrawToolRef.current = nextTool;
      }
      if (nextTool !== 'rect') {
        setAutoPaintHoverHandle(null);
      }
      if (nextTool === 'capture') {
        if (autoPaintSelectedRectIndexRef.current !== null) {
          autoPaintSelectedRectIndexRef.current = null;
          setAutoPaintSelectedRectIndex(null);
          requestOverlayRedraw();
        }
      }
      setAutoPaintEditTool(nextTool);
    },
    [requestOverlayRedraw]
  );

  const toggleEditorEyedropper = useCallback(() => {
    setAutoPaintEditTool((prev) =>
      prev === 'eyedropper' ? autoPaintPrevDrawToolRef.current : 'eyedropper'
    );
  }, []);

  const changeEditorBrushColor = useCallback(
    (cid: number | null) => {
      autoPaintBrushColorRef.current = cid;
      setAutoPaintBrushColor(cid);
      if (cid !== null) {
        recordRecentColor(cid);
      }
      if (autoPaintEditToolRef.current === 'eyedropper') {
        setAutoPaintEditTool(autoPaintPrevDrawToolRef.current);
      }
    },
    [recordRecentColor]
  );

  const clearDraftTargets = useCallback(() => {
    const cur = autoPaintDraftRef.current;
    if (!cur) return;
    if (cur.targets.rects.length === 0 && cur.targets.cells.length === 0) return;
    autoPaintSelectedRectIndexRef.current = null;
    setAutoPaintSelectedRectIndex(null);
    commitAutoPaintTargetsChange({ ...cur.targets, rects: [], cells: [] });
  }, [commitAutoPaintTargetsChange]);

  const updateSelectedRectColor = useCallback(
    (cid: number | null) => {
      const cur = autoPaintDraftRef.current;
      const idx = autoPaintSelectedRectIndexRef.current;
      if (!cur || idx === null || idx < 0 || idx >= cur.targets.rects.length) return;
      const prevCid = cur.targets.rects[idx].color_id ?? null;
      if (prevCid === cid) return;
      const nextRects = cur.targets.rects.map((r, i) => {
        if (i !== idx) return r;
        if (cid === null) {
          const { color_id: _omit, ...rest } = r;
          return rest;
        }
        return { ...r, color_id: cid };
      });
      if (cid !== null) {
        recordRecentColor(cid);
      }
      commitAutoPaintTargetsChange({ ...cur.targets, rects: nextRects });
    },
    [commitAutoPaintTargetsChange, recordRecentColor]
  );

  const moveSelectedRectOrder = useCallback(
    (delta: -1 | 1) => {
      const cur = autoPaintDraftRef.current;
      const idx = autoPaintSelectedRectIndexRef.current;
      if (!cur || idx === null || idx < 0 || idx >= cur.targets.rects.length) return;
      const toIdx = idx + delta;
      if (toIdx < 0 || toIdx >= cur.targets.rects.length) return;
      const nextRects = reorderAutoPaintRect(cur.targets.rects, idx, toIdx);
      commitAutoPaintTargetsChange({ ...cur.targets, rects: nextRects });
      autoPaintSelectedRectIndexRef.current = toIdx;
      setAutoPaintSelectedRectIndex(toIdx);
    },
    [commitAutoPaintTargetsChange]
  );

  const deleteSelectedRect = useCallback(() => {
    const cur = autoPaintDraftRef.current;
    const idx = autoPaintSelectedRectIndexRef.current;
    if (!cur || idx === null || idx < 0 || idx >= cur.targets.rects.length) return;
    const nextRects = cur.targets.rects.filter((_, i) => i !== idx);
    autoPaintSelectedRectIndexRef.current = null;
    setAutoPaintSelectedRectIndex(null);
    commitAutoPaintTargetsChange({ ...cur.targets, rects: nextRects });
  }, [commitAutoPaintTargetsChange]);

  const deselectAutoPaintRect = useCallback(() => {
    autoPaintSelectedRectIndexRef.current = null;
    setAutoPaintSelectedRectIndex(null);
    requestOverlayRedraw();
  }, [requestOverlayRedraw]);

  return {
    showAutoPaintTargets,
    setShowAutoPaintTargets,
    showAutoPaintTargetsRef,
    autoPaintEditActive,
    setAutoPaintEditActive,
    autoPaintEditActiveRef,
  timelapseModeRef,
    autoPaintEditTool,
    setAutoPaintEditTool,
    autoPaintEditToolRef,
    autoPaintPrevDrawToolRef,
    autoPaintBrushColor,
    setAutoPaintBrushColor,
    autoPaintBrushColorRef,
    autoPaintCaptureColorMode,
    setAutoPaintCaptureColorMode,
    autoPaintCaptureColorModeRef,
    autoPaintCaptureMergeMode,
    setAutoPaintCaptureMergeMode,
    autoPaintCaptureMergeModeRef,
    autoPaintCaptureSelectMode,
    setAutoPaintCaptureSelectMode,
    autoPaintCaptureSelectModeRef,
    autoPaintDraft,
    setAutoPaintDraft,
    autoPaintDraftRef,
    autoPaintDraftFactionIdRef,
    autoPaintDraftRevRef,
    autoPaintModalSaveIdRef,
    autoPaintSaving,
    autoPaintSavingRef,
    autoPaintEditFromModalRef,
    autoPaintUndoStackRef,
    autoPaintRedoStackRef,
    autoPaintHistoryCounts,
    setAutoPaintHistoryCounts,
    autoPaintSelectedRectIndex,
    setAutoPaintSelectedRectIndex,
    autoPaintSelectedRectIndexRef,
    autoPaintSpacePan,
    setAutoPaintSpacePan,
    autoPaintSpacePanRef,
    autoPaintHoverHandle,
    setAutoPaintHoverHandle,
    autoPaintRectDragRef,
    autoPaintRectTransformRef,
    autoPaintCellStrokeRef,
    lastAutoPaintSummaryRef,
    syncAutoPaintHistoryCounts,
    commitAutoPaintTargetsChange,
    handleAutoPaintUndo,
    handleAutoPaintRedo,
    resetAutoPaintEditSession,
    exitAutoPaintEditMode,
    startAutoPaintEditFromModal,
    hitTestSelectedAutoPaintRectHandle,
    computeTransformedAutoPaintRect,
    applyAutoPaintCellStrokeBatch,
    finishAutoPaintCellStroke,
    pickAutoPaintBrushAt,
    applyAutoPaintEraseAt,
    handleSaveAutoPaintFromEditor,
    summarizeAutoPaintTargetsSafely,
    autoPaintSummary,
    autoPaintHasUnsavedChanges,
    toggleDraftEnabled,
    changeEditorTool,
    toggleEditorEyedropper,
    changeEditorBrushColor,
    clearDraftTargets,
    updateSelectedRectColor,
    moveSelectedRectOrder,
    deleteSelectedRect,
    deselectAutoPaintRect,
  };
}
