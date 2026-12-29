import { AllianceSupportCheckbox, type AllianceSupportProps } from './AllianceSupportCheckbox';
import { InfoBadge } from './InfoBadge';
import { useEffect, useRef, useState } from 'preact/hooks';
import { useCompactViewport } from './useCompactViewport';
import { useModalFocusTrap } from './useModalFocusTrap';
import { formatAp } from '../shared/apFormat';
import {
  estimateBatchDurationSec,
  MultiSelectCell,
  MultiSelectPlan,
  MultiSelectTool,
  MultiSelectWarTargetSummary,
  normalizeMultiSelectTargetLayers,
} from '../shared/multiPaint';
import { ActionMode, FactionSummary, PALETTE_HEX } from '../shared/protocol';
import { ColorPaletteGrid } from './ColorPaletteGrid';
import { TargetLayerPickerPanel } from './TargetLayerPicker';

function formatSkippedReasonsPreview(plan: MultiSelectPlan | null): string {
  if (!plan || plan.skipped.length === 0) return '';
  return Array.from(new Set(plan.skipped.map((s) => s.reason)))
    .slice(0, 3)
    .join(' / ');
}

export interface MultiSelectProgressState {
  total: number;
  completed: number;
  succeeded: number;
  skipped: number;
  failed: number;
  currentCell: MultiSelectCell | null;
  canceling: boolean;
}

interface MultiSelectBarProps {
  supportOption?: AllianceSupportProps;
  actionMode: ActionMode;
  onChangeActionMode: (mode: ActionMode) => void;
  selectedColorId: number;
  onSelectColor: (colorId: number) => void;
  paintColorId: number | null;
  onSelectPaintColor: (colorId: number | null) => void;
  paletteOpen: boolean;
  onTogglePalette: () => void;
  onClosePalette: () => void;
  myFactionColorId: number | null;
  onApplyPaintColorToAll: () => void;
  recentColors: number[];
  eyedropperActive: boolean;
  onToggleEyedropper: () => void;
  selectedCount: number;
  maxCells: number;
  plan: MultiSelectPlan | null;
  planPending: boolean;
  availableAp: number;
  canRecolor: boolean;
  tool: MultiSelectTool;
  targetLayers: number | null;
  maxLayers: number;
  maxDevelopment?: number;
  paintMaxPerSec?: number;
  paintBurst?: number;
  recolorMaxPerSec?: number;
  recolorBurst?: number;
  spacePanning?: boolean;
  onChangeTool: (tool: MultiSelectTool) => void;
  onChangeTargetLayers: (targetLayers: number | null) => void;
  running: boolean;
  progress: MultiSelectProgressState | null;
  onClear: () => void;
  onExit: () => void;
  onExecute: () => void;
  onCancelRun: () => void;
  onRemoveSkipped?: () => void;
}

