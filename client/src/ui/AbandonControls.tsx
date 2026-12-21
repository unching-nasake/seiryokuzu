import { useEffect, useRef, useState } from 'preact/hooks';
import { MAX_CESSION_SPANS } from '../shared/cession';
import { formatPointsShort, formatPointsSigned } from '../shared/pointFormat';
import {
  AbandonPreviewSummary,
  DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  DEFAULT_POINT_UNIT,
} from '../shared/protocol';
import type { AbandonEditTool } from './hooks/useAbandonController';
import { useCompactViewport } from './useCompactViewport';
import { useModalFocusTrap } from './useModalFocusTrap';

export interface AbandonEditorBarProps {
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
  onZoomIn: () => void;
  onZoomOut: () => void;
}

/** マップ上で放棄する占領地（非中核マス）を選択する下部ツールバー */
export function AbandonEditorBar({
  tool,
  spacePanning,
  selectedCount,
  spanCount,
  busy,
  onChangeTool,
  onClear,
  onBackToFaction,
  onExit,
  onPreviewClick,
  onZoomIn,
  onZoomOut,
}: AbandonEditorBarProps) {
  const { isMobile, isTouchUi } = useCompactViewport();
  const [collapsed, setCollapsed] = useState<boolean>(isMobile);

  useEffect(() => {
    setCollapsed(isMobile);
  }, [isMobile]);

  const spansExceeded = spanCount > MAX_CESSION_SPANS;
  const canPreview = !busy && selectedCount > 0 && !spansExceeded;

  const toolGuide =
    !isTouchUi && spacePanning
      ? 'Space押下中: ドラッグでマップ移動'
      : tool === 'rect'
        ? isTouchUi
          ? 'ドラッグで矩形内の占領地を選択します'
          : 'ドラッグで矩形選択 · Alt+ドラッグで解除'
        : tool === 'cell'
          ? isTouchUi
            ? 'タップ・なぞりで占領地を個別選択/解除します'
            : 'クリック・なぞりで占領地を個別選択/解除します'
          : tool === 'erase'
            ? isTouchUi
              ? 'タップ・なぞりで選択を解除します'
              : 'クリック・なぞりで選択を解除します'
            : 'ドラッグでマップ移動（選択は変わりません）';

  return (
    <aside
      class={`auto-paint-editor-bar cession-editor-bar ${collapsed ? 'toolbar-collapsed' : ''}`}
      aria-label="占領地放棄範囲選択ツールバー"
    >
      <div class="auto-paint-editor-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
          <span class="debug-badge">占領地放棄を選択中</span>
          <span style={{ fontSize: '12px', fontWeight: 700, fontVariantNumeric: 'tabular-nums' }}>
            選択 {selectedCount.toLocaleString()} マス
          </span>
        </div>

        <div class="auto-paint-camera-btns">
          <button type="button" class="btn btn-sm" title="拡大" aria-label="マップを拡大" onClick={onZoomIn}>
            ＋
          </button>
          <button type="button" class="btn btn-sm" title="縮小" aria-label="マップを縮小" onClick={onZoomOut}>
            －
          </button>
          <button
            type="button"
            class="btn btn-sm"
            aria-expanded={!collapsed}
            onClick={() => setCollapsed((prev) => !prev)}
          >
            {collapsed ? '▲ ツール' : '▼ 畳む'}
          </button>
        </div>
      </div>

      {collapsed ? (
        <div class="toolbar-collapsed-actions">
          <div class="toolbar-collapsed-tools" role="group" aria-label="選択ツール">
            <button
              type="button"
              class={`btn btn-sm ${tool === 'cell' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'cell'}
              disabled={busy}
              onClick={() => onChangeTool('cell')}
            >
              マス
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'rect' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'rect'}
              disabled={busy}
              onClick={() => onChangeTool('rect')}
            >
              矩形
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'erase' ? 'btn-danger' : ''}`}
              aria-pressed={tool === 'erase'}
              disabled={busy}
              onClick={() => onChangeTool('erase')}
            >
              解除
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'pan' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'pan'}
              disabled={busy}
              onClick={() => onChangeTool('pan')}
            >
              移動
            </button>
          </div>
          <div class="toolbar-collapsed-primary">
            <button type="button" class="btn btn-sm" disabled={busy} onClick={onBackToFaction}>
              戻る
            </button>
            <button
              type="button"
              class="btn btn-sm btn-danger"
              disabled={!canPreview}
              onClick={onPreviewClick}
            >
              見積もり確認
            </button>
          </div>
        </div>
      ) : (
        <>
          <div class="auto-paint-meta-row">
            <span style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
              自勢力の占領地（非中核マス）のみ選択できます。中核・完全包囲中は放棄対象外です。
            </span>
            <span style={{ fontSize: '11px', color: 'var(--text-muted)', marginLeft: 'auto' }}>
              {toolGuide}
            </span>
          </div>

          {spansExceeded && (
            <div class="cession-inline-alert">
              ※ 選択形状が複雑すぎます（分割数 {spanCount} / 上限 {MAX_CESSION_SPANS}）。矩形選択などでまとまった形に整理してください。
            </div>
          )}

          <div class="auto-paint-editor-tools">
            <div style={{ display: 'flex', gap: '5px', flexWrap: 'wrap', alignItems: 'center' }}>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'cell' ? 'btn-primary' : ''}`}
                disabled={busy}
                onClick={() => onChangeTool('cell')}
              >
                マス選択
              </button>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'rect' ? 'btn-primary' : ''}`}
                disabled={busy}
                onClick={() => onChangeTool('rect')}
              >
                矩形選択
              </button>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'erase' ? 'btn-danger' : ''}`}
                disabled={busy}
                onClick={() => onChangeTool('erase')}
              >
                解除
              </button>
              <button
                type="button"
                class={`btn btn-sm ${tool === 'pan' ? 'btn-primary' : ''}`}
                disabled={busy}
                onClick={() => onChangeTool('pan')}
              >
                移動
              </button>
            </div>

            <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', alignItems: 'center' }}>
              <button
                type="button"
                class="btn btn-sm"
                disabled={busy || selectedCount === 0}
                onClick={onClear}
              >
                クリア
              </button>
              <button type="button" class="btn btn-sm" disabled={busy} onClick={onBackToFaction}>
                勢力画面へ戻る
              </button>
              <button type="button" class="btn btn-sm btn-exit" disabled={busy} onClick={onExit}>
                終了
              </button>
              <button
                type="button"
                class="btn btn-sm btn-danger"
                disabled={!canPreview}
                onClick={onPreviewClick}
              >
                見積もりを確認...
              </button>
            </div>
          </div>
        </>
      )}
    </aside>
  );
}

export interface AbandonConfirmModalProps {
  preview: AbandonPreviewSummary;
  previewChangedNotice?: string | null;
  pointUnit?: string;
  settlementIntervalTicks?: number;
  busy: boolean;
  onCancel: () => void;
  onRePreview: () => void;
  onConfirm: () => void;
}

/** 占領地一括放棄の見積もり・孤立警告・確定確認モーダル */
export function AbandonConfirmModal({
  preview,
  previewChangedNotice,
  pointUnit = DEFAULT_POINT_UNIT,
  settlementIntervalTicks = DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  busy,
  onCancel,
  onRePreview,
  onConfirm,
}: AbandonConfirmModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);

  const canConfirm = !busy && preview.abandonable_count > 0;
  const deltaColor =
    preview.upkeep_delta < 0
      ? '#86efac'
      : preview.upkeep_delta > 0
        ? '#fca5a5'
        : undefined;

  return (
    <div
      class="modal-overlay"
      onClick={(e) => {
        if (e.target === e.currentTarget && !busy) onCancel();
      }}
    >
      <div
        class="modal-card"
        ref={cardRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="abandon-confirm-title"
        style={{ maxWidth: '480px', width: '92vw' }}
      >
        <div class="modal-header">
          <h2 id="abandon-confirm-title">占領地の放棄確認</h2>
          <button type="button" class="btn btn-sm btn-exit" disabled={busy} onClick={onCancel}>
            ×
          </button>
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: '10px', fontSize: '13px' }}>
          {previewChangedNotice && (
            <div
              role="alert"
              style={{
                padding: '8px 10px',
                borderRadius: '8px',
                background: 'rgba(245, 158, 11, 0.18)',
                border: '1px solid rgba(251, 191, 36, 0.55)',
                color: '#fde68a',
                lineHeight: 1.5,
              }}
            >
              {previewChangedNotice}
            </div>
          )}

          <div
            style={{
              padding: '10px 12px',
              borderRadius: '8px',
              background: 'rgba(15, 23, 42, 0.6)',
              border: '1px solid var(--border-glass)',
              display: 'flex',
              flexDirection: 'column',
              gap: '6px',
            }}
          >
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: '8px' }}>
              <span>放棄対象マス数</span>
              <strong>{preview.abandonable_count.toLocaleString()} マス</strong>
            </div>
            {preview.skipped_core_count > 0 && (
              <div style={{ display: 'flex', justifyContent: 'space-between', gap: '8px', color: 'var(--text-muted)' }}>
                <span>除外（中核マス）</span>
                <span>{preview.skipped_core_count.toLocaleString()} マス</span>
              </div>
            )}
            {preview.skipped_encircled_count > 0 && (
              <div style={{ display: 'flex', justifyContent: 'space-between', gap: '8px', color: '#fca5a5' }}>
                <span>除外（完全包囲中・放棄不可）</span>
                <span>{preview.skipped_encircled_count.toLocaleString()} マス</span>
              </div>
            )}
            {preview.skipped_other_count > 0 && (
              <div style={{ display: 'flex', justifyContent: 'space-between', gap: '8px', color: 'var(--text-muted)' }}>
                <span>除外（その他）</span>
                <span>{preview.skipped_other_count.toLocaleString()} マス</span>
              </div>
            )}
            <div
              style={{
                borderTop: '1px solid var(--border-glass)',
                paddingTop: '6px',
                display: 'flex',
                justifyContent: 'space-between',
                gap: '8px',
                flexWrap: 'wrap',
              }}
            >
              <span>維持費（{settlementIntervalTicks}Tごと）</span>
              <strong
                title={`${preview.current_upkeep.toLocaleString()} → ${preview.after_upkeep.toLocaleString()} ${pointUnit}`}
              >
                {formatPointsShort(preview.current_upkeep)}
                {pointUnit} → {formatPointsShort(preview.after_upkeep)}
                {pointUnit}{' '}
                <span style={deltaColor ? { color: deltaColor } : undefined}>
                  ({formatPointsSigned(preview.upkeep_delta)}
                  {pointUnit})
                </span>
              </strong>
            </div>
          </div>

          {preview.warning_isolation && (
            <div
              role="alert"
              style={{
                padding: '10px 12px',
                borderRadius: '8px',
                background: 'rgba(185, 28, 28, 0.25)',
                border: '1px solid rgba(248, 113, 113, 0.6)',
                color: '#fecaca',
                lineHeight: 1.5,
              }}
            >
              <strong>警告:</strong> この放棄により残る自領{' '}
              <strong>{preview.newly_isolated_count.toLocaleString()} マス</strong> の補給が途絶えます（孤立・維持費増加の可能性）。確認のうえ実行してください。
            </div>
          )}

          {preview.abandonable_count === 0 && (
            <div style={{ fontSize: '12px', color: '#fcd34d' }}>
              放棄できる占領地がありません（中核や完全包囲中のマスは放棄できません）。
            </div>
          )}

          <div style={{ fontSize: '12px', color: 'var(--text-muted)', lineHeight: 1.5 }}>
            放棄したマスは空き地に戻ります。旧中核履歴が残っている場合は元の有効期限まで維持されます。
          </div>

          <div style={{ display: 'flex', justifyContent: 'flex-end', gap: '8px', flexWrap: 'wrap', marginTop: '4px' }}>
            <button type="button" class="btn btn-sm" disabled={busy} onClick={onCancel}>
              キャンセル
            </button>
            <button type="button" class="btn btn-sm" disabled={busy} onClick={onRePreview}>
              再見積もり
            </button>
            <button
              type="button"
              class="btn btn-sm btn-danger"
              disabled={!canConfirm}
              onClick={onConfirm}
            >
              {busy ? '処理中...' : '放棄を実行する'}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
