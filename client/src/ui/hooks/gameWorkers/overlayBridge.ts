import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { AutoPaintEditTool } from '../../../shared/autoPaint';
import { MultiSelectCell, MultiSelectPlan } from '../../../shared/multiPaint';
import {
  ActionMode,
  AutoPaintDraft,
  CessionDirection,
  CessionProposalDetail,
  CessionSpan,
  FactionClusterAnchor,
  FactionSummary,
  TimelapseFactionMeta,
  UserProfile,
} from '../../../shared/protocol';
import { SharedBoardBuffers } from '../../../shared/sab';
import {
  CessionOverlayState,
  ClickFxItem,
  OverlayRenderStateCache,
  renderOverlayFrame,
} from '../../overlayRenderer';
import type { HighlightedLogArea } from '../../TopBannerStack';
import { MultiSelectRectDragState } from '../../useMultiSelectController';
import {
  AutoPaintRectDragState,
  AutoPaintRectTransformState,
} from '../useAutoPaintEditor';
import { CessionRectDragState } from '../useCessionController';
import { RefBox } from '../useNotificationController';

export interface OverlayBridgeDeps {
  renderer: BoardGLRenderer;
  labelCanvasRef: RefBox<HTMLCanvasElement | null>;
  labelCtxRef: RefBox<CanvasRenderingContext2D | null>;
  labelDirtyRef: RefBox<boolean>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    user: UserProfile | null;
    actionMode: ActionMode;
    selectedColorId: number;
    paintColorId: number | null;
    pinnedFactionId: number;
  }>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  timelapseModeRef: RefBox<boolean>;
  showAutoPaintTargetsRef: RefBox<boolean>;
  autoPaintEditActiveRef: RefBox<boolean>;
  autoPaintEditToolRef: RefBox<AutoPaintEditTool>;
  autoPaintDraftRef: RefBox<AutoPaintDraft | null>;
  autoPaintBrushColorRef: RefBox<number | null>;
  autoPaintSelectedRectIndexRef: RefBox<number | null>;
  autoPaintRectTransformRef: RefBox<AutoPaintRectTransformState | null>;
  autoPaintRectDragRef: RefBox<AutoPaintRectDragState | null>;
  multiSelectActiveRef: RefBox<boolean>;
  multiSelectCellsRef: RefBox<Map<number, MultiSelectCell>>;
  multiSelectPlanRef: RefBox<MultiSelectPlan | null>;
  multiSelectCurrentCellRef: RefBox<{ x: number; y: number } | null>;
  multiSelectRectDragRef: RefBox<MultiSelectRectDragState | null>;
  highlightedLogAreaRef: RefBox<HighlightedLogArea | null>;
  cessionEditActiveRef: RefBox<boolean>;
  cessionEditDirectionRef: RefBox<CessionDirection>;
  cessionTargetFactionIdRef: RefBox<number>;
  cessionSelectedSpansRef: RefBox<CessionSpan[]>;
  cessionIsAnnexationRef: RefBox<boolean>;
  cessionRectDragRef: RefBox<CessionRectDragState | null>;
  cessionPreviewRef: RefBox<CessionProposalDetail | null>;
  reducedMotionRef: RefBox<boolean>;
  showFactionNamesRef: RefBox<boolean>;
  factionLabelsRef: RefBox<FactionClusterAnchor[]>;
  factionMapRef: RefBox<Map<number, FactionSummary>>;
  timelapseFactionMapRef: RefBox<Map<number, TimelapseFactionMeta>>;
  lastTimelapseFrameIdRef: RefBox<number | null>;
  lastTimelapseGpuRef: RefBox<{
    gpu: Uint8Array;
    raw?: Uint8Array;
    boardWidth: number;
    boardHeight: number;
  } | null>;
  fxListRef: RefBox<ClickFxItem[]>;
}