/** 複数選択（専用ツールバー方式） */
export function MultiSelectBar({
  actionMode,
  onChangeActionMode,
  selectedColorId,
  onSelectColor,
  paintColorId,
  onSelectPaintColor,
  paletteOpen,
  onTogglePalette,
  onClosePalette,
  myFactionColorId,
  onApplyPaintColorToAll,
  recentColors,
  eyedropperActive,
  onToggleEyedropper,
  selectedCount,
  maxCells,
  plan,
  planPending,
  availableAp,
  canRecolor,
  tool,
  targetLayers,
  maxLayers,
  maxDevelopment,
  paintMaxPerSec,
  paintBurst,
  recolorMaxPerSec,
  recolorBurst,
  spacePanning = false,
  onChangeTool,
  onChangeTargetLayers,
  running,
  supportOption,
  progress,
  onClear,
  onExit,
  onExecute,
  onCancelRun,
  onRemoveSkipped,
}: MultiSelectBarProps) {
  const [layerPickerOpen, setLayerPickerOpen] = useState(false);
  useEffect(() => {
    if (!layerPickerOpen) return;
    // window の複数選択終了より先に、手前の層数設定だけを閉じる。
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.isComposing || e.keyCode === 229 || e.ctrlKey || e.metaKey || e.altKey) return;
      if (document.querySelector('[aria-modal="true"]')) return;
      e.stopPropagation();
      setLayerPickerOpen(false);
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [layerPickerOpen]);
  const { isMobile, isTouchUi } = useCompactViewport();
  const [collapsed, setCollapsed] = useState<boolean>(isMobile);

  useEffect(() => {
    setCollapsed(isMobile);
  }, [isMobile]);

  useEffect(() => {
    if (paletteOpen || layerPickerOpen) {
      setCollapsed(false);
    }
  }, [paletteOpen, layerPickerOpen]);

  useEffect(() => {
    if (paletteOpen) {
      setLayerPickerOpen(false);
    }
  }, [paletteOpen]);

  useEffect(() => {
    if (running) {
      setLayerPickerOpen(false);
    }
  }, [running]);

  useEffect(() => {
    setLayerPickerOpen(false);
  }, [actionMode]);

  const effectivePaintColor = canRecolor ? paintColorId : null;
  const normalizedFactionColorId = myFactionColorId !== null ? myFactionColorId & 0xff : null;
  const isRecolorFactionColor =
    normalizedFactionColorId !== null && (selectedColorId & 0xff) === normalizedFactionColorId;

  const execCount = plan?.executable.length ?? 0;
  const alreadySatisfiedCount = plan?.alreadySatisfied?.length ?? 0;
  const skippedCount = plan?.skipped.length ?? 0;
  const hasPlanResult = execCount > 0 || alreadySatisfiedCount > 0 || skippedCount > 0;
  const hasUnpaintable = Boolean(actionMode === 0 && skippedCount > 0);
  const totalCostAp = plan?.totalCostAp ?? 0;
  const totalActionCount = plan?.totalActionCount ?? execCount;
  const isMultiStepPaint = (actionMode === 0 || actionMode === 2) && totalActionCount > execCount;
  const allAlreadySatisfied = Boolean(
    (actionMode === 0 || actionMode === 2) &&
      !hasUnpaintable &&
      execCount === 0 &&
      alreadySatisfiedCount > 0 &&
      (actionMode !== 2 || skippedCount === 0)
  );
  const allDevelopSkipped = Boolean(
    actionMode === 2 && execCount === 0 && alreadySatisfiedCount === 0 && skippedCount > 0
  );
  const mixedDevelopNoExec = Boolean(
    actionMode === 2 && execCount === 0 && alreadySatisfiedCount > 0 && skippedCount > 0
  );
  const insufficientAp = Boolean((actionMode === 0 || actionMode === 2) && plan?.insufficientAp);
  const withoutWar = plan?.withoutWar;
  const canRunWithoutWarOnly = Boolean(
    actionMode === 0 &&
      !hasUnpaintable &&
      plan &&
      plan.warTargets.length > 0 &&
      withoutWar &&
      withoutWar.executable.length > 0 &&
      (withoutWar.blockedCount ?? 0) === 0 &&
      !withoutWar.insufficientAp &&
      withoutWar.totalCostAp <= availableAp
  );
  const durationSec = estimateBatchDurationSec(
    actionMode,
    actionMode === 0 || actionMode === 2 ? totalActionCount : execCount,
    {
      paintMaxPerSec,
      paintBurst,
      recolorMaxPerSec,
      recolorBurst,
    }
  );
  // サーバーは120秒または割引1万手で端数を精算する。実際の待ち時間でも境界は変わる。
  const longDiscount = (plan?.encirclementBonusCount ?? 0) > 0 &&
    (durationSec >= 120 || (plan?.encirclementBonusCount ?? 0) > 10_000);
  const approximate = plan?.discountEstimateApprox || longDiscount;
  const canRun =
    !running &&
    !planPending &&
    execCount > 0 &&
    !hasUnpaintable &&
    !(actionMode === 0 && insufficientAp && !canRunWithoutWarOnly) &&
    !(actionMode === 2 && insufficientAp);
  const skippedPreview = formatSkippedReasonsPreview(plan);
  const executeButtonLabel =
    actionMode === 2
      ? allAlreadySatisfied
        ? `すべて到達済み (${alreadySatisfiedCount}マス)`
        : allDevelopSkipped
          ? `開発対象外 (${skippedCount}マス)`
          : mixedDevelopNoExec
            ? `到達 ${alreadySatisfiedCount} / 対象外 ${skippedCount}`
            : isMultiStepPaint
              ? `一括開発 (${execCount}マス・${totalActionCount}回 / ${formatAp(totalCostAp)} AP)`
              : `一括開発 (${execCount}マス / ${formatAp(totalCostAp)} AP)`
      : actionMode === 0
      ? hasUnpaintable
        ? `塗れないマスあり (${skippedCount}マス)`
        : allAlreadySatisfied
          ? `すべて到達済み (${alreadySatisfiedCount}マス)`
          : plan && plan.warTargets.length > 0
            ? insufficientAp && canRunWithoutWarOnly && withoutWar
              ? (() => {
                  const nwActions = withoutWar.totalActionCount ?? withoutWar.executable.length;
                  const nwCostStr = formatAp(withoutWar.totalCostAp);
                  return nwActions > withoutWar.executable.length
                    ? `非戦争を除いて実行 (${withoutWar.executable.length}マス・${nwActions}回 / ${nwCostStr} AP)`
                    : `非戦争を除いて実行 (${withoutWar.executable.length}マス / ${nwCostStr} AP)`;
                })()
              : isMultiStepPaint
                ? `開戦確認して実行 (${execCount}マス・${totalActionCount}回 / ${formatAp(totalCostAp)} AP)`
                : `開戦確認して実行 (${execCount}マス / ${formatAp(totalCostAp)} AP)`
            : isMultiStepPaint
              ? `一括実行 (${execCount}マス・${totalActionCount}回 / ${formatAp(totalCostAp)} AP)`
              : `一括実行 (${execCount}マス / ${formatAp(totalCostAp)} AP)`
      : `色変更を実行 (${execCount}マス)`;

  const toolGuide = running
    ? '順次実行中です（マップの移動・拡大縮小のみ可能）'
    : !isTouchUi && spacePanning
      ? 'Space押下中: ドラッグでマップ移動'
      : tool === 'cell'
        ? isTouchUi
          ? 'タップ・なぞりでマスを選択/解除'
          : 'クリック・なぞりでマスを選択/解除（Space押下で一時移動）'
        : tool === 'rect'
          ? isTouchUi
            ? 'ドラッグで矩形範囲内のマスを一括選択'
            : 'ドラッグで矩形範囲を選択 / Alt+ドラッグで解除（Space押下で一時移動）'
          : tool === 'rect-remove'
            ? isTouchUi
              ? 'ドラッグで矩形範囲内の選択を一括解除'
              : 'ドラッグで矩形範囲内の選択を一括解除（Space押下で一時移動）'
            : tool === 'cluster'
              ? `${isTouchUi ? 'タップ' : 'クリック'}で同じ勢力の陸続きの領土を一括選択・解除`
              : 'ドラッグでマップ移動（選択は変わりません）';

  const cancelButton = (
    <button
      key="cancel"
      type="button"
      class="btn btn-sm btn-danger"
      disabled={progress?.canceling}
      onKeyDown={(e) => {
        if (e.key === 'Enter' && e.repeat) {
          e.preventDefault();
        }
      }}
      onClick={onCancelRun}
    >
      {progress?.canceling ? '中断中...' : isTouchUi ? '中断' : '中断 (Esc)'}
    </button>
  );

  const clusterButton = (
    <button
      type="button"
      class={`btn btn-sm ${tool === 'cluster' ? 'ms-tool-active' : ''}`}
      aria-pressed={tool === 'cluster'}
      disabled={running}
      title={isTouchUi ? '陸続きの領土を一括選択・解除' : '陸続きの領土を一括選択・解除 (K)'}
      onClick={() => onChangeTool('cluster')}
    >
      {collapsed ? '塊' : '塊選択'}
    </button>
  );

  return (
    <aside
      class={`multi-select-bar ${actionMode === 1 ? 'mode-recolor' : ''} ${collapsed ? 'toolbar-collapsed' : ''}`}
      aria-label="複数選択ツールバー"
    >
      <div class="auto-paint-editor-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
          <span class={`debug-badge ${actionMode === 1 ? 'multi-select-badge-recolor' : ''}`}>
            {(() => {
              const devMax = Math.max(1, maxDevelopment ?? 100);
              const badgeTarget =
                actionMode === 2
                  ? normalizeMultiSelectTargetLayers(targetLayers, devMax)
                  : actionMode === 0
                    ? normalizeMultiSelectTargetLayers(targetLayers, maxLayers)
                    : null;
              if (actionMode === 2) {
                return badgeTarget !== null
                  ? `複数選択: 開発度${badgeTarget}まで`
                  : '複数選択: 開発 (+1)';
              }
              if (actionMode === 0) {
                return badgeTarget !== null
                  ? `複数選択: ${badgeTarget}層まで塗る`
                  : '複数選択: 塗る (+1層)';
              }
              return '複数選択: マス色変更';
            })()}
          </span>
          <span style={{ fontSize: '12px', fontWeight: 700 }}>
            {running
              ? collapsed && progress && progress.total > 0
                ? `残り ${selectedCount} マス (${progress.completed}/${progress.total}回)`
                : `残り ${selectedCount} マス`
              : `選択 ${selectedCount} / ${maxCells} マス`}
          </span>
          {!running && selectedCount > 0 && (
            <span
              style={{
                fontSize: '12px',
                fontWeight: 700,
                color:
                  hasUnpaintable || (insufficientAp && !canRunWithoutWarOnly)
                    ? '#fca5a5'
                    : allAlreadySatisfied
                      ? '#94a3b8'
                      : actionMode === 0
                        ? '#fde047'
                        : '#67e8f9',
              }}
            >
              {planPending && !hasPlanResult
                ? '見積計算中...'
                : actionMode === 2
                  ? allAlreadySatisfied
                    ? `すべて目標開発度以上に到達済み`
                    : allDevelopSkipped
                      ? `開発対象外 (${skippedCount}マス)`
                      : mixedDevelopNoExec
                        ? `到達済み ${alreadySatisfiedCount}マス · 開発対象外 ${skippedCount}マス`
                        : insufficientAp
                          ? `AP不足 (必要 ${formatAp(totalCostAp)} / 保有 ${formatAp(availableAp)} AP)`
                          : isMultiStepPaint
                            ? `開発 ${execCount}マス (計${totalActionCount}回) · 消費 ${formatAp(totalCostAp)} AP${durationSec > 0 ? ` (約${durationSec}秒)` : ''}`
                            : `開発 ${execCount}マス · 消費 ${formatAp(totalCostAp)} AP${skippedCount > 0 ? ` (対象外 ${skippedCount}マス)` : ''}`
                  : actionMode === 0
                  ? hasUnpaintable
                    ? `塗れないマスあり (${skippedCount}マス)`
                    : allAlreadySatisfied
                      ? `すべて ${targetLayers}層以上に到達済み`
                      : insufficientAp
                        ? canRunWithoutWarOnly && withoutWar
                          ? `全実行はAP不足 (非戦争除外: ${formatAp(withoutWar.totalCostAp)} AP${approximate ? ' 概算' : ''}で実行可)`
                          : `AP不足 (必要 ${formatAp(totalCostAp)}${approximate ? ' 概算' : ''} / 保有 ${formatAp(availableAp)} AP)`
                        : isMultiStepPaint
                          ? `実行 ${execCount}マス (計${totalActionCount}回) · 消費 ${formatAp(totalCostAp)} AP${approximate ? ' (概算)' : ''}${durationSec > 0 ? ` (約${durationSec}秒)` : ''}`
                          : `実行 ${execCount}マス · 消費 ${formatAp(totalCostAp)} AP${approximate ? ' (概算)' : ''}`
                  : `実行 ${execCount}マス · 0 AP${durationSec > 0 ? ` (約${durationSec}秒)` : ''}`}
            </span>
          )}
        </div>
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'flex-end',
            gap: '6px',
            flexWrap: 'wrap',
            marginLeft: 'auto',
          }}
        >
          <span style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>{toolGuide}</span>
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: '6px', flexShrink: 0 }}>
            <button
              type="button"
              class="btn btn-sm"
              aria-expanded={!collapsed}
              title={collapsed ? 'ツール一覧を展開します' : 'ツールバーを折りたたんでマップを広く表示します'}
              onClick={() => setCollapsed((prev) => !prev)}
            >
              {collapsed ? '▲ ツール' : '▼ 畳む'}
            </button>
            <button
              type="button"
              class="btn btn-sm btn-exit"
              disabled={running}
              title={
                isTouchUi
                  ? '複数選択を閉じて元のUIに戻ります'
                  : '複数選択を閉じて元のUIに戻ります (Esc / B)'
              }
              onClick={onExit}
            >
              閉じる
            </button>
          </div>
        </div>
      </div>

      {collapsed ? (
        <div class="toolbar-collapsed-actions">
          <div class="toolbar-collapsed-tools" role="group" aria-label="選択ツール">
            <button
              type="button"
              class={`btn btn-sm ${tool === 'cell' ? 'ms-tool-active' : ''}`}
              aria-pressed={tool === 'cell'}
              disabled={running}
              onClick={() => onChangeTool('cell')}
            >
              マス
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'rect' ? 'ms-tool-active' : ''}`}
              aria-pressed={tool === 'rect'}
              disabled={running}
              onClick={() => onChangeTool('rect')}
            >
              矩形
            </button>
            {clusterButton}
            <button
              type="button"
              class={`btn btn-sm ${tool === 'rect-remove' ? 'btn-danger' : ''}`}
              aria-pressed={tool === 'rect-remove'}
              disabled={running}
              onClick={() => onChangeTool('rect-remove')}
            >
              解除
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'pan' ? 'ms-tool-pan-active' : ''}`}
              aria-pressed={tool === 'pan'}
              disabled={running}
              onClick={() => onChangeTool('pan')}
            >
              移動
            </button>
          </div>
          <div class="toolbar-collapsed-primary">
            {running ? (
              cancelButton
            ) : (
              <button
                key="execute"
                type="button"
                class={`btn btn-sm ${
                  plan && plan.warTargets.length > 0 && canRun ? 'btn-gold' : 'btn-primary'
                }`}
                disabled={!canRun}
                title={
                  hasUnpaintable
                    ? `塗れないマス（${skippedPreview}）を選択から解除すると実行できます`
                    : undefined
                }
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && e.repeat) {
                    e.preventDefault();
                  }
                }}
                onClick={onExecute}
              >
                {executeButtonLabel}
              </button>
            )}
          </div>
        </div>
      ) : (
        <>

      {!running && selectedCount > 0 && plan && hasPlanResult && (
        <>
          <div class="multi-select-chips">
            {plan.counts.claim > 0 && (
              <span class="multi-select-chip chip-claim">空き地 {plan.counts.claim}</span>
            )}
            {plan.counts.reinforce > 0 && (
              <span class="multi-select-chip chip-reinforce">
                {targetLayers !== null
                  ? `重ね塗り ${plan.counts.reinforce}回`
                  : `重ね塗り ${plan.counts.reinforce}`}
              </span>
            )}
            {alreadySatisfiedCount > 0 && (
              <InfoBadge
                class="multi-select-chip chip-satisfied"
                title="すでに目標層数に到達しているため実行時にスルーされます"
              >
                到達済 {alreadySatisfiedCount}
              </InfoBadge>
            )}
            {plan.counts.capture > 0 && (
              <span class="multi-select-chip chip-capture">奪取 {plan.counts.capture}</span>
            )}
            {plan.counts.recolor > 0 && (
              <span class="multi-select-chip chip-recolor">色変更 {plan.counts.recolor}</span>
            )}
            {plan.warTargets.length > 0 && (
              <InfoBadge
                class="multi-select-chip chip-war"
                title="実行前に開戦確認ダイアログが表示されます"
              >
                要開戦 {plan.warTargets.reduce((s, t) => s + t.cellCount, 0)}
              </InfoBadge>
            )}
            {plan.enclaveCount > 0 && (
              <InfoBadge
                class="multi-select-chip chip-enclave"
                title="自勢力から離れた飛び地が最初の拠点マスに含まれます"
              >
                飛び地 {plan.enclaveCount}
              </InfoBadge>
            )}
            {plan.coreDistancePenaltyCount > 0 && (
              <InfoBadge
                class="multi-select-chip chip-core-dist"
                title="最寄りの中核マスから一定距離を超えて離れているため、追加APが発生するマスが含まれます"
              >
                遠征 {plan.coreDistancePenaltyCount}
              </InfoBadge>
            )}
            {(() => {
              const encCount = plan.encirclementBonusCount ?? 0;
              const totalSaved = plan.attackBonusSavedAp ?? 0;
              return encCount > 0 && (
                <InfoBadge
                  class="multi-select-chip chip-encirclement-bonus"
                  title="包囲中の敵クラスタへの攻撃ボーナス（コスト軽減）が適用されるマスが含まれます"
                >
                  {totalSaved > 0
                    ? `包囲ボーナス ${encCount} (-${formatAp(totalSaved)} AP)`
                    : `包囲ボーナス ${encCount}`}
                </InfoBadge>
              );
            })()}
            {skippedCount > 0 && (
              <InfoBadge class="multi-select-chip chip-skip" title={skippedPreview}>
                除外 {skippedCount}
              </InfoBadge>
            )}
          </div>
          {longDiscount && (
            <div>長時間の実行では包囲割引の端数精算で消費APが変わり、見積額を超える手はスキップされる場合があります。</div>
          )}
          {skippedCount > 0 && skippedPreview && (
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                flexWrap: 'wrap',
                gap: '6px',
                fontSize: '11px',
                color: hasUnpaintable ? '#fca5a5' : 'var(--text-muted)',
                lineHeight: 1.4,
                wordBreak: 'break-word',
              }}
            >
              <span>
                {hasUnpaintable
                  ? `実行不可（塗れないマスを解除してください）: ${skippedPreview}`
                  : `除外理由: ${skippedPreview}`}
              </span>
              {hasUnpaintable && onRemoveSkipped && !running && (
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={planPending}
                  title={
                    isTouchUi
                      ? '塗れないマスを選択からまとめて解除します'
                      : '塗れないマスを選択からまとめて解除します (X)'
                  }
                  onClick={onRemoveSkipped}
                  style={{ fontSize: '10.5px', padding: '2px 8px' }}
                >
                  塗れないマスを一括解除
                </button>
              )}
            </div>
          )}
        </>
      )}

      {actionMode === 2 ? (
        <div class="auto-paint-brush-row">
          {(() => {
            const devMax = Math.max(1, maxDevelopment ?? 100);
            const normalizedTarget = normalizeMultiSelectTargetLayers(targetLayers, devMax);
            return (
              <div
                class="multi-select-target-layer"
                title="選択した自勢力の中核マスが指定した開発度になるまで AP のみで開発します"
              >
                <span style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>目標開発度:</span>
                <button
                  type="button"
                  class={`btn btn-sm ${layerPickerOpen ? 'ms-toggle-active' : ''}`}
                  disabled={running}
                  aria-expanded={layerPickerOpen}
                  onClick={() => {
                    setLayerPickerOpen((prev) => {
                      const next = !prev;
                      if (next) onClosePalette();
                      return next;
                    });
                  }}
                >
                  {normalizedTarget !== null
                    ? `開発度${normalizedTarget}まで ${layerPickerOpen ? '▴' : '▾'}`
                    : `+1 (通常) ${layerPickerOpen ? '▴' : '▾'}`}
                </button>
              </div>
            );
          })()}
          <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
            ※AP消費のみ・自勢力の中核マスのみ対象
          </span>
        </div>
      ) : actionMode === 0 ? (
        <div class="auto-paint-brush-row">
          {supportOption && <AllianceSupportCheckbox {...supportOption} disabled={running} />}
          {(() => {
            const normalizedTarget = normalizeMultiSelectTargetLayers(targetLayers, maxLayers);
            return (
              <div
                class="multi-select-target-layer"
                title="選択したマスが指定した層数になるまで重ね塗りします（すでに到達済みのマスはスルー）"
              >
                <span style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>目標層:</span>
                <button
                  type="button"
                  class={`btn btn-sm ${layerPickerOpen ? 'ms-toggle-active' : ''}`}
                  disabled={running}
                  aria-expanded={layerPickerOpen}
                  onClick={() => {
                    setLayerPickerOpen((prev) => {
                      const next = !prev;
                      if (next) onClosePalette();
                      return next;
                    });
                  }}
                >
                  {normalizedTarget !== null
                    ? `${normalizedTarget}層まで ${layerPickerOpen ? '▴' : '▾'}`
                    : `+1層 (通常) ${layerPickerOpen ? '▴' : '▾'}`}
                </button>
              </div>
            );
          })()}
          <span class="multi-select-tool-sep" aria-hidden="true" />
          <span style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>塗る色:</span>
          <button
            type="button"
            class={`btn btn-sm ${paletteOpen ? 'ms-toggle-active' : ''}`}
            disabled={running || !canRecolor}
            aria-expanded={canRecolor ? paletteOpen : undefined}
            title={
              canRecolor
                ? isTouchUi
                  ? 'タップでパレットを開閉し、塗る色・勢力色・スポイトを選択できます'
                  : 'クリックでパレットを開閉し、塗る色・勢力色・スポイトを選択できます (P)'
                : '所属勢力でマス色変更権限がありません'
            }
            onClick={() => {
              if (!paletteOpen) setLayerPickerOpen(false);
              onTogglePalette();
            }}
          >
            <span
              class="color-dot"
              style={{
                background:
                  effectivePaintColor !== null
                    ? PALETTE_HEX[effectivePaintColor & 0xff]
                    : myFactionColorId !== null
                      ? PALETTE_HEX[myFactionColorId & 0xff]
                      : '#94a3b8',
              }}
            />
            {effectivePaintColor !== null
              ? `色 #${effectivePaintColor} ${paletteOpen ? '▴' : '▾'}`
              : canRecolor
                ? `勢力色 ${paletteOpen ? '▴' : '▾'}`
                : '勢力色'}
          </button>
          {canRecolor &&
            recentColors.map((cid) => (
              <button
                key={cid}
                type="button"
                class={`recent-swatch ${effectivePaintColor === cid ? 'selected' : ''}`}
                style={{ background: PALETTE_HEX[cid] }}
                disabled={running}
                title={`最近使った色 #${cid}`}
                aria-label={`塗る色 #${cid}`}
                onClick={() => {
                  onSelectPaintColor(cid);
                  onClosePalette();
                }}
              />
            ))}
          {canRecolor && selectedCount > 0 && (
            <button
              type="button"
              class="btn btn-sm"
              disabled={running}
              title="選択中の全マスに現在の塗る色を一括反映します"
              onClick={onApplyPaintColorToAll}
            >
              全選択へ反映
            </button>
          )}
          {!canRecolor && (
            <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
              ※色変更権限なしのため勢力色のみ
            </span>
          )}
        </div>
      ) : (
        <div class="auto-paint-brush-row">
          <span style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>変更色:</span>
          <button
            type="button"
            class={`btn btn-sm ${paletteOpen ? 'ms-toggle-active' : ''}`}
            disabled={running}
            aria-expanded={paletteOpen}
            title={
              isTouchUi
                ? 'タップでパレットを開閉し、変更色・勢力色・スポイトを選択できます'
                : 'クリックでパレットを開閉し、変更色・勢力色・スポイトを選択できます (P)'
            }
            onClick={onTogglePalette}
          >
            <span
              class="color-dot"
              style={{ background: PALETTE_HEX[selectedColorId & 0xff] }}
            />
            {isRecolorFactionColor
              ? `勢力色 (#${selectedColorId}) ${paletteOpen ? '▴' : '▾'}`
              : `色 #${selectedColorId} ${paletteOpen ? '▴' : '▾'}`}
          </button>
          {recentColors.map((cid) => (
            <button
              key={cid}
              type="button"
              class={`recent-swatch ${selectedColorId === cid ? 'selected' : ''}`}
              style={{ background: PALETTE_HEX[cid] }}
              disabled={running}
              title={`最近使った色 #${cid}`}
              aria-label={`変更色 #${cid}`}
              onClick={() => {
                onSelectColor(cid);
                onClosePalette();
              }}
            />
          ))}
          {!canRecolor && (
            <span style={{ fontSize: '11px', color: '#fca5a5' }}>
              ※所属勢力でマス色変更権限がありません
            </span>
          )}
        </div>
      )}

      {layerPickerOpen && !running && (actionMode === 0 || actionMode === 2) && (
        <TargetLayerPickerPanel
          value={normalizeMultiSelectTargetLayers(targetLayers, actionMode === 2 ? Math.max(1, maxDevelopment ?? 100) : maxLayers) ?? 0}
          maxLayers={actionMode === 2 ? Math.max(1, maxDevelopment ?? 100) : maxLayers}
          zeroMode="plus_one"
          zeroLabel={actionMode === 2 ? '+1 (通常)' : '+1層 (通常)'}
          title={
            actionMode === 2
              ? '目標開発度を選択（すでに到達済みのマスはスルー）'
              : '目標層を選択（すでに到達済みのマスはスルー）'
          }
          disabled={running}
          onChange={(val) => onChangeTargetLayers(val > 0 ? val : null)}
          onClose={() => setLayerPickerOpen(false)}
        />
      )}

      {paletteOpen && !running && actionMode !== 2 && (actionMode === 1 || canRecolor) && (
        <div class="auto-paint-palette-popover">
          <div class="palette-popover-header">
            <span>
              {actionMode === 0
                ? plan?.executable.some((e) => typeof e.supportOwner === 'number' && e.supportOwner > 0)
                  ? '塗る色を選択（自勢力帰属のみ適用。同盟国の新規取得は代表色、重ね塗りは元の色を維持）'
                  : '塗る色を選択（新規・奪取・重ね塗りに適用）'
                : '変更色を選択'}
            </span>
            <div style={{ display: 'flex', gap: '4px', alignItems: 'center' }}>
              {actionMode === 0 && (
                <button
                  type="button"
                  class={`btn btn-sm ${effectivePaintColor === null ? 'ms-toggle-active' : ''}`}
                  style={{ padding: '1px 6px', fontSize: '11px' }}
                  title="勢力代表色で塗ります（重ね塗り時は既存マスの色を維持）"
                  onClick={() => {
                    onSelectPaintColor(null);
                    onClosePalette();
                  }}
                >
                  {myFactionColorId !== null && (
                    <span
                      class="color-dot"
                      style={{ background: PALETTE_HEX[myFactionColorId & 0xff] }}
                    />
                  )}
                  勢力色
                </button>
              )}
              {actionMode === 1 && normalizedFactionColorId !== null && (
                <button
                  type="button"
                  class={`btn btn-sm ${isRecolorFactionColor ? 'ms-toggle-active' : ''}`}
                  style={{ padding: '1px 6px', fontSize: '11px' }}
                  title={`自勢力の代表色 (#${normalizedFactionColorId}) を変更色として選択します`}
                  onClick={() => {
                    onSelectColor(normalizedFactionColorId);
                    onClosePalette();
                  }}
                >
                  <span
                    class="color-dot"
                    style={{ background: PALETTE_HEX[normalizedFactionColorId] }}
                  />
                  勢力色
                </button>
              )}
              <button
                type="button"
                class={`btn btn-sm ${eyedropperActive ? 'ms-toggle-active' : ''}`}
                aria-pressed={eyedropperActive}
                style={{ padding: '1px 6px', fontSize: '11px' }}
                title={
                  actionMode === 0
                    ? isTouchUi
                      ? 'マップ上のマスをタップして塗る色を拾います'
                      : 'マップ上のマスをクリックして塗る色を拾います (I)'
                    : isTouchUi
                      ? 'マップ上のマスをタップして色を拾います'
                      : 'マップ上のマスをクリックして色を拾います (I)'
                }
                onClick={() => {
                  onToggleEyedropper();
                  onClosePalette();
                }}
              >
                スポイト
              </button>
            </div>
          </div>
          <ColorPaletteGrid
            selectedColorId={actionMode === 0 ? effectivePaintColor : selectedColorId}
            ariaLabelPrefix={actionMode === 0 ? '塗るカラー' : '変更カラー'}
            onSelect={(idx) => {
              if (actionMode === 0) {
                onSelectPaintColor(idx);
              } else {
                onSelectColor(idx);
              }
              onClosePalette();
            }}
          />
        </div>
      )}

      {running && progress && (
        <div class="multi-select-progress">
          <div class="multi-select-progress-meta">
            <span>
              {progress.canceling ? '中断中...' : '順次実行中'} ({progress.completed} /{' '}
              {progress.total})
              {progress.currentCell
                ? ` · (${progress.currentCell.x}, ${progress.currentCell.y})`
                : ''}
            </span>
            <span>
              成功 {progress.succeeded}
              {progress.skipped > 0 ? ` · スキップ ${progress.skipped}` : ''}
              {progress.failed > 0 ? ` · 失敗 ${progress.failed}` : ''}
            </span>
          </div>
          <div class="multi-select-progress-track">
            <div
              class="multi-select-progress-fill"
              style={{
                width: `${
                  progress.total > 0
                    ? Math.min(100, Math.round((progress.completed / progress.total) * 100))
                    : 0
                }%`,
              }}
            />
          </div>
        </div>
      )}

      <div class="auto-paint-editor-tools">
        <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap', alignItems: 'center' }}>
          <div class="multi-select-seg" role="group" aria-label="操作種別">
            <button
              type="button"
              class={`btn btn-sm ${actionMode === 0 ? 'ms-action-paint' : ''}`}
              aria-pressed={actionMode === 0}
              disabled={running}
              onClick={() => onChangeActionMode(0)}
            >
              塗る
            </button>
            <button
              type="button"
              class={`btn btn-sm ${actionMode === 1 ? 'ms-action-recolor' : ''}`}
              aria-pressed={actionMode === 1}
              disabled={running}
              onClick={() => onChangeActionMode(1)}
            >
              マス色変更
            </button>
            <button
              type="button"
              class={`btn btn-sm ${actionMode === 2 ? 'ms-action-paint' : ''}`}
              aria-pressed={actionMode === 2}
              disabled={running}
              onClick={() => onChangeActionMode(2)}
            >
              開発
            </button>
          </div>
          <div class="multi-select-seg" role="group" aria-label="選択ツール">
            <button
              type="button"
              class={`btn btn-sm ${tool === 'cell' ? 'ms-tool-active' : ''}`}
              aria-pressed={tool === 'cell'}
              disabled={running}
              title={
                isTouchUi
                  ? 'タップ・なぞりでマスを選択/解除します'
                  : 'クリック・なぞりでマスを選択/解除します (C) / Space長押しで一時移動'
              }
              onClick={() => onChangeTool('cell')}
            >
              マス選択
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'rect' ? 'ms-tool-active' : ''}`}
              aria-pressed={tool === 'rect'}
              disabled={running}
              title={
                isTouchUi
                  ? 'ドラッグで矩形範囲を選択します'
                  : 'ドラッグで矩形範囲を選択 / Alt+ドラッグで解除します (R) / Space長押しで一時移動'
              }
              onClick={() => onChangeTool('rect')}
            >
              矩形選択
            </button>
            {clusterButton}
            <button
              type="button"
              class={`btn btn-sm ${tool === 'rect-remove' ? 'btn-danger' : ''}`}
              aria-pressed={tool === 'rect-remove'}
              disabled={running}
              title={
                isTouchUi
                  ? 'ドラッグで矩形範囲内の選択を一括解除します'
                  : 'ドラッグで矩形範囲内の選択を一括解除します (E) / Space長押しで一時移動'
              }
              onClick={() => onChangeTool('rect-remove')}
            >
              矩形解除
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'pan' ? 'ms-tool-pan-active' : ''}`}
              aria-pressed={tool === 'pan'}
              disabled={running}
              title={
                isTouchUi
                  ? '選択を変更せずマップをドラッグ移動します'
                  : '選択を変更せずマップをドラッグ移動します (V)'
              }
              onClick={() => onChangeTool('pan')}
            >
              移動
            </button>
          </div>
        </div>

        <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
          <button
            type="button"
            class="btn btn-sm ms-btn-clear"
            disabled={running || selectedCount === 0}
            title={
              isTouchUi
                ? '選択中のマスをすべて解除します'
                : '選択中のマスをすべて解除します (Delete / Backspace)'
            }
            onClick={onClear}
          >
            クリア
          </button>
          {running ? (
            cancelButton
          ) : (
            <button
              key="execute"
              type="button"
              class={`btn btn-sm ${
                plan && plan.warTargets.length > 0 && canRun ? 'btn-gold' : 'btn-primary'
              }`}
              disabled={!canRun}
              title={
                hasUnpaintable
                  ? `塗れないマス（${skippedPreview}）を選択から解除すると実行できます`
                  : allAlreadySatisfied
                    ? `選択中のマスはすべて ${targetLayers}層以上に到達済みです`
                    : insufficientAp && !canRunWithoutWarOnly
                      ? `APが不足しています（必要 ${formatAp(totalCostAp)} / 保有 ${formatAp(availableAp)} AP）`
                      : execCount === 0
                        ? '実行可能なマスを選択してください'
                        : isTouchUi
                          ? undefined
                          : '選択中のマスを一括実行します (Enter)'
              }
              onKeyDown={(e) => {
                if (e.key === 'Enter' && e.repeat) {
                  e.preventDefault();
                }
              }}
              onClick={onExecute}
            >
              {executeButtonLabel}
            </button>
          )}
        </div>
      </div>
        </>
      )}
    </aside>
  );
}

