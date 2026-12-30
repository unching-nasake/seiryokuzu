import type { BottomHudHostProps } from './BottomHudHost';
import type { useAutoPaintEditor } from './hooks/useAutoPaintEditor';
import type { useCessionController } from './hooks/useCessionController';

export function buildAutoPaintHud(
  editor: ReturnType<typeof useAutoPaintEditor>,
  subscribeSummary: BottomHudHostProps['autoPaint']['subscribeSummary']
): BottomHudHostProps['autoPaint'] {
  return {
    autoPaintEditActive: editor.autoPaintEditActive,
    autoPaintDraft: editor.autoPaintDraft,
    autoPaintSummary: editor.autoPaintSummary,
    subscribeSummary,
    autoPaintEditTool: editor.autoPaintEditTool,
    autoPaintSpacePan: editor.autoPaintSpacePan,
    autoPaintBrushColor: editor.autoPaintBrushColor,
    autoPaintCaptureColorMode: editor.autoPaintCaptureColorMode,
    autoPaintCaptureMergeMode: editor.autoPaintCaptureMergeMode,
    autoPaintCaptureSelectMode: editor.autoPaintCaptureSelectMode,
    autoPaintSaving: editor.autoPaintSaving,
    autoPaintHasUnsavedChanges: editor.autoPaintHasUnsavedChanges,
    autoPaintHistoryCounts: editor.autoPaintHistoryCounts,
    autoPaintSelectedRectIndex: editor.autoPaintSelectedRectIndex,
    onToggleAutoPaintDraftEnabled: editor.toggleDraftEnabled,
    onChangeAutoPaintTool: editor.changeEditorTool,
    onToggleAutoPaintEyedropper: editor.toggleEditorEyedropper,
    onChangeAutoPaintBrushColor: editor.changeEditorBrushColor,
    onChangeAutoPaintCaptureColorMode: (mode) => {
      editor.autoPaintCaptureColorModeRef.current = mode;
      editor.setAutoPaintCaptureColorMode(mode);
    },
    onChangeAutoPaintCaptureMergeMode: (mode) => {
      editor.autoPaintCaptureMergeModeRef.current = mode;
      editor.setAutoPaintCaptureMergeMode(mode);
    },
    onChangeAutoPaintCaptureSelectMode: (mode) => {
      editor.autoPaintCaptureSelectModeRef.current = mode;
      editor.setAutoPaintCaptureSelectMode(mode);
    },
    onAutoPaintUndo: editor.handleAutoPaintUndo,
    onAutoPaintRedo: editor.handleAutoPaintRedo,
    onClearAutoPaintDraft: editor.clearDraftTargets,
    onDiscardAutoPaintDraft: () => editor.resetAutoPaintEditSession(),
    onExitAutoPaintToModal: () => editor.exitAutoPaintEditMode(true),
    onSaveAutoPaintDraft: () => void editor.handleSaveAutoPaintFromEditor(),
    onUpdateSelectedAutoPaintRectColor: editor.updateSelectedRectColor,
    onMoveSelectedAutoPaintRectOrder: editor.moveSelectedRectOrder,
    onDeleteSelectedAutoPaintRect: editor.deleteSelectedRect,
    onDeselectAutoPaintRect: editor.deselectAutoPaintRect,
  };
}

export function buildCessionHud(
  editor: ReturnType<typeof useCessionController>,
  requestOverlayRedraw: () => void,
  clearCessionSelection: () => void,
  focusLogAreaSpans: BottomHudHostProps['cession']['onFocusLogAreaSpans']
): BottomHudHostProps['cession'] {
  return {
    cessionEditActive: editor.cessionEditActive,
    cessionEditDirection: editor.cessionEditDirection,
    cessionTargetFactionId: editor.cessionTargetFactionId,
    requestAdjacentFactionIds: editor.requestAdjacentFactionIds,
    cessionEditTool: editor.cessionEditTool,
    cessionSpacePan: editor.cessionSpacePan,
    cessionSummary: editor.cessionSummary,
    cessionSelectedSpansRef: editor.cessionSelectedSpansRef,
    cessionBusy: editor.cessionBusy,
    cessionFeedback: editor.mapCessionFeedback,
    cessionPreview: editor.cessionPreview,
    ceasefirePickMode: editor.ceasefirePick
      ? {
          targetFactionId: editor.ceasefirePick.targetFactionId,
          maxSpans: editor.ceasefirePick.maxSpans,
          onConfirmPick: editor.confirmCeasefireCessionPick,
          onCancelPick: () => editor.exitCessionMode(false),
        }
      : null,
    onChangeCessionTargetFaction: (fid) => {
      const prevFid = editor.cessionTargetFactionIdRef.current;
      // 手動で要求先・譲渡先を変更した時点で進行中の矩形・ストローク復元を失効させ、
      // 別の勢力を経由して同じIDへ戻した場合でも旧選択や要求先を巻き戻さない
      editor.cessionEditEpochRef.current += 1;
      editor.cessionRectDragRef.current = null;
      editor.cessionCellStrokeRef.current = null;
      editor.cessionTargetFactionIdRef.current = fid;
      editor.setCessionTargetFactionId(fid);
      if (editor.cessionEditDirectionRef.current === 'request' && prevFid !== fid) {
        editor.syncCessionSelectedKeys(new Set());
      }
      requestOverlayRedraw();
    },
    onChangeCessionTool: (nextTool) => editor.setCessionEditTool(nextTool),
    onSelectAllCessionTerritory: editor.selectAllCessionTerritory,
    onClearCessionSelection: clearCessionSelection,
    onFocusCessionSelection: editor.focusCessionSelectionOrFaction,
    onExitCessionMode: (ret) => editor.exitCessionMode(ret),
    onOpenCessionProposeConfirm: editor.openCessionProposeConfirm,
    onFocusLogAreaSpans: focusLogAreaSpans,
    onRespondCessionDirect: (p, accept) => void editor.handleRespondCessionDirect(p, accept),
    onCancelCession: (id, dir) => void editor.handleCancelCession(id, dir),
    onResetCessionState: () => editor.resetCessionState(),
    onBackToFactionCessionTab: () => editor.exitCessionMode(true),
  };
}
