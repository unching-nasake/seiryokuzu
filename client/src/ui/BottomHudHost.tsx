import type { ActionHelpTopic } from '../shared/protocol';
import {
  AutoPaintCaptureColorMode,
  AutoPaintCaptureMergeMode,
  AutoPaintCaptureSelectMode,
  AutoPaintEditTool,
  AutoPaintTargetsSummary,
} from '../shared/autoPaint';
import { CessionEditTool, CessionSelectionSummary, formatDraftAnnexationMembers, MAX_CESSION_SPANS } from '../shared/cession';
import { hasSupportRelation } from '../shared/diplomacy';
import { MultiSelectPlan, MultiSelectTool, resolveMultiSelectMaxCells } from '../shared/multiPaint';
import {
  ActionMode,
  AutoPaintDraft,
  CeasefireProposalDetail,
  CessionDirection,
  CessionProposalDetail,
  CessionProposalSummary,
  CessionSpan,
  DiplomacyState,
  FactionSummary,
  HoverInfo,
  SeasonStatus,
  TimelapseFrameMeta,
  UserProfile,
} from '../shared/protocol';
import type { TimelapseSeasonControls } from './TimelapseBar';
import type { TimelapseControls, TimelapseSeekbarEventMarker } from '../shared/timelapse';
import { AbandonEditorBar, AutoPaintEditorBar, CeasefirePreviewBar, CessionEditorBar, CessionPreviewBar, MultiSelectBar, TimelapseBar } from './lazyControls';
import type { AbandonEditTool } from './hooks/useAbandonController';
import { HoverInspectorPanel } from './HudSubcomponents';
import type { MultiSelectProgressState } from './MultiSelectControls';
import { ToolPanel } from './ToolPanel';
import { CessionConfirmState } from './hooks/useCessionController';
import { RefBox } from './hooks/useNotificationController';

export interface BottomHudHostProps {
  singleSupport?: import('./AllianceSupportCheckbox').AllianceSupportProps;
  multiSupport?: import('./AllianceSupportCheckbox').AllianceSupportProps;
  // 共通状態
  user: UserProfile | null;
  season: SeasonStatus;
  factions: FactionSummary[];
  factionMap: Map<number, FactionSummary>;
  myFaction: FactionSummary | undefined;
  diplomacy: DiplomacyState;
  availableAp: number;
  maxLayers: number;
  canRecolor: boolean;
  recentColors: number[];
  selectedCell: { x: number; y: number } | null;
  subscribeInspect: (cb: () => void) => () => void;
  getActiveInfo: () => HoverInfo | null;
  onOpenAuthModal: () => void;
  onOpenHelpModal: (topic?: ActionHelpTopic) => void;
  onZoomIn: () => void;
  onZoomOut: () => void;