/** WebGL2 レンダラーの 1 本の rAF ループへ 2D オーバーレイ描画と外部アニメーション判定を接続する */
export function attachOverlayBridge(deps: OverlayBridgeDeps): void {
  const { renderer } = deps;
  const overlayCache: OverlayRenderStateCache = {
    lastCx: Number.NaN,
    lastCy: Number.NaN,
    lastZoom: Number.NaN,
    lastW: 0,
    lastH: 0,
    hadActiveFx: false,
    hadLogHighlight: false,
    hadCessionOverlay: false,
    labelWidthCache: new Map<string, number>(),
  };

  renderer.hasExternalAnimation = () =>
    deps.fxListRef.current.length > 0 ||
    (!deps.timelapseModeRef.current &&
      ((deps.highlightedLogAreaRef.current?.cells?.length ?? 0) > 0 ||
        (deps.highlightedLogAreaRef.current?.spans?.length ?? 0) > 0 ||
        (deps.cessionEditActiveRef.current
          ? deps.cessionSelectedSpansRef.current.length
          : (deps.cessionPreviewRef.current?.active_spans.length ?? 0)) > 0) &&
      !deps.reducedMotionRef.current);

  renderer.onAfterRender = () => {
    const overlayCanvas = deps.labelCanvasRef.current;
    if (!overlayCanvas) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const { width: rawW, height: rawH } = renderer.getCssSize();
    const cssW = Math.max(1, rawW);
    const cssH = Math.max(1, rawH);
    const curState = deps.stateRef.current;
    const labelDirty = deps.labelDirtyRef.current;
    deps.labelDirtyRef.current = false;

    let cessionOverlay: CessionOverlayState | null = null;
    if (!deps.timelapseModeRef.current) {
      if (deps.cessionEditActiveRef.current) {
        const isRequest = deps.cessionEditDirectionRef.current === 'request';
        const colorFactionId = isRequest
          ? (curState.user?.faction_id ?? 0)
          : deps.cessionTargetFactionIdRef.current;
        const colorFac = deps.factionMapRef.current.get(colorFactionId);
        cessionOverlay = {
          activeSpans: deps.cessionSelectedSpansRef.current,
          targetColorId: colorFac?.color_id ?? null,
          isAnnexation: deps.cessionIsAnnexationRef.current,
          rectDrag: deps.cessionRectDragRef.current,
        };
      } else if (deps.cessionPreviewRef.current) {
        const prevDetail = deps.cessionPreviewRef.current;
        const targetFac = deps.factionMapRef.current.get(prevDetail.to_faction_id);
        cessionOverlay = {
          activeSpans: prevDetail.active_spans,
          lostSpans: prevDetail.lost_spans,
          targetColorId: targetFac?.color_id ?? null,
          isAnnexation: prevDetail.mode === 'all',
        };
      }
    }

    const result = renderOverlayFrame({
      canvas: overlayCanvas,
      ctx: deps.labelCtxRef.current,
      dpr,
      cssW,
      cssH,
      cam: renderer.camera,
      overlayMode: renderer.overlayMode,
      boardWidth: renderer.boardWidth,
      boardHeight: renderer.boardHeight,
      user: curState.user,
      actionMode: curState.actionMode,
      selectedColorId: curState.selectedColorId,
      paintColorId: curState.paintColorId,
      pinnedFactionId: curState.pinnedFactionId,
      timelapseMode: deps.timelapseModeRef.current,
      showAutoPaintTargets: deps.showAutoPaintTargetsRef.current,
      autoPaintEditActive: deps.autoPaintEditActiveRef.current,
      autoPaintDraft: deps.autoPaintDraftRef.current,
      autoPaintBrushColor: deps.autoPaintBrushColorRef.current,
      autoPaintSelectedRectIndex: deps.autoPaintSelectedRectIndexRef.current,
      autoPaintShowResizeHandles:
        deps.autoPaintEditActiveRef.current && deps.autoPaintEditToolRef.current === 'rect',
      autoPaintRectTransform: deps.autoPaintRectTransformRef.current,
      autoPaintRectDrag: deps.autoPaintRectDragRef.current,
      multiSelectActive: deps.multiSelectActiveRef.current,
      multiSelectCells: deps.multiSelectCellsRef.current,
      multiSelectPlan: deps.multiSelectPlanRef.current,
      multiSelectCurrentCell: deps.multiSelectCurrentCellRef.current,
      multiSelectRectDrag: deps.multiSelectRectDragRef.current,
      highlightedLogCells: deps.highlightedLogAreaRef.current?.cells ?? null,
      highlightedLogSpans: deps.highlightedLogAreaRef.current?.spans ?? null,
      highlightedLogTone: deps.highlightedLogAreaRef.current?.tone,
      cessionOverlay,
      reducedMotion: deps.reducedMotionRef.current,
      buffers: deps.buffersRef.current,
      committedSabSeq: renderer.lastCommittedSabSeq,
      hasPendingBoardUpload: renderer.hasPendingBoardUpload,
      showFactionNames: deps.showFactionNamesRef.current,
      factionLabels: deps.factionLabelsRef.current,
      factionMap: deps.factionMapRef.current,
      allianceLabels: renderer.activeAllianceLabels,
      timelapseFactionMap: deps.timelapseFactionMapRef.current,
      timelapseFrameId: deps.lastTimelapseFrameIdRef.current,
      timelapseRawCells:
        deps.timelapseModeRef.current && deps.lastTimelapseGpuRef.current?.raw
          ? {
              raw: deps.lastTimelapseGpuRef.current.raw,
              boardWidth: deps.lastTimelapseGpuRef.current.boardWidth,
              boardHeight: deps.lastTimelapseGpuRef.current.boardHeight,
            }
          : null,
      fxList: deps.fxListRef.current,
      now: performance.now(),
      labelDirty,
      cache: overlayCache,
    });

    deps.labelCtxRef.current = result.ctx;
    deps.fxListRef.current = result.nextFxList;
    if (result.needsRetryRedraw) {
      deps.labelDirtyRef.current = true;
      renderer.requestRender();
    }
  };
}
