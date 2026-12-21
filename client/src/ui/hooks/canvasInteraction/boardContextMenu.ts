import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { AutoPaintEditTool, AutoPaintRectHandle } from '../../../shared/autoPaint';
import { cellKey, MultiSelectCell, MultiSelectTool } from '../../../shared/multiPaint';
import { ActionMode, CeasefireProposalDetail, CessionProposalDetail, UserProfile } from '../../../shared/protocol';
import { playSelectSound } from '../../../shared/sound';
import { RefBox } from '../useNotificationController';

export interface BoardCanvasClassNameParams {
  isDragging: boolean;
  actionMode: ActionMode;
  canRecolor: boolean;
  eyedropperActive: boolean;
  timelapseMode: boolean;
  autoPaintEditActive: boolean;
  autoPaintEditTool: AutoPaintEditTool;
  autoPaintSpacePan: boolean;
  autoPaintHoverHandle: AutoPaintRectHandle | null;
  cessionEditActive: boolean;
  cessionEditTool: string;
  cessionSpacePan: boolean;
  cessionPreview: CessionProposalDetail | null;
  ceasefirePreview?: CeasefireProposalDetail | null;
  multiSelectActive: boolean;
  multiSelectTool: MultiSelectTool;
  multiSelectSpacePan: boolean;
  multiSelectRunning: boolean;
}

/** 盤面キャンバスのカーソル・操作状態クラス名を算出する */
export function getBoardCanvasClassName(p: BoardCanvasClassNameParams): string {
  const isEyedropper =
    (((p.actionMode === 1 || (p.actionMode === 0 && p.canRecolor)) &&
      p.eyedropperActive &&
      !p.timelapseMode &&
      !p.autoPaintEditActive &&
      !p.cessionEditActive &&
      !p.cessionPreview &&
      !p.ceasefirePreview &&
      !p.multiSelectRunning &&
      !(p.multiSelectActive && (p.multiSelectTool === 'pan' || p.multiSelectSpacePan))) ||
      (p.autoPaintEditActive && p.autoPaintEditTool === 'eyedropper' && !p.autoPaintSpacePan));

  const isPanReady =
    !p.isDragging &&
    ((p.autoPaintEditActive && (p.autoPaintEditTool === 'pan' || p.autoPaintSpacePan)) ||
      (p.cessionEditActive && (p.cessionEditTool === 'pan' || p.cessionSpacePan)) ||
      (p.multiSelectActive &&
        (p.multiSelectTool === 'pan' || p.multiSelectSpacePan || p.multiSelectRunning)));

  const isResizeNwse =
    p.autoPaintEditActive &&
    p.autoPaintEditTool === 'rect' &&
    !p.isDragging &&
    !p.autoPaintSpacePan &&
    (p.autoPaintHoverHandle === 'nw' || p.autoPaintHoverHandle === 'se');

  const isResizeNesw =
    p.autoPaintEditActive &&
    p.autoPaintEditTool === 'rect' &&
    !p.isDragging &&
    !p.autoPaintSpacePan &&
    (p.autoPaintHoverHandle === 'ne' || p.autoPaintHoverHandle === 'sw');

  return `board-canvas ${p.isDragging ? 'dragging' : ''} ${isEyedropper ? 'eyedropper' : ''} ${
    isPanReady ? 'pan-ready' : ''
  } ${isResizeNwse ? 'resize-nwse' : ''} ${isResizeNesw ? 'resize-nesw' : ''}`;
}

export interface BoardContextMenuParams {
  timelapseModeRef: RefBox<boolean>;
  cessionEditActiveRef: RefBox<boolean>;
  cessionPreviewRef: RefBox<CessionProposalDetail | null>;
  ceasefirePreviewRef?: RefBox<CeasefireProposalDetail | null>;
  rendererRef: RefBox<BoardGLRenderer | null>;
  autoPaintEditActiveRef: RefBox<boolean>;
  autoPaintSavingRef: RefBox<boolean>;
  multiSelectActiveRef: RefBox<boolean>;
  multiSelectRunningRef: RefBox<boolean>;
  multiSelectCellsRef: RefBox<Map<number, MultiSelectCell>>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    actionMode: ActionMode;
    user: UserProfile | null;
  }>;
  applyAutoPaintEraseAt: (x: number, y: number) => void;
  removeMultiSelectCells: (cells: MultiSelectCell[]) => number;
  pickColorAt: (x: number, y: number) => void;
}

/** 盤面キャンバス上の右クリック操作（自動塗り消しゴム・複数選択解除・スポイト）を処理する */
export function handleBoardContextMenu(
  e: Pick<MouseEvent, 'preventDefault' | 'clientX' | 'clientY'>,
  params: BoardContextMenuParams
): void {
  e.preventDefault();
  if (params.timelapseModeRef.current) return;
  if (
    params.cessionEditActiveRef.current ||
    params.cessionPreviewRef.current ||
    params.ceasefirePreviewRef?.current
  )
    return;
  const renderer = params.rendererRef.current;
  if (!renderer) return;

  const pos = renderer.screenToBoard(e.clientX, e.clientY);
  if (params.autoPaintEditActiveRef.current) {
    if (params.autoPaintSavingRef.current) return;
    const bw = params.stateRef.current.boardWidth;
    const bh = params.stateRef.current.boardHeight;
    if (pos.x >= 0 && pos.x < bw && pos.y >= 0 && pos.y < bh) {
      params.applyAutoPaintEraseAt(pos.x, pos.y);
    }
    return;
  }
  if (params.multiSelectActiveRef.current) {
    if (params.multiSelectRunningRef.current) return;
    const bw = params.stateRef.current.boardWidth;
    const bh = params.stateRef.current.boardHeight;
    if (pos.x >= 0 && pos.x < bw && pos.y >= 0 && pos.y < bh) {
      const k = cellKey(pos.x, pos.y, bw);
      if (params.multiSelectCellsRef.current.has(k)) {
        params.removeMultiSelectCells([{ x: pos.x, y: pos.y }]);
        playSelectSound();
        return;
      }
    }
    if (
      params.stateRef.current.actionMode === 1 ||
      Boolean(params.stateRef.current.user?.permissions.can_recolor)
    ) {
      params.pickColorAt(pos.x, pos.y);
    }
    return;
  }
  params.pickColorAt(pos.x, pos.y);
}