  // タイムラプスモード
  timelapse: {
    timelapseMode: boolean;
    timelapseSeasonControls: TimelapseSeasonControls;
    timelapseFrames: TimelapseFrameMeta[];
    timelapseIndex: number;
    timelapsePlaying: boolean;
    timelapseSpeed: number;
    timelapseLoading: boolean;
    timelapseLoadFailed: boolean;
    timelapseOpenError?: { message: string; seasonId?: number } | null;
    onRetryOpenTimelapse?: (seasonId?: number) => void;
    onDismissTimelapseOpenError?: () => void;
    timelapseDownloading?: boolean;
    timelapseDownloadError?: string | null;
    timelapseDownloadProgress?: number | null;
    showTimelapseLeaderboard?: boolean;
    onToggleTimelapseLeaderboard?: (checked: boolean) => void;
    showTimelapseWarLines?: boolean;
    hasTimelapseDiplomacyData?: boolean;
    onToggleTimelapseWarLines?: (checked: boolean) => void;
    timelapseEventMarkers?: readonly TimelapseSeekbarEventMarker[];
    timelapseShortcutsOpen?: boolean;
    onToggleTimelapseShortcuts?: (open: boolean) => void;
    onCloseTimelapse: () => void;
    timelapseControls: TimelapseControls;
    onSetTimelapseSpeed: (speed: number) => void;
    onDownloadTimelapse?: () => void;
    onCancelTimelapseDownload?: () => void;
  };
  // 自動塗り編集モード
  autoPaint: {
    autoPaintEditActive: boolean;
    autoPaintDraft: AutoPaintDraft | null;
    autoPaintSummary: () => AutoPaintTargetsSummary;
    subscribeSummary: import('./hooks/useLiveSignal').SubscribeLive;
    autoPaintEditTool: AutoPaintEditTool;
    autoPaintSpacePan: boolean;
    autoPaintBrushColor: number | null;
    autoPaintCaptureColorMode: AutoPaintCaptureColorMode;
    autoPaintCaptureMergeMode: AutoPaintCaptureMergeMode;
    autoPaintCaptureSelectMode: AutoPaintCaptureSelectMode;
    autoPaintSaving: boolean;
    autoPaintHasUnsavedChanges: boolean;
    autoPaintHistoryCounts: { undo: number; redo: number };
    autoPaintSelectedRectIndex: number | null;
    onToggleAutoPaintDraftEnabled: () => void;
    onChangeAutoPaintTool: (tool: AutoPaintEditTool) => void;
    onToggleAutoPaintEyedropper: () => void;
    onChangeAutoPaintBrushColor: (cid: number | null) => void;
    onChangeAutoPaintCaptureColorMode: (mode: AutoPaintCaptureColorMode) => void;
    onChangeAutoPaintCaptureMergeMode: (mode: AutoPaintCaptureMergeMode) => void;
    onChangeAutoPaintCaptureSelectMode: (mode: AutoPaintCaptureSelectMode) => void;
    onAutoPaintUndo: () => void;
    onAutoPaintRedo: () => void;
    onClearAutoPaintDraft: () => void;
    onDiscardAutoPaintDraft: () => void;
    onExitAutoPaintToModal: () => void;
    onSaveAutoPaintDraft: () => void;
    onUpdateSelectedAutoPaintRectColor: (cid: number | null) => void;
    onMoveSelectedAutoPaintRectOrder: (delta: -1 | 1) => void;
    onDeleteSelectedAutoPaintRect: () => void;
    onDeselectAutoPaintRect: () => void;
  };
  // 領土割譲編集・プレビューモード
  cession: {
    cessionEditActive: boolean;
    cessionEditDirection: CessionDirection;
    cessionTargetFactionId: number;
    requestAdjacentFactionIds: number[];
    cessionEditTool: CessionEditTool;
    cessionSpacePan: boolean;
    cessionSummary: CessionSelectionSummary;
    cessionSelectedSpansRef: RefBox<CessionSpan[]>;
    cessionBusy: boolean;
    cessionFeedback?: string | null;
    cessionPreview: CessionProposalDetail | null;
    ceasefirePickMode?: import('./CessionControls').CeasefirePickModeProps | null;
    onChangeCessionTargetFaction: (fid: number) => void;
    onChangeCessionTool: (tool: CessionEditTool) => void;
    onSelectAllCessionTerritory: () => void;
    onClearCessionSelection: () => void;
    onFocusCessionSelection: () => void;
    onExitCessionMode: (returnToFaction: boolean) => void;
    onOpenCessionProposeConfirm: (state: Omit<Extract<CessionConfirmState, { kind: 'propose' }>, 'owner'>) => void;
    onFocusLogAreaSpans: (spans: ReadonlyArray<CessionSpan>) => boolean;
    onRespondCessionDirect: (proposal: CessionProposalSummary, accept: boolean) => void;
    onCancelCession: (proposalId: number, direction?: CessionDirection) => void;
    onResetCessionState: () => void;
    onBackToFactionCessionTab: () => void;
  };
  // 停戦条件マップ確認モード
  ceasefire?: {
    preview: CeasefireProposalDetail | null;
    busy: boolean;
    onFocusRange: () => void;
    onAccept: () => void;
    onCounter: () => void;
    onReject: () => void;
    onCancel: () => void;
    onBackToFaction: () => void;
    onClose: () => void;
  };
  // 占領地放棄モード
  abandon?: {
    active: boolean;
    tool: AbandonEditTool;
    spacePanning: boolean;
    selectedCount: number;
    spanCount: number;
    busy: boolean;
    onChangeTool: (tool: AbandonEditTool) => void;
    onClear: () => void;
    onBackToFaction: () => void;
    onExit: () => void;
    onPreviewClick: () => void;
  };
  // 複数選択モード
  multiSelect: {
    multiSelectActive: boolean;
    multiSelectTool: MultiSelectTool;
    multiSelectTargetLayers: number | null;
    multiSelectSpacePan: boolean;
    multiSelectCount: number;
    multiSelectPlan: MultiSelectPlan | null;
    multiSelectPlanPending: boolean;
    multiSelectRunning: boolean;
    multiSelectProgress: MultiSelectProgressState | null;
    onApplyPaintColorToAllMultiSelect: () => void;
    onChangeMultiSelectTool: (tool: MultiSelectTool) => void;
    onChangeMultiSelectTargetLayers: (targetLayers: number | null) => void;
    onClearMultiSelectCells: () => void;
    onExitMultiSelectMode: () => void;
    onExecuteMultiSelect: () => void;
    onCancelMultiSelectRun: () => void;
    onRemoveSkippedMultiSelect: () => void;
  };
  // 通常下部 HUD (インスペクタ + ツールパネル)
  tools: {
    actionMode: ActionMode;
    selectedColorId: number;
    paintColorId: number | null;
    effectivePaintColorId: number | null;
    myFactionColorId: number | null;
    paintPaletteOpen: boolean;
    eyedropperActive: boolean;
    isAutoPaintRunning: boolean;
    hasAutoPaintDraft: boolean;
    autoPaintButtonTitle: string;
    confirmTapMode: boolean;
    assimilationReq: number;
    assimilationMaxDist: number;
    overseasAssimilationMaxDist: number;
    tickUnit: string;
    tickShortUnit: string;
    enemyNormalMult: number;
    enemyCoreMult: number;
    onChangeActionMode: (mode: ActionMode) => void;
    onSelectColorId: (cid: number) => void;
    onSelectPaintColorId: (cid: number | null) => void;
    onTogglePaintPalette: () => void;
    onClosePaintPalette: () => void;
    onSetEyedropperActive: (updater: boolean | ((prev: boolean) => boolean)) => void;
    onCopyCoordLink: (x: number, y: number) => void;
    onClearSelectedCell: () => void;
    onTogglePinFaction: (fid: number) => void;
    onExecuteSelectedCell: (x: number, y: number, info: HoverInfo | null) => void;
    onOpenAutoPaintModal: () => void;
    onToggleConfirmTapMode: (checked: boolean) => void;
    onEnterMultiSelect: () => void;
  };
}