interface BatchWarConfirmModalProps {
  changed?: boolean;
  warning?: string;
  warTargets: MultiSelectWarTargetSummary[];
  factionMap: Map<number, FactionSummary>;
  totalExecCount: number;
  totalActionCount?: number;
  totalCostAp: number;
  nonWarExecCount: number;
  nonWarActionCount?: number;
  nonWarCostAp: number;
  nonWarEnclaveCount?: number;
  nonWarBlockedCount?: number;
  planPending?: boolean;
  availableAp: number;
  myProtectionRemainingTicks?: number;
  onCancel: () => void;
  onConfirmAll: () => void;
  onConfirmWithoutWar: () => void;
}

/** 複数選択の一括実行前に非戦争勢力への宣戦布告を確認するモーダル */
export function BatchWarConfirmModal({
  changed,
  warning,
  warTargets,
  factionMap,
  totalExecCount,
  totalActionCount,
  totalCostAp,
  nonWarExecCount,
  nonWarActionCount,
  nonWarCostAp,
  nonWarEnclaveCount = 0,
  nonWarBlockedCount = 0,
  planPending = false,
  availableAp,
  myProtectionRemainingTicks = 0,
  onCancel,
  onConfirmAll,
  onConfirmWithoutWar,
}: BatchWarConfirmModalProps) {
  const canRunAll = !planPending && totalExecCount > 0 && totalCostAp <= availableAp;
  const canRunWithoutWar =
    !planPending && nonWarExecCount > 0 && nonWarBlockedCount === 0 && nonWarCostAp <= availableAp;
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);

  return (
    <div class="modal-backdrop" onClick={onCancel}>
      <div
        ref={cardRef}
        class="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="multi-select-war-modal-title"
        tabIndex={-1}
        style={{ maxWidth: '480px' }}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="multi-select-war-modal-title" style={{ color: '#fca5a5' }}>一括実行の開戦確認</h2>
          <button type="button" class="btn btn-sm btn-exit" onClick={onCancel}>
            閉じる
          </button>
        </div>

        <p style={{ fontSize: '13px', lineHeight: 1.65, marginBottom: '12px' }}>
          選択中のマスに非戦争状態の勢力領土が含まれています。そのまま実行すると以下の勢力と
          <strong>即座に開戦状態</strong>になります。
        </p>

        {myProtectionRemainingTicks > 0 && (
          <div
            style={{
              marginBottom: '12px',
              padding: '8px 10px',
              borderRadius: '8px',
              background: 'rgba(245, 158, 11, 0.14)',
              border: '1px solid rgba(245, 158, 11, 0.4)',
              color: '#fde68a',
              fontSize: '12px',
              lineHeight: 1.55,
            }}
          >
            ※ 自勢力は設立後保護期間中（残り <strong>{myProtectionRemainingTicks} Tick</strong>）です。
            「宣戦布告してすべて実行」を選ぶと保護期間が<strong>即座に解除</strong>されます
            （「非戦争勢力を除いて実行」を選べば保護は維持されます）。
          </div>
        )}

        {changed && <p class="notif-card" role="alert">開戦相手が変わりました。対象勢力を再確認してください。</p>}
        {warning && <p class="notif-card" role="alert">{warning}</p>}
        <div class="batch-war-target-list">
          {warTargets.map((t) => {
            const fac = factionMap.get(t.factionId);
            const facName = fac?.name ?? `勢力 #${t.factionId}`;
            return (
              <div key={t.factionId} class="batch-war-target-row">
                <span class="batch-war-target-name-wrap">
                  <span
                    class="color-dot"
                    style={{ background: PALETTE_HEX[(fac?.color_id ?? 0) & 0xff] }}
                  />
                  <strong class="batch-war-target-name" title={facName}>
                    {facName}
                  </strong>
                </span>
                <span class="batch-war-target-cost">
                  {t.cellCount}マス · {formatAp(t.totalCostAp)} AP
                </span>
              </div>
            );
          })}
        </div>

        <div
          style={{
            display: 'flex',
            flexDirection: 'column',
            gap: '8px',
            marginTop: '14px',
          }}
        >
          <button
            type="button"
            class="btn btn-danger"
            disabled={!canRunAll}
            onClick={onConfirmAll}
          >
            {totalActionCount && totalActionCount > totalExecCount
              ? `宣戦布告してすべて実行（${totalExecCount}マス・${totalActionCount}回 / ${formatAp(totalCostAp)} AP）`
              : `宣戦布告してすべて実行（${totalExecCount}マス / ${formatAp(totalCostAp)} AP）`}
          </button>
          {nonWarExecCount > 0 && (
            <>
              <button
                type="button"
                class="btn btn-primary"
                disabled={!canRunWithoutWar}
                onClick={onConfirmWithoutWar}
              >
                {nonWarActionCount && nonWarActionCount > nonWarExecCount
                  ? `非戦争勢力を除いて実行（${nonWarExecCount}マス・${nonWarActionCount}回 / ${formatAp(nonWarCostAp)} AP）`
                  : `非戦争勢力を除いて実行（${nonWarExecCount}マス / ${formatAp(nonWarCostAp)} AP）`}
              </button>
              {nonWarBlockedCount > 0 ? (
                <p style={{ fontSize: '11.5px', color: '#fca5a5', margin: 0, textAlign: 'center' }}>
                  ※非戦争勢力を除外すると隣接できず塗れないマスが {nonWarBlockedCount}マス 発生するため実行できません
                </p>
              ) : (
                nonWarEnclaveCount > 0 && (
                  <p style={{ fontSize: '11.5px', color: '#d8b4fe', margin: 0, textAlign: 'center' }}>
                    ※除外により飛び地 {nonWarEnclaveCount}マスが発生します
                  </p>
                )
              )}
            </>
          )}
          <button type="button" class="btn" onClick={onCancel}>
            キャンセル
          </button>
        </div>
      </div>
    </div>
  );
}
