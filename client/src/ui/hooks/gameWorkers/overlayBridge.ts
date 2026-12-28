import { level } from '../../mapEffects';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { AutoPaintEditTool } from '../../../shared/autoPaint';
import type { EncirclementActiveMap, EncirclementTicksMap } from '../../../shared/encirclement';
import { MultiSelectCell, MultiSelectPlan } from '../../../shared/multiPaint';
import { extractCeasefireDetailCessions } from '../../../shared/ceasefireTerms';
import {
  ActionMode,
  AutoPaintDraft,
  CeasefireProposalDetail,
  CessionDirection,
  CessionProposalDetail,
  CessionSpan,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  FactionClusterAnchor,
  FactionDisplay,
  SeasonStatus,
  TimelapseFactionMeta,
  TimelapseWarSnapshotEntry,
  UserProfile,
} from '../../../shared/protocol';
import { SharedBoardBuffers } from '../../../shared/sab';
import {
  CessionOverlayState,
  ClickFxItem,
  OverlayRenderStateCache,
  renderOverlayFrame,
} from '../../overlayRenderer';
import {
  isCurrentSiegeFx,
  resolveVisibleOngoingSiege,
  type SiegeClusterVisibilityCache,
  type SiegeFxItem,
} from '../../siegeEffects';
import type { HighlightedLogArea } from '../../TopBannerStack';
import { MultiSelectRectDragState } from '../../useMultiSelectController';
import {
  AutoPaintRectDragState,
  AutoPaintRectTransformState,
} from '../useAutoPaintEditor';
import { CessionRectDragState } from '../useCessionController';
import { AbandonRectDragState } from '../useAbandonController';
import { RefBox } from '../useNotificationController';

export interface OverlayBridgeDeps {
  renderer: BoardGLRenderer;
  onViewportChange?: () => void;
  labelCanvasRef: RefBox<HTMLCanvasElement | null>;
  labelCtxRef: RefBox<CanvasRenderingContext2D | null>;
  labelDirtyRef: RefBox<boolean>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    user: UserProfile | null;
    season?: SeasonStatus;
    actionMode: ActionMode;
    selectedColorId: number;
    paintColorId: number | null;
    pinnedFactionId: number;
  }>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  bufferGenRef?: RefBox<number>;
  timelapseModeRef: RefBox<boolean>;
  showTimelapseWarLinesRef?: RefBox<boolean>;
  timelapseWarsRef?: RefBox<readonly TimelapseWarSnapshotEntry[]>;
  protectoratesRef?: RefBox<ReadonlyArray<{ suzerain_faction_id: number; protectorate_faction_id: number }>>;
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
  ceasefirePreviewRef?: RefBox<CeasefireProposalDetail | null>;
  abandonEditActiveRef?: RefBox<boolean>;
  abandonSelectedSpansRef?: RefBox<CessionSpan[]>;
  abandonRectDragRef?: RefBox<AbandonRectDragState | null>;
  reducedMotionRef: RefBox<boolean>;
  showFactionNamesRef: RefBox<boolean>;
  factionLabelsRef: RefBox<FactionClusterAnchor[]>;
  factionMapRef: RefBox<ReadonlyMap<number, FactionDisplay>>;
  timelapseFactionMapRef: RefBox<Map<number, TimelapseFactionMeta>>;
  timelapseFrameFactionsRef?: RefBox<ReadonlyArray<{ id: number; color_id: number }>>;
  lastTimelapseFrameIdRef: RefBox<number | null>;
  lastTimelapseGpuRef: RefBox<{
    gpu: Uint8Array;
    raw?: Uint8Array;
    boardWidth: number;
    boardHeight: number;
  } | null>;
  fxListRef: RefBox<ClickFxItem[]>;
  siegeFxListRef: RefBox<SiegeFxItem[]>;
  encirclementTicksMapRef: RefBox<EncirclementTicksMap>;
  encirclementActiveMapRef?: RefBox<EncirclementActiveMap>;
  supplyCutTicksMapRef?: RefBox<EncirclementTicksMap>;
  supplyCutAbandonTicksRef?: RefBox<number>;
  encirclementVersionRef: RefBox<number>;
}

