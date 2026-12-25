import { useLiveVersion, type SubscribeLive } from './hooks/useLiveSignal';
import { useEffect, useState, useMemo } from 'preact/hooks';
import { useCompactViewport } from './useCompactViewport';
import {
  AutoPaintCaptureColorMode,
  AutoPaintCaptureMergeMode,
  AutoPaintCaptureSelectMode,
  AutoPaintEditTool,
  AutoPaintTargetsSummary,
  calcAutoPaintRectArea,
  formatAutoPaintApSummary,
  MAX_AUTO_PAINT_CELLS,
  MAX_AUTO_PAINT_RECTS,
  MAX_AUTO_PAINT_TOTAL_CELLS,
} from '../shared/autoPaint';
import {
  AutoPaintDraft,
  FactionSummary,
  HoverInfo,
  PALETTE_HEX,
} from '../shared/protocol';
import { ColorPaletteGrid } from './ColorPaletteGrid';

interface AutoPaintEditorBarProps {
  draft: AutoPaintDraft;
  getSummary: () => AutoPaintTargetsSummary;
  subscribeSummary: SubscribeLive;
  tool: AutoPaintEditTool;
  spacePanning: boolean;
  brushColor: number | null;
  captureColorMode: AutoPaintCaptureColorMode;
  captureMergeMode: AutoPaintCaptureMergeMode;
  captureSelectMode: AutoPaintCaptureSelectMode;
  recentColors: number[];
  myFaction: FactionSummary | null;
  factionMap: Map<number, FactionSummary>;
  maxLayers: number;
  canRecolor: boolean;
  saving: boolean;
  hasUnsavedChanges: boolean;
  canUndo: boolean;
  canRedo: boolean;
  selectedRectIndex: number | null;
  subscribeInspect: (cb: () => void) => () => void;
  getActiveInfo: () => HoverInfo | null;
  onToggleEnabled: () => void;
  onChangeTool: (tool: AutoPaintEditTool) => void;
  onToggleEyedropper: () => void;
  onChangeBrushColor: (colorId: number | null) => void;
  onChangeCaptureColorMode: (mode: AutoPaintCaptureColorMode) => void;
  onChangeCaptureMergeMode: (mode: AutoPaintCaptureMergeMode) => void;
  onChangeCaptureSelectMode: (mode: AutoPaintCaptureSelectMode) => void;
  onUndo: () => void;
  onRedo: () => void;
  onClear: () => void;
  onDiscard: () => void;
  onBackToModal: () => void;
  onSave: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
  onUpdateSelectedRectColor: (colorId: number | null) => void;
  onMoveSelectedRectOrder: (delta: -1 | 1) => void;
  onDeleteSelectedRect: () => void;
  onDeselectRect: () => void;
}

/** ホバー中の盤面セル情報を単独購読して1行表示する */
function EditorHoverReadout({
  subscribeInspect,
  getActiveInfo,
  factionMap,
  maxLayers,
}: {
  subscribeInspect: (cb: () => void) => () => void;
  getActiveInfo: () => HoverInfo | null;
  factionMap: Map<number, FactionSummary>;
  maxLayers: number;
}) {
  const [, setTick] = useState(0);
  useEffect(() => subscribeInspect(() => setTick((t) => t + 1)), [subscribeInspect]);
  const info = getActiveInfo();
  if (!info) {
    return (
      <span class="auto-paint-hover-readout muted">
        座標 (--, --)
      </span>
    );
  }
  const ownerName =
    info.terrain !== 1
      ? '海域'
      : info.factionId > 0
        ? factionMap.get(info.factionId)?.name ?? `勢力#${info.factionId}`
        : '空き地';
  return (
    <span class="auto-paint-hover-readout">
      ({info.x}, {info.y}) {info.terrain === 1 ? '陸' : '海'} · {ownerName}
      {info.terrain === 1 && info.factionId > 0 ? ` (${info.layers}/${maxLayers}層)` : ''}
    </span>
  );
}