/** 現在の操作モードに応じて下部 HUD（タイムラプス / 自動塗り / 割譲 / 複数選択 / 通常パネル）を切り替えるホスト */
export function BottomHudHost(props: BottomHudHostProps) {
  const { timelapse, autoPaint, cession, multiSelect, tools } = props;
  if (timelapse.timelapseMode) {
    return (
      <TimelapseBar
        timelapseFrames={timelapse.timelapseFrames}
        timelapseIndex={timelapse.timelapseIndex}
        timelapsePlaying={timelapse.timelapsePlaying}
        timelapseSpeed={timelapse.timelapseSpeed}
        timelapseLoading={timelapse.timelapseLoading}
        timelapseLoadFailed={timelapse.timelapseLoadFailed}
        openError={timelapse.timelapseOpenError}
        onRetryOpen={timelapse.onRetryOpenTimelapse}
        onDismissOpenError={timelapse.onDismissTimelapseOpenError}
        {...timelapse.timelapseControls.bar}
        {...timelapse.timelapseSeasonControls}
        downloading={timelapse.timelapseDownloading}
        downloadError={timelapse.timelapseDownloadError}
        downloadProgress={timelapse.timelapseDownloadProgress}
        showLeaderboard={timelapse.showTimelapseLeaderboard}
        onToggleShowLeaderboard={timelapse.onToggleTimelapseLeaderboard}
        showWarLines={timelapse.showTimelapseWarLines}
        hasDiplomacyData={timelapse.hasTimelapseDiplomacyData}
        onToggleShowWarLines={timelapse.onToggleTimelapseWarLines}
        eventMarkers={timelapse.timelapseEventMarkers}
        shortcutsOpen={timelapse.timelapseShortcutsOpen}
        onToggleShortcuts={timelapse.onToggleTimelapseShortcuts}
        onDownload={timelapse.onDownloadTimelapse}
        onCancelDownload={timelapse.onCancelTimelapseDownload}
        onClose={timelapse.onCloseTimelapse}
        onSelectSpeed={timelapse.onSetTimelapseSpeed}
      />
    );
  }

  if (autoPaint.autoPaintEditActive && autoPaint.autoPaintDraft) {
    return (
      <AutoPaintEditorBar
        draft={autoPaint.autoPaintDraft}
        getSummary={autoPaint.autoPaintSummary}
        subscribeSummary={autoPaint.subscribeSummary}
        tool={autoPaint.autoPaintEditTool}
        spacePanning={autoPaint.autoPaintSpacePan}
        brushColor={autoPaint.autoPaintBrushColor}
        captureColorMode={autoPaint.autoPaintCaptureColorMode}
        captureMergeMode={autoPaint.autoPaintCaptureMergeMode}
        captureSelectMode={autoPaint.autoPaintCaptureSelectMode}
        recentColors={props.recentColors}
        myFaction={props.myFaction ?? null}
        factionMap={props.factionMap}
        maxLayers={props.maxLayers}
        canRecolor={props.canRecolor}
        saving={autoPaint.autoPaintSaving}
        hasUnsavedChanges={autoPaint.autoPaintHasUnsavedChanges}
        canUndo={autoPaint.autoPaintHistoryCounts.undo > 0}
        canRedo={autoPaint.autoPaintHistoryCounts.redo > 0}
        selectedRectIndex={autoPaint.autoPaintSelectedRectIndex}
        subscribeInspect={props.subscribeInspect}
        getActiveInfo={props.getActiveInfo}
        onToggleEnabled={autoPaint.onToggleAutoPaintDraftEnabled}
        onChangeTool={autoPaint.onChangeAutoPaintTool}
        onToggleEyedropper={autoPaint.onToggleAutoPaintEyedropper}
        onChangeBrushColor={autoPaint.onChangeAutoPaintBrushColor}
        onChangeCaptureColorMode={autoPaint.onChangeAutoPaintCaptureColorMode}
        onChangeCaptureMergeMode={autoPaint.onChangeAutoPaintCaptureMergeMode}
        onChangeCaptureSelectMode={autoPaint.onChangeAutoPaintCaptureSelectMode}
        onUndo={autoPaint.onAutoPaintUndo}
        onRedo={autoPaint.onAutoPaintRedo}
        onClear={autoPaint.onClearAutoPaintDraft}
        onDiscard={autoPaint.onDiscardAutoPaintDraft}
        onBackToModal={autoPaint.onExitAutoPaintToModal}
        onSave={autoPaint.onSaveAutoPaintDraft}
        onZoomIn={props.onZoomIn}
        onZoomOut={props.onZoomOut}
        onUpdateSelectedRectColor={autoPaint.onUpdateSelectedAutoPaintRectColor}
        onMoveSelectedRectOrder={autoPaint.onMoveSelectedAutoPaintRectOrder}
        onDeleteSelectedRect={autoPaint.onDeleteSelectedAutoPaintRect}
        onDeselectRect={autoPaint.onDeselectAutoPaintRect}
      />
    );
  }

  if (cession.cessionEditActive && props.myFaction) {
    const myFaction = props.myFaction;
    const annexationMembers = cession.cessionSummary.isAnnexation
      ? formatDraftAnnexationMembers(
          cession.cessionEditDirection,
          myFaction.member_count,
          props.factionMap.get(cession.cessionTargetFactionId)?.member_count,
          props.season.game_rules?.faction_max_members
        )
      : null;
    return (
      <CessionEditorBar
        direction={cession.cessionEditDirection}
        myFaction={myFaction}
        factions={props.factions}
        diplomacy={props.diplomacy}
        targetFactionId={cession.cessionTargetFactionId}
        requestAdjacentFactionIds={cession.requestAdjacentFactionIds}
        isLeader={Boolean(props.user?.permissions.is_leader)}
        annexationMembers={annexationMembers}
        maxLayers={props.maxLayers}
        tool={cession.cessionEditTool}
        spacePanning={cession.cessionSpacePan}
        summary={cession.cessionSummary}
        spanCount={cession.cessionSelectedSpansRef.current.length}
        maxSpans={MAX_CESSION_SPANS}
        busy={cession.cessionBusy}
        ceasefirePickMode={cession.ceasefirePickMode}
        subscribeInspect={props.subscribeInspect}
        getActiveInfo={props.getActiveInfo}
        onChangeTargetFaction={cession.onChangeCessionTargetFaction}
        onChangeTool={cession.onChangeCessionTool}
        onSelectAllTerritory={cession.onSelectAllCessionTerritory}
        onClear={cession.onClearCessionSelection}
        onFocusSelection={cession.onFocusCessionSelection}
        onBackToFaction={() => cession.onExitCessionMode(true)}
        onExit={() => cession.onExitCessionMode(false)}
        onSubmitClick={() => {
          const isAnnex = cession.cessionSummary.isAnnexation;
          const isReq = cession.cessionEditDirection === 'request';
          const targetFac = props.factionMap.get(cession.cessionTargetFactionId);
          const fromPts = isReq ? targetFac?.points : myFaction.points;
          const agreedDebtFloor =
            isAnnex && isReq && typeof fromPts === 'number' ? Math.min(0, fromPts) : null;
          const absorbedDebt =
            isAnnex && typeof fromPts === 'number' && fromPts < 0 ? fromPts : null;
          cession.onOpenCessionProposeConfirm({
            kind: 'propose',
            direction: cession.cessionEditDirection,
            targetFactionId: cession.cessionTargetFactionId,
            mode: isAnnex ? 'all' : 'partial',
            spans: [...cession.cessionSelectedSpansRef.current],
            cellCount: cession.cessionSummary.selectedCount,
            coreCount: cession.cessionSummary.selectedCoreCount,
            annexationMembers,
            agreedDebtFloor,
            absorbedDebt,
          });
        }}
        onZoomIn={props.onZoomIn}
        onZoomOut={props.onZoomOut}
      />
    );
  }

  if (cession.cessionPreview) {
    const preview = cession.cessionPreview;
    const summaryItem: CessionProposalSummary = {
      id: preview.id,
      from_faction_id: preview.from_faction_id,
      to_faction_id: preview.to_faction_id,
      direction: preview.direction,
      mode: preview.mode,
      cell_count: preview.proposed_cell_count,
      core_count: preview.proposed_core_count,
      bbox: preview.bbox,
      created_at: preview.created_at,
    };
    return (
      <CessionPreviewBar
        detail={preview}
        feedback={cession.cessionFeedback}
        myFactionId={props.user?.faction_id ?? 0}
        isLeader={Boolean(props.user?.permissions.is_leader)}
        isViceLeader={Boolean(props.user?.permissions.is_vice_leader)}
        isPhaseLocked={props.season.phase !== 'active'}
        factionMap={props.factionMap}
        busy={cession.cessionBusy}
        onFocusRange={() => {
          const spans =
            preview.active_spans.length > 0 ? preview.active_spans : preview.lost_spans;
          if (spans.length > 0) {
            cession.onFocusLogAreaSpans(spans);
          }
        }}
        onAcceptClick={() => cession.onRespondCessionDirect(summaryItem, true)}
        onReject={() => cession.onRespondCessionDirect(summaryItem, false)}
        onCancel={() => cession.onCancelCession(preview.id, preview.direction)}
        onBackToFaction={cession.onBackToFactionCessionTab}
        onClose={cession.onResetCessionState}
      />
    );
  }

  if (cession.cessionFeedback) {
    return (
      <aside class="auto-paint-editor-bar cession-preview-bar">
        <div role="alert">{cession.cessionFeedback}</div>
        <button type="button" class="btn btn-sm" onClick={cession.onBackToFactionCessionTab}>割譲一覧へ</button>
        <button type="button" class="btn btn-sm" onClick={cession.onResetCessionState}>閉じる</button>
      </aside>
    );
  }

  if (props.ceasefire?.preview) {
    const cf = props.ceasefire;
    return (
      <CeasefirePreviewBar
        detail={cf.preview!}
        myFactionId={props.user?.faction_id ?? 0}
        canCeasefire={Boolean(props.user?.permissions.can_ceasefire)}
        isPhaseLocked={props.season.phase !== 'active'}
        factionMap={props.factionMap}
        busy={cf.busy}
        pointUnit={props.season.point_unit}
        onFocusRange={cf.onFocusRange}
        onAccept={cf.onAccept}
        onCounter={cf.onCounter}
        onReject={cf.onReject}
        onCancel={cf.onCancel}
        onBackToFaction={cf.onBackToFaction}
        onClose={cf.onClose}
      />
    );
  }

  if (props.abandon?.active && props.myFaction) {
    const ab = props.abandon;
    return (
      <AbandonEditorBar
        tool={ab.tool}
        spacePanning={ab.spacePanning}
        selectedCount={ab.selectedCount}
        spanCount={ab.spanCount}
        busy={ab.busy}
        onChangeTool={ab.onChangeTool}
        onClear={ab.onClear}
        onBackToFaction={ab.onBackToFaction}
        onExit={ab.onExit}
        onPreviewClick={ab.onPreviewClick}
        onZoomIn={props.onZoomIn}
        onZoomOut={props.onZoomOut}
      />
    );
  }

  if (multiSelect.multiSelectActive) {
    return (
      <MultiSelectBar
        supportOption={hasSupportRelation(props.diplomacy, props.user?.faction_id ?? 0) ? props.multiSupport : undefined}
        actionMode={tools.actionMode}
        onChangeActionMode={(nextMode) => {
          tools.onClosePaintPalette();
          tools.onChangeActionMode(nextMode);
          if (nextMode === 2 || (nextMode === 0 && !props.canRecolor)) {
            tools.onSetEyedropperActive(false);
          }
        }}
        selectedColorId={tools.selectedColorId}
        onSelectColor={(cid) => {
          tools.onSelectColorId(cid);
          tools.onSetEyedropperActive(false);
        }}
        paintColorId={tools.paintColorId}
        onSelectPaintColor={(cid) => {
          tools.onSelectPaintColorId(cid);
          tools.onSetEyedropperActive(false);
        }}
        paletteOpen={tools.paintPaletteOpen}
        onTogglePalette={tools.onTogglePaintPalette}
        onClosePalette={tools.onClosePaintPalette}
        myFactionColorId={tools.myFactionColorId}
        onApplyPaintColorToAll={multiSelect.onApplyPaintColorToAllMultiSelect}
        recentColors={props.recentColors}
        eyedropperActive={tools.eyedropperActive}
        onToggleEyedropper={() => tools.onSetEyedropperActive((prev) => !prev)}
        selectedCount={multiSelect.multiSelectCount}
        maxCells={resolveMultiSelectMaxCells(props.season, props.user)}
        plan={multiSelect.multiSelectPlan}
        planPending={multiSelect.multiSelectPlanPending}
        availableAp={props.availableAp}
        canRecolor={props.canRecolor}
        tool={multiSelect.multiSelectTool}
        targetLayers={multiSelect.multiSelectTargetLayers}
        maxLayers={props.maxLayers}
        maxDevelopment={props.season.game_rules?.max_development}
        paintMaxPerSec={props.season.game_rules?.paint_max_per_sec}
        paintBurst={props.season.game_rules?.paint_burst}
        recolorMaxPerSec={props.season.game_rules?.recolor_max_per_sec}
        recolorBurst={props.season.game_rules?.recolor_burst}
        spacePanning={multiSelect.multiSelectSpacePan}
        onChangeTool={(nextTool) => {
          multiSelect.onChangeMultiSelectTool(nextTool);
          tools.onSetEyedropperActive(false);
        }}
        onChangeTargetLayers={multiSelect.onChangeMultiSelectTargetLayers}
        running={multiSelect.multiSelectRunning}
        progress={multiSelect.multiSelectProgress}
        onClear={multiSelect.onClearMultiSelectCells}
        onExit={multiSelect.onExitMultiSelectMode}
        onExecute={multiSelect.onExecuteMultiSelect}
        onCancelRun={multiSelect.onCancelMultiSelectRun}
        onRemoveSkipped={multiSelect.onRemoveSkippedMultiSelect}
      />
    );
  }

  return (
    <div class={`bottom-hud ${props.selectedCell ? 'has-selected-cell' : ''}`}>
      {/* 左下パネル: セル情報インスペクタ */}
      <HoverInspectorPanel
        onOpenHelp={props.onOpenHelpModal}
        alliances={props.diplomacy.alliances}
        subscribeInspect={props.subscribeInspect}
        getActiveInfo={props.getActiveInfo}
        selectedCell={props.selectedCell}
        factionMap={props.factionMap}
        user={props.user}
        season={props.season}
        actionMode={tools.actionMode}
        paintColorId={tools.effectivePaintColorId}
        availableAp={props.availableAp}
        maxLayers={props.maxLayers}
        assimilationReq={tools.assimilationReq}
        assimilationMaxDist={tools.assimilationMaxDist}
        overseasAssimilationMaxDist={tools.overseasAssimilationMaxDist}
        tickUnit={tools.tickUnit}
        tickShortUnit={tools.tickShortUnit}
        enemyNormalMult={tools.enemyNormalMult}
        enemyCoreMult={tools.enemyCoreMult}
        onCopyCoordLink={tools.onCopyCoordLink}
        onClearSelection={tools.onClearSelectedCell}
        onTogglePinFaction={tools.onTogglePinFaction}
        onExecuteSelected={tools.onExecuteSelectedCell}
      />

      {/* ツール & 256色パレット */}
      <ToolPanel
        supportOption={hasSupportRelation(props.diplomacy, props.user?.faction_id ?? 0) ? props.singleSupport : undefined}
        onOpenAuthModal={props.onOpenAuthModal}
        onOpenHelpModal={() => props.onOpenHelpModal()}
        actionMode={tools.actionMode}
        availableAp={props.availableAp}
        phase={props.season.phase}
        user={props.user}
        canRecolor={props.canRecolor}
        effectivePaintColorId={tools.effectivePaintColorId}
        myFactionColorId={tools.myFactionColorId}
        paintPaletteOpen={tools.paintPaletteOpen}
        eyedropperActive={tools.eyedropperActive}
        selectedColorId={tools.selectedColorId}
        recentColors={props.recentColors}
        isAutoPaintRunning={tools.isAutoPaintRunning}
        hasAutoPaintDraft={tools.hasAutoPaintDraft}
        autoPaintButtonTitle={tools.autoPaintButtonTitle}
        confirmTapMode={tools.confirmTapMode}
        subscribeInspect={props.subscribeInspect}
        getActiveInfo={props.getActiveInfo}
        onSelectPaintMode={() => {
          tools.onChangeActionMode(0);
          if (!props.canRecolor) tools.onSetEyedropperActive(false);
        }}
        onSelectRecolorMode={() => {
          tools.onClosePaintPalette();
          tools.onChangeActionMode(1);
        }}
        onSelectDevelopMode={() => {
          tools.onClosePaintPalette();
          tools.onSetEyedropperActive(false);
          tools.onChangeActionMode(2);
        }}
        onOpenAutoPaintModal={tools.onOpenAutoPaintModal}
        onResetPaintColorToFaction={() => {
          tools.onSelectPaintColorId(null);
          tools.onClosePaintPalette();
          tools.onSetEyedropperActive(false);
        }}
        onTogglePaintPalette={() => {
          tools.onTogglePaintPalette();
          tools.onSetEyedropperActive(false);
        }}
        onToggleEyedropper={() => {
          tools.onClosePaintPalette();
          tools.onSetEyedropperActive((prev) => !prev);
        }}
        onSelectPaintColor={(colorId) => {
          tools.onSelectPaintColorId(colorId);
          tools.onClosePaintPalette();
          tools.onSetEyedropperActive(false);
        }}
        onSelectRecolorColor={(colorId) => {
          tools.onSelectColorId(colorId);
          tools.onSetEyedropperActive(false);
        }}
        onZoomIn={props.onZoomIn}
        onZoomOut={props.onZoomOut}
        onToggleConfirmTapMode={tools.onToggleConfirmTapMode}
        onEnterMultiSelect={tools.onEnterMultiSelect}
      />
    </div>
  );
}