/** WebGL2 レンダラーの 1 本の rAF ループへ 2D オーバーレイ描画と外部アニメーション判定を接続する */
export function attachOverlayBridge(deps: OverlayBridgeDeps): void {
  const { renderer } = deps;
  const siegeVisibilityCache: SiegeClusterVisibilityCache = {
    camCx: Number.NaN,
    camCy: Number.NaN,
    camZoom: Number.NaN,
    cssW: 0,
    cssH: 0,
    encVersion: -1,
    boardWidth: 0,
    boardHeight: 0,
    captureTicks: -1,
    hasTickSiege: false,
    mapRef: null,
    visible: false,
  };
  const overlayCache: OverlayRenderStateCache = {
    lastCx: Number.NaN,
    lastCy: Number.NaN,
    lastZoom: Number.NaN,
    lastW: 0,
    lastH: 0,
    hadActiveFx: false,
    hadLogHighlight: false,
    hadCessionOverlay: false,
    siegeVisibilityCache,
    labelWidthCache: new Map<string, number>(),
  };

  renderer.hasExternalAnimation = () => {
    if (deps.timelapseModeRef.current) return false;
    if (deps.fxListRef.current.length > 0 || deps.siegeFxListRef.current.length > 0) {
      return true;
    }
    if (!level || deps.reducedMotionRef.current) return false;
    // カメラ・範囲変更時の描画で確定した可視性を次の RAF でも使用する。
    if (overlayCache.visiblePulse) return true;
    const { width: rawW, height: rawH } = renderer.getCssSize();
    const cssW = Math.max(1, rawW);
    const cssH = Math.max(1, rawH);
    const captureTicks =
      deps.stateRef.current.season?.game_rules?.encirclement_capture_ticks ??
      DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS;
    return resolveVisibleOngoingSiege(
      siegeVisibilityCache,
      renderer.camera,
      cssW,
      cssH,
      deps.encirclementTicksMapRef.current,
      deps.encirclementActiveMapRef?.current ?? null,
      deps.encirclementVersionRef.current,
      renderer.boardWidth,
      renderer.boardHeight,
      captureTicks,
      false,
      deps.supplyCutTicksMapRef?.current ?? null,
      deps.supplyCutAbandonTicksRef?.current ??
        deps.stateRef.current.season?.game_rules?.supply_cut_abandon_ticks ??
        10
    ).hasVisibleSiege;
  };

  let lastSiegeVersion = -1;
  renderer.onAfterRender = () => {
    if (lastSiegeVersion !== deps.encirclementVersionRef.current) {
      lastSiegeVersion = deps.encirclementVersionRef.current;
      if (deps.siegeFxListRef.current.length) {
        deps.siegeFxListRef.current = deps.siegeFxListRef.current.filter(fx =>
          isCurrentSiegeFx(fx, renderer.boardWidth, deps.encirclementTicksMapRef.current,
            deps.encirclementActiveMapRef?.current));
      }
    }
    const size = renderer.getCssSize();
    const cam = renderer.camera;
    if (overlayCache.lastCx !== cam.cx || overlayCache.lastCy !== cam.cy ||
        overlayCache.lastZoom !== cam.zoom || overlayCache.lastW !== size.width ||
        overlayCache.lastH !== size.height) deps.onViewportChange?.();
    const overlayCanvas = deps.labelCanvasRef.current;
    if (!overlayCanvas) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const { width: rawW, height: rawH } = renderer.getCssSize();
    const cssW = Math.max(1, rawW);
    const cssH = Math.max(1, rawH);
    const curState = deps.stateRef.current;
    const labelDirty = deps.labelDirtyRef.current;
    deps.labelDirtyRef.current = false;

    for (const ref of [deps.multiSelectRectDragRef, deps.cessionRectDragRef, deps.abandonRectDragRef,
      deps.autoPaintRectDragRef, deps.autoPaintRectTransformRef]) {
      if (ref?.current?.cameraVersion !== undefined && ref.current.cameraVersion !== renderer.cameraVersion) {
        ref.current = null;
      }
    }
    let cessionOverlay: CessionOverlayState | null = null;
    if (!deps.timelapseModeRef.current) {
      if (deps.abandonEditActiveRef?.current) {
        cessionOverlay = {
          activeSpans: deps.abandonSelectedSpansRef?.current ?? [],
          targetColorId: null,
          isAnnexation: false,
          accentColor: '#fb7185',
          rectDrag: deps.abandonRectDragRef?.current ?? null,
        };
      } else if (deps.cessionEditActiveRef.current) {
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
      } else if (deps.ceasefirePreviewRef?.current) {
        const cfCessions = extractCeasefireDetailCessions(deps.ceasefirePreviewRef.current);
        if (cfCessions.length > 0) {
          const [first, second] = cfCessions;
          const firstTargetFac = deps.factionMapRef.current.get(first.to_faction_id);
          const secondTargetFac = second
            ? deps.factionMapRef.current.get(second.to_faction_id)
            : undefined;
          cessionOverlay = {
            activeSpans: first.active_spans,
            lostSpans: first.lost_spans,
            targetColorId: firstTargetFac?.color_id ?? null,
            isAnnexation: false,
            accentColor: '#fde047',
            secondaryRegion: second
              ? {
                  activeSpans: second.active_spans,
                  lostSpans: second.lost_spans,
                  targetColorId: secondTargetFac?.color_id ?? null,
                  isAnnexation: false,
                  accentColor: '#38bdf8',
                }
              : null,
          };
        }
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
      showTimelapseWarLines: deps.showTimelapseWarLinesRef?.current ?? false,
      timelapseWars: deps.timelapseWarsRef?.current,
      protectorates: deps.protectoratesRef?.current,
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
      reducedMotion: !level || deps.reducedMotionRef.current,
      buffers: deps.buffersRef.current,
      currentBufferGen: deps.bufferGenRef?.current ?? null,
      devCommittedBufferGen: renderer.getDevCommittedBufferGen(),
      devTextureReady: deps.buffersRef.current
        ? renderer.isDevTextureReady(
            deps.buffersRef.current.boardWidth,
            deps.buffersRef.current.boardHeight
          )
        : false,
      committedDevCells: renderer.getCommittedDevCells(),
      boardRevision: renderer.boardRevision,
      fullBoardRevision: renderer.fullBoardRevision,
      visibleLayerRevision: renderer.visibleLayerRevision,
      devRevision: renderer.visibleDevRevision,
      committedSabSeq: renderer.lastCommittedSabSeq,
      hasPendingBoardUpload: renderer.hasPendingBoardUpload,
      showFactionNames: deps.showFactionNamesRef.current,
      factionLabels: deps.factionLabelsRef.current,
      factionMap: deps.factionMapRef.current,
      allianceLabels: renderer.activeAllianceLabels,
      getFactionRelation: renderer.getFactionRelation,
      relationViewerFactionId: renderer.relationViewerFactionId,
      timelapseFactionMap: deps.timelapseFactionMapRef.current,
      timelapseFrameFactions: deps.timelapseFrameFactionsRef?.current,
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
      siegeFxList: deps.timelapseModeRef.current ? [] : deps.siegeFxListRef.current,
      encirclementTicksMap: deps.encirclementTicksMapRef.current,
      encirclementActiveMap: deps.encirclementActiveMapRef?.current ?? null,
      supplyCutTicksMap: deps.supplyCutTicksMapRef?.current ?? null,
      supplyCutAbandonTicks:
        deps.supplyCutAbandonTicksRef?.current ??
        curState.season?.game_rules?.supply_cut_abandon_ticks ??
        10,
      encirclementVersion: deps.encirclementVersionRef.current,
      encirclementCaptureTicks:
        curState.season?.game_rules?.encirclement_capture_ticks ??
        DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
      encirclementAttackDiscountPct:
        curState.season?.cost_config?.encirclement_attack_discount_pct ?? 0,
      now: performance.now(),
      labelDirty,
      cache: overlayCache,
    });

    deps.labelCtxRef.current = result.ctx;
    deps.fxListRef.current = result.nextFxList;
    deps.siegeFxListRef.current = result.nextSiegeFxList;
    if (result.needsRetryRedraw) {
      deps.labelDirtyRef.current = true;
      renderer.requestRender();
    }
  };
}