const AUTO_PAINT_TOOL_LABELS: Record<AutoPaintEditTool, string> = {
  rect: '矩形',
  cell: 'マス',
  capture: 'キャプチャ',
  eyedropper: 'スポイト',
  erase: '削除',
  pan: '移動',
};

/** マップ上での自動塗り範囲・マス選択用ツールバー */
export function AutoPaintEditorBar({
  draft,
  getSummary,
  subscribeSummary,
  tool,
  spacePanning,
  brushColor,
  captureColorMode,
  captureMergeMode,
  captureSelectMode,
  recentColors,
  myFaction,
  factionMap,
  maxLayers,
  canRecolor,
  saving,
  hasUnsavedChanges,
  canUndo,
  canRedo,
  selectedRectIndex,
  subscribeInspect,
  getActiveInfo,
  onToggleEnabled,
  onChangeTool,
  onToggleEyedropper,
  onChangeBrushColor,
  onChangeCaptureColorMode,
  onChangeCaptureMergeMode,
  onChangeCaptureSelectMode,
  onUndo,
  onRedo,
  onClear,
  onDiscard,
  onBackToModal,
  onSave,
  onZoomIn,
  onZoomOut,
  onUpdateSelectedRectColor,
  onMoveSelectedRectOrder,
  onDeleteSelectedRect,
  onDeselectRect,
}: AutoPaintEditorBarProps) {
  const version = useLiveVersion(subscribeSummary);
  const summary = useMemo(getSummary, [getSummary, version]);
  const [paletteTarget, setPaletteTarget] = useState<'brush' | 'selectedRect' | null>(null);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const { isMobile, isTouchUi } = useCompactViewport();
  const [collapsed, setCollapsed] = useState<boolean>(isMobile);

  useEffect(() => {
    setCollapsed(isMobile);
  }, [isMobile]);

  useEffect(() => {
    if (paletteTarget !== null || selectedRectIndex !== null) {
      setCollapsed(false);
    }
  }, [paletteTarget, selectedRectIndex]);

  useEffect(() => {
    if (!confirmDiscard) return;
    const id = window.setTimeout(() => setConfirmDiscard(false), 3000);
    return () => window.clearTimeout(id);
  }, [confirmDiscard]);

  useEffect(() => {
    if (!hasUnsavedChanges || collapsed) {
      setConfirmDiscard(false);
    }
  }, [hasUnsavedChanges, collapsed]);

  useEffect(() => {
    if (selectedRectIndex === null && paletteTarget === 'selectedRect') {
      setPaletteTarget(null);
    }
  }, [selectedRectIndex, paletteTarget]);

  useEffect(() => {
    if (tool === 'capture' && paletteTarget === 'brush') {
      setPaletteTarget(null);
    }
  }, [tool, paletteTarget]);

  useEffect(() => {
    if (saving) {
      setPaletteTarget(null);
    }
  }, [saving]);

  const selectedRect =
    selectedRectIndex !== null &&
    selectedRectIndex >= 0 &&
    selectedRectIndex < draft.targets.rects.length
      ? draft.targets.rects[selectedRectIndex]
      : null;

  const layerLabel =
    draft.target_layers === 0
      ? `上限${maxLayers}層`
      : draft.target_layers === 1
        ? '1層'
        : `${draft.target_layers}層`;

  const areaColor =
    summary.rectAreaTotal > MAX_AUTO_PAINT_TOTAL_CELLS
      ? '#fca5a5'
      : summary.rectAreaTotal >= 40_000
        ? '#fde047'
        : 'inherit';

  const toolGuide = !isTouchUi && spacePanning
    ? 'スペース押下中: ドラッグでマップ移動'
    : tool === 'rect'
      ? isTouchUi
        ? 'ドラッグで矩形追加 · タップで矩形選択/四隅でリサイズ'
        : 'ドラッグで矩形追加 · 単クリックで矩形選択/四隅でリサイズ · 右クリックで削除'
      : tool === 'capture'
        ? captureSelectMode === 'cluster'
          ? isTouchUi
            ? '自領土をタップで陸続きの塊を取り込み · ドラッグで移動'
            : '自領土をクリックで陸続きの塊を取り込み · ドラッグで移動 · Alt/右クリックで削除'
          : isTouchUi
            ? 'ドラッグで範囲内の自領土を取り込み（重ね塗り数は対象外）'
            : 'ドラッグで範囲内の自領土を取り込み（重ね塗り数は対象外） · Alt/右クリックで削除'
        : tool === 'cell'
          ? isTouchUi
            ? 'タップ・なぞりでマス指定/同色解除'
            : 'クリック・なぞりでマス指定/同色解除 · Shift+ドラッグで矩形 · Altで削除'
          : tool === 'eyedropper'
            ? isTouchUi
              ? '指定済みマス・範囲または盤面の領土色をタップして取得'
              : '指定済みマス・範囲または盤面の領土色をクリックして取得'
            : tool === 'erase'
              ? isTouchUi
                ? 'タップ・なぞりで触れた個別マスまたは最前面の矩形を削除'
                : 'クリック・なぞりで触れた個別マスまたは最前面の矩形を削除'
              : 'ドラッグでマップ移動（編集はしません）';

  const hasTargets = draft.targets.rects.length > 0 || draft.targets.cells.length > 0;
  const hasCustomColorTargets =
    draft.targets.rects.some((r) => typeof r.color_id === 'number') ||
    draft.targets.cells.some((c) => typeof c.color_id === 'number');
  const activePaletteColor =
    paletteTarget === 'selectedRect' && selectedRect
      ? typeof selectedRect.color_id === 'number'
        ? selectedRect.color_id
        : null
      : brushColor;

  const exitButtonTitle = isTouchUi
    ? '範囲選択を終了して自動塗り設定へ戻ります（編集内容は下書きとして保持）'
    : '範囲選択を終了して自動塗り設定へ戻ります（編集内容は下書きとして保持 / Esc）';

  return (
    <aside
      class={`auto-paint-editor-bar ${collapsed ? 'toolbar-collapsed' : ''}`}
      aria-label="自動塗り範囲選択ツールバー"
    >
      {/* 1. ヘッダー行: 状態・ON/OFF・件数/面積・折りたたみ・カメラ操作 */}
      <div class="auto-paint-editor-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
          <span class="debug-badge">
            自動塗り範囲を選択中 · {AUTO_PAINT_TOOL_LABELS[tool]}
          </span>
          <button
            type="button"
            class={`btn btn-sm ${draft.enabled ? 'auto-paint-status-on' : 'auto-paint-status-off'}`}
            disabled={saving}
            title={
              draft.enabled
                ? `自動塗りは ON です。${isTouchUi ? 'タップ' : 'クリック'}で OFF に切り替えます`
                : `現在 OFF です（このまま保存しても稼働しません）。${isTouchUi ? 'タップ' : 'クリック'}で ON にします`
            }
            onClick={onToggleEnabled}
          >
            {draft.enabled ? '自動塗り: ON' : '自動塗り: OFF'}
          </button>
          <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
            {formatAutoPaintApSummary(draft.ap_mode, draft.pct, draft.reserve_ap)} · {layerLabel}
          </span>
          <span style={{ fontSize: '11.5px', fontWeight: 700, fontVariantNumeric: 'tabular-nums' }}>
            矩形 {draft.targets.rects.length}/{MAX_AUTO_PAINT_RECTS} ·{' '}
            <span style={{ color: areaColor }}>
              面積 {summary.rectAreaTotal.toLocaleString()}/{MAX_AUTO_PAINT_TOTAL_CELLS.toLocaleString()}
            </span>{' '}
            · マス {draft.targets.cells.length}/{MAX_AUTO_PAINT_CELLS}
          </span>
        </div>

        <div class="auto-paint-camera-btns">
          <button
            type="button"
            class="btn btn-sm"
            title={isTouchUi ? '拡大' : '拡大 (+)'}
            aria-label="マップを拡大"
            onClick={onZoomIn}
          >
            ＋
          </button>
          <button
            type="button"
            class="btn btn-sm"
            title={isTouchUi ? '縮小' : '縮小 (-)'}
            aria-label="マップを縮小"
            onClick={onZoomOut}
          >
            －
          </button>
          <button
            type="button"
            class="btn btn-sm"
            aria-expanded={!collapsed}
            title={collapsed ? 'ツール一覧を展開します' : 'ツールバーを折りたたんでマップを広く表示します'}
            onClick={() => setCollapsed((prev) => !prev)}
          >
            {collapsed ? '▲ ツール' : '▼ 畳む'}
          </button>
        </div>
      </div>

      {collapsed ? (
        <div class="toolbar-collapsed-actions">
          <div class="toolbar-collapsed-tools" role="group" aria-label="編集ツール">
            <button
              type="button"
              class={`btn btn-sm ${tool === 'cell' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'cell'}
              disabled={saving}
              onClick={() => onChangeTool('cell')}
            >
              マス
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'rect' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'rect'}
              disabled={saving}
              onClick={() => onChangeTool('rect')}
            >
              矩形
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'erase' ? 'btn-danger' : ''}`}
              aria-pressed={tool === 'erase'}
              disabled={saving}
              onClick={() => onChangeTool('erase')}
            >
              削除
            </button>
            <button
              type="button"
              class={`btn btn-sm ${tool === 'pan' ? 'btn-primary' : ''}`}
              aria-pressed={tool === 'pan'}
              disabled={saving}
              onClick={() => onChangeTool('pan')}
            >
              移動
            </button>
          </div>
          <div class="toolbar-collapsed-primary">
            <button
              type="button"
              class="btn btn-sm btn-exit"
              disabled={saving}
              title={exitButtonTitle}
              onClick={onBackToModal}
            >
              終了
            </button>
            <button
              type="button"
              class="btn btn-sm btn-primary"
              disabled={saving}
              onClick={onSave}
            >
              {saving ? '保存中...' : draft.enabled ? 'ONで保存' : 'OFFのまま保存'}
            </button>
          </div>
        </div>
      ) : (
        <>

      {/* 2. ホバー座標・集計チップ・操作ガイド */}
      <div class="auto-paint-meta-row">
        <EditorHoverReadout
          subscribeInspect={subscribeInspect}
          getActiveInfo={getActiveInfo}
          factionMap={factionMap}
          maxLayers={maxLayers}
        />
        {hasTargets && (
          <div class="multi-select-chips">
            <span class="multi-select-chip chip-claim">陸地 {summary.landCells.toLocaleString()}</span>
            {summary.actionableExpand > 0 && (
              <span
                class="multi-select-chip chip-capture"
                title="空き地および交戦中の敵地を含む候補数です。補給・隣接・海路・支援による到達可否は未判定です"
              >
                拡張・奪取候補（到達可否は未判定） {summary.actionableExpand.toLocaleString()}
              </span>
            )}
            {summary.actionableReinforce > 0 && (
              <span class="multi-select-chip chip-reinforce">
                重ね塗り候補（補給条件未確認） {summary.actionableReinforce.toLocaleString()}
              </span>
            )}
            {summary.actionableRecolor > 0 && (
              <span class="multi-select-chip chip-recolor">
                色変更 {summary.actionableRecolor.toLocaleString()}
              </span>
            )}
            {summary.alreadyDoneCells > 0 &&
              summary.actionableExpand === 0 &&
              summary.actionableReinforce === 0 &&
              summary.actionableRecolor === 0 && (
                <span class="multi-select-chip chip-reinforce">
                  完了済み {summary.alreadyDoneCells.toLocaleString()}（AP温存）
                </span>
              )}
            {summary.seaCells + summary.nonWarEnemyCells > 0 && (
              <span
                class="multi-select-chip chip-skip"
                title={`海域 ${summary.seaCells} / 非戦争敵領土 ${summary.nonWarEnemyCells}`}
              >
                海域・対象外{' '}
                {(summary.seaCells + summary.nonWarEnemyCells).toLocaleString()}
              </span>
            )}
          </div>
        )}
        <span style={{ fontSize: '11px', color: 'var(--text-muted)', marginLeft: 'auto' }}>
          {toolGuide}
        </span>
      </div>

      {/* 3. 選択中矩形の操作行 */}
      {selectedRect && selectedRectIndex !== null && (() => {
        const x1 = Math.min(selectedRect.x1, selectedRect.x2);
        const x2 = Math.max(selectedRect.x1, selectedRect.x2);
        const y1 = Math.min(selectedRect.y1, selectedRect.y2);
        const y2 = Math.max(selectedRect.y1, selectedRect.y2);
        const w = x2 - x1 + 1;
        const h = y2 - y1 + 1;
        const hasColor = typeof selectedRect.color_id === 'number';
        return (
          <div class="auto-paint-selected-rect-row">
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: '6px', fontWeight: 700 }}>
              <span
                class="color-dot"
                style={{
                  background: hasColor
                    ? PALETTE_HEX[selectedRect.color_id!]
                    : myFaction
                      ? PALETTE_HEX[myFaction.color_id]
                      : '#94a3b8',
                  opacity: hasColor ? 1 : 0.65,
                  marginRight: 0,
                }}
              />
              <span>
                選択中 矩形 #{selectedRectIndex + 1} ({x1},{y1})〜({x2},{y2}) [{w}×{h} ={' '}
                {calcAutoPaintRectArea(selectedRect).toLocaleString()}マス]
              </span>
            </span>
            <div style={{ display: 'flex', gap: '4px', flexWrap: 'wrap', alignItems: 'center' }}>
              <button
                type="button"
                class="btn btn-sm"
                disabled={saving}
                title="現在のブラシ色を選択中の矩形へ適用します"
                onClick={() => onUpdateSelectedRectColor(brushColor)}
              >
                ブラシ色反映
              </button>
              <button
                type="button"
                class={`btn btn-sm ${paletteTarget === 'selectedRect' ? 'btn-primary' : ''}`}
                disabled={saving}
                aria-expanded={paletteTarget === 'selectedRect'}
                onClick={() =>
                  setPaletteTarget((prev) => (prev === 'selectedRect' ? null : 'selectedRect'))
                }
              >
                {hasColor ? `色 #${selectedRect.color_id}` : '勢力色'}{' '}
                {paletteTarget === 'selectedRect' ? '▴' : '▾'}
              </button>
              <button
                type="button"
                class="btn btn-sm"
                disabled={saving || selectedRectIndex <= 0}
                title="1つ背面（下層）へ移動"
                onClick={() => onMoveSelectedRectOrder(-1)}
              >
                背面へ
              </button>
              <button
                type="button"
                class="btn btn-sm"
                disabled={saving || selectedRectIndex >= draft.targets.rects.length - 1}
                title="1つ前面（優先）へ移動"
                onClick={() => onMoveSelectedRectOrder(1)}
              >
                前面へ
              </button>
              <button
                type="button"
                class="btn btn-sm btn-danger"
                disabled={saving}
                onClick={onDeleteSelectedRect}
              >
                削除
              </button>
              <button
                type="button"
                class="btn btn-sm"
                disabled={saving}
                onClick={onDeselectRect}
              >
                解除
              </button>
            </div>
          </div>
        );
      })()}

      {/* 4. ブラシ色行 / キャプチャ設定行 */}
      {tool === 'capture' ? (
        <div class="auto-paint-brush-row" style={{ flexWrap: 'wrap', gap: '6px' }}>
          <span style={{ fontSize: '11.5px', color: 'var(--text-muted)', flexShrink: 0 }}>
            取り込み:
          </span>
          <div style={{ display: 'inline-flex', gap: '4px', alignItems: 'center' }}>
            <button
              type="button"
              class={`btn btn-sm ${captureSelectMode === 'rect' ? 'btn-primary' : ''}`}
              disabled={saving}
              title="ドラッグした矩形内の自領土を取り込みます"
              onClick={() => onChangeCaptureSelectMode('rect')}
            >
              矩形ドラッグ
            </button>
            <button
              type="button"
              class={`btn btn-sm ${captureSelectMode === 'cluster' ? 'btn-primary' : ''}`}
              disabled={saving}
              title={
                isTouchUi
                  ? 'タップした位置から陸続きの自領土塊を一括取り込みます'
                  : 'クリックした位置から陸続きの自領土塊を一括取り込みます'
              }
              onClick={() => onChangeCaptureSelectMode('cluster')}
            >
              {isTouchUi ? '塊タップ' : '塊クリック'}
            </button>
          </div>
          <span class="multi-select-tool-sep" aria-hidden="true" />
          <div style={{ display: 'inline-flex', gap: '4px', alignItems: 'center' }}>
            <button
              type="button"
              class={`btn btn-sm ${captureColorMode === 'colors' ? 'btn-primary' : ''}`}
              disabled={saving}
              title="自領土の範囲と現在の色状態（重ね塗り数は除く）を取り込みます"
              onClick={() => onChangeCaptureColorMode('colors')}
            >
              現在色を含める
            </button>
            <button
              type="button"
              class={`btn btn-sm ${captureColorMode === 'faction' ? 'btn-primary' : ''}`}
              disabled={saving}
              title="色を固定せず勢力色指定として範囲のみを取り込みます"
              onClick={() => onChangeCaptureColorMode('faction')}
            >
              範囲のみ(勢力色)
            </button>
          </div>
          <span class="multi-select-tool-sep" aria-hidden="true" />
          {captureSelectMode === 'rect' ? (
            <div style={{ display: 'inline-flex', gap: '4px', alignItems: 'center' }}>
              <button
                type="button"
                class={`btn btn-sm ${captureMergeMode === 'merge' ? 'btn-primary' : ''}`}
                disabled={saving}
                title="既存ターゲットを保持したまま取り込んだ範囲を追加・上書きします"
                onClick={() => onChangeCaptureMergeMode('merge')}
              >
                追加・上書き
              </button>
              <button
                type="button"
                class={`btn btn-sm ${captureMergeMode === 'replace' ? 'btn-primary' : ''}`}
                disabled={saving}
                title="選択枠内に完全に収まる古い矩形と個別マスを取り除き、取り込んだ自領土で置き換えます（枠をまたぐ大きい矩形は残ります）"
                onClick={() => onChangeCaptureMergeMode('replace')}
              >
                範囲内を置換
              </button>
            </div>
          ) : (
            <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
              ※塊クリックは追加・上書きで反映
            </span>
          )}
          {!canRecolor && (captureColorMode === 'colors' || hasCustomColorTargets) && (
            <span style={{ fontSize: '11px', color: '#fcd34d' }}>
              ※色変更権限なしのため実行時は勢力色になります
            </span>
          )}
        </div>
      ) : (
        <div class="auto-paint-brush-row">
          <span style={{ fontSize: '11.5px', color: 'var(--text-muted)', flexShrink: 0 }}>
            ブラシ色:
          </span>
          <button
            type="button"
            class={`btn btn-sm ${paletteTarget === 'brush' ? 'btn-primary' : ''}`}
            disabled={saving}
            aria-expanded={paletteTarget === 'brush'}
            onClick={() => setPaletteTarget((prev) => (prev === 'brush' ? null : 'brush'))}
          >
            <span
              class="color-dot"
              style={{
                background:
                  brushColor !== null
                    ? PALETTE_HEX[brushColor]
                    : myFaction
                      ? PALETTE_HEX[myFaction.color_id]
                      : '#94a3b8',
              }}
            />
            {brushColor !== null ? `色 #${brushColor}` : '勢力色'}{' '}
            {paletteTarget === 'brush' ? '▴' : '▾'}
          </button>
          <div class="auto-paint-recent-scroll">
            {recentColors.map((cid) => (
              <button
                key={cid}
                type="button"
                class={`recent-swatch ${brushColor === cid ? 'selected' : ''}`}
                style={{ background: PALETTE_HEX[cid] }}
                disabled={saving}
                title={`最近使った色 #${cid}`}
                aria-label={`ブラシ色 #${cid}`}
                onClick={() => {
                  onChangeBrushColor(cid);
                  if (paletteTarget === 'brush') setPaletteTarget(null);
                }}
              />
            ))}
          </div>
          {!canRecolor && (brushColor !== null || hasCustomColorTargets) && (
            <span style={{ fontSize: '11px', color: '#fcd34d' }}>
              ※色変更権限なしのため実行時は勢力色になります
            </span>
          )}
        </div>
      )}

      {/* パレットポップオーバー（ブラシ色・選択矩形色共用） */}
      {paletteTarget !== null && (
        <div class="auto-paint-palette-popover">
          <div class="palette-popover-header">
            <span>
              {paletteTarget === 'selectedRect'
                ? `矩形 #${(selectedRectIndex ?? 0) + 1} の色を選択`
                : 'ブラシ色を選択'}
            </span>
            <div style={{ display: 'flex', gap: '4px', alignItems: 'center' }}>
              <button
                type="button"
                class={`btn btn-sm ${activePaletteColor === null ? 'btn-primary' : ''}`}
                style={{ padding: '1px 6px', fontSize: '11px' }}
                disabled={saving}
                onClick={() => {
                  if (paletteTarget === 'selectedRect') {
                    onUpdateSelectedRectColor(null);
                  } else {
                    onChangeBrushColor(null);
                  }
                  setPaletteTarget(null);
                }}
              >
                {myFaction && (
                  <span
                    class="color-dot"
                    style={{ background: PALETTE_HEX[myFaction.color_id] }}
                  />
                )}
                勢力色
              </button>
              {paletteTarget === 'brush' && (
                <button
                  type="button"
                  class={`btn btn-sm ${tool === 'eyedropper' ? 'btn-primary' : ''}`}
                  style={{ padding: '1px 6px', fontSize: '11px' }}
                  disabled={saving}
                  title={
                    isTouchUi
                      ? 'マップ上のマスや範囲から色を拾います'
                      : 'マップ上のマスや範囲から色を拾います (I)'
                  }
                  onClick={() => {
                    onToggleEyedropper();
                    setPaletteTarget(null);
                  }}
                >
                  スポイト{!isTouchUi && <span class="desktop-only-inline"> (I)</span>}
                </button>
              )}
              <button
                type="button"
                class="btn btn-sm"
                style={{ padding: '1px 6px', fontSize: '11px' }}
                onClick={() => setPaletteTarget(null)}
              >
                閉じる
              </button>
            </div>
          </div>
          <ColorPaletteGrid
            selectedColorId={activePaletteColor}
            disabled={saving}
            onSelect={(idx) => {
              if (paletteTarget === 'selectedRect') {
                onUpdateSelectedRectColor(idx);
              } else {
                onChangeBrushColor(idx);
              }
              setPaletteTarget(null);
            }}
          />
        </div>
      )}

      {/* 5. ツール行・Undo/Redo・保存/破棄 */}
      <div class="auto-paint-editor-tools">
        <div style={{ display: 'flex', gap: '5px', flexWrap: 'wrap', alignItems: 'center' }}>
          <button
            type="button"
            class={`btn btn-sm ${tool === 'cell' ? 'btn-primary' : ''}`}
            disabled={saving}
            title={isTouchUi ? '個別マスを選択・描画します' : '個別マスを選択・描画します (C)'}
            onClick={() => onChangeTool('cell')}
          >
            マス選択{!isTouchUi && <span class="desktop-only-inline"> (C)</span>}
          </button>
          <button
            type="button"
            class={`btn btn-sm ${tool === 'rect' ? 'btn-primary' : ''}`}
            disabled={saving}
            title={
              isTouchUi
                ? 'ドラッグで矩形範囲を追加・タップで既存矩形を選択します'
                : 'ドラッグで矩形範囲を追加・単クリックで既存矩形を選択します (R)'
            }
            onClick={() => onChangeTool('rect')}
          >
            矩形選択{!isTouchUi && <span class="desktop-only-inline"> (R)</span>}
          </button>
          <button
            type="button"
            class={`btn btn-sm ${tool === 'capture' ? 'btn-primary' : ''}`}
            disabled={saving}
            title={
              isTouchUi
                ? 'ドラッグした範囲内の自領土と現在の色を取り込みます（重ね塗り数は含みません）'
                : 'ドラッグした範囲内の自領土と現在の色を取り込みます（重ね塗り数は含みません） (S)'
            }
            onClick={() => onChangeTool('capture')}
          >
            キャプチャ{!isTouchUi && <span class="desktop-only-inline"> (S)</span>}
          </button>
          <button
            type="button"
            class={`btn btn-sm ${tool === 'erase' ? 'btn-danger' : ''}`}
            disabled={saving}
            title={
              isTouchUi
                ? '触れた個別マスや矩形を削除します'
                : '触れた個別マスや矩形を削除します (E)'
            }
            onClick={() => onChangeTool('erase')}
          >
            解除・削除{!isTouchUi && <span class="desktop-only-inline"> (E)</span>}
          </button>
          <button
            type="button"
            class={`btn btn-sm ${tool === 'pan' ? 'btn-primary' : ''}`}
            disabled={saving}
            title={
              isTouchUi
                ? 'ドラッグでマップ移動'
                : 'ドラッグでマップ移動 (V / Space長押し / 中ボタン)'
            }
            onClick={() => onChangeTool('pan')}
          >
            移動{!isTouchUi && <span class="desktop-only-inline"> (V)</span>}
          </button>
          <span class="multi-select-tool-sep" aria-hidden="true" />
          <button
            type="button"
            class="btn btn-sm"
            disabled={saving || !canUndo}
            title={isTouchUi ? '1つ前の状態に戻す' : '1つ前の状態に戻す (Ctrl+Z)'}
            onClick={onUndo}
          >
            戻す
          </button>
          <button
            type="button"
            class="btn btn-sm"
            disabled={saving || !canRedo}
            title={isTouchUi ? '戻した操作をやり直す' : '戻した操作をやり直す (Ctrl+Y)'}
            onClick={onRedo}
          >
            やり直す
          </button>
          <button
            type="button"
            class="btn btn-sm ms-btn-clear"
            disabled={saving || !hasTargets}
            title="選択中の範囲・マスをすべてクリアします（戻すで復元可能）"
            onClick={() => {
              setConfirmDiscard(false);
              onClear();
            }}
          >
            クリア
          </button>
        </div>

        <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', alignItems: 'center' }}>
          {hasUnsavedChanges && (
            <button
              type="button"
              class={`btn btn-sm ${confirmDiscard ? 'btn-danger' : ''}`}
              disabled={saving}
              title="未保存の変更をすべて破棄して編集を終了します"
              onClick={() => {
                if (!confirmDiscard) {
                  setConfirmDiscard(true);
                  return;
                }
                setConfirmDiscard(false);
                onDiscard();
              }}
            >
              {confirmDiscard ? '本当に破棄？' : '変更を破棄'}
            </button>
          )}
          <button
            type="button"
            class="btn btn-sm btn-exit"
            disabled={saving}
            title={exitButtonTitle}
            onClick={onBackToModal}
          >
            終了
          </button>
          <button
            type="button"
            class="btn btn-sm btn-primary"
            disabled={saving}
            onClick={onSave}
          >
            {saving ? '保存中...' : draft.enabled ? 'ONで保存' : 'OFFのまま保存'}
          </button>
        </div>
      </div>
        </>
      )}
    </aside>
  );
}
