import { useLiveVersion, type SubscribeLive } from '../../hooks/useLiveSignal';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import {
  AutoPaintTargetsSummary,
  calcAutoPaintRectArea,
  calcAutoPaintRectsArea,
  cloneAutoPaintTargets,
  MAX_AUTO_PAINT_CELLS,
  MAX_AUTO_PAINT_RECTS,
  MAX_AUTO_PAINT_TOTAL_CELLS,
  reorderAutoPaintRect,
  upsertAutoPaintRect,
} from '../../../shared/autoPaint';
import {
  AutoPaintDraft,
  AutoPaintRect,
  AutoPaintTargets,
  PALETTE_HEX,
} from '../../../shared/protocol';
import { ColorPaletteGrid } from '../../ColorPaletteGrid';

const DEFAULT_VISIBLE_CELLS_LIMIT = 60;

export type ColorPickerTarget =
  | { kind: 'rect'; index: number }
  | { kind: 'newRect' }
  | { kind: 'cell'; x: number; y: number }
  | { kind: 'newCell' };

type CellColorFilter = 'all' | 'faction' | number;

const parseIntInput = (raw: string): number | '' => {
  if (raw === '') return '';
  const n = Number(raw);
  return Number.isFinite(n) ? Math.trunc(n) : '';
};

export interface AutoPaintTargetsSectionProps {
  autoPaintTargets: AutoPaintTargets;
  setAutoPaintTargets: (
    updater: AutoPaintTargets | ((prev: AutoPaintTargets) => AutoPaintTargets)
  ) => void;
  colorPickerTarget: ColorPickerTarget | null;
  setColorPickerTarget: (
    updater:
      | ColorPickerTarget
      | null
      | ((prev: ColorPickerTarget | null) => ColorPickerTarget | null)
  ) => void;
  currentDraft: AutoPaintDraft;
  autoPaintTargetLayers: number;
  factionColorId: number;
  canRecolor: boolean;
  boardWidth: number;
  boardHeight: number;
  recentColors: number[];
  busy: boolean;
  isPhaseLocked: boolean;
  subscribeSummary?: SubscribeLive;
  summarizeTargets?: (
    targets: AutoPaintTargets,
    targetLayers: number
  ) => AutoPaintTargetsSummary;
  onRecordRecentColor?: (colorId: number) => void;
  onStartMapSelectAutoPaint?: (
    draft: AutoPaintDraft,
    initialTool?: 'rect' | 'cell' | 'capture'
  ) => void;
  timelapseMode?: boolean;
  onFocusAutoPaintRect?: (rect: AutoPaintRect, index?: number) => void;
  onFocusAutoPaintCell?: (cell: { x: number; y: number }) => void;
  onSyncDraftIfDirty: () => void;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 自動塗りモーダル内の範囲モード管理セクション（マップ選択・共有パレット・矩形/個別マス管理） */
export function AutoPaintTargetsSection({
  autoPaintTargets,
  setAutoPaintTargets,
  colorPickerTarget,
  setColorPickerTarget,
  currentDraft,
  autoPaintTargetLayers,
  factionColorId,
  canRecolor,
  boardWidth,
  boardHeight,
  recentColors,
  busy,
  isPhaseLocked,
  subscribeSummary,
  summarizeTargets,
  onRecordRecentColor,
  onStartMapSelectAutoPaint,
  timelapseMode = false,
  onFocusAutoPaintRect,
  onFocusAutoPaintCell,
  onSyncDraftIfDirty,
  onToast,
}: AutoPaintTargetsSectionProps) {
  const [rectX1, setRectX1] = useState<number | ''>('');
  const [rectY1, setRectY1] = useState<number | ''>('');
  const [rectX2, setRectX2] = useState<number | ''>('');
  const [rectY2, setRectY2] = useState<number | ''>('');
  const [rectColor, setRectColor] = useState<number | null>(null);
  const [cellX, setCellX] = useState<number | ''>('');
  const [cellY, setCellY] = useState<number | ''>('');
  const [cellColor, setCellColor] = useState<number | null>(null);
  const [cellColorFilter, setCellColorFilter] = useState<CellColorFilter>('all');
  const [showAllCells, setShowAllCells] = useState<boolean>(false);

  const rectAreaTotal = useMemo(
    () => calcAutoPaintRectsArea(autoPaintTargets.rects),
    [autoPaintTargets.rects]
  );

  const version = useLiveVersion(subscribeSummary);
  const targetSummary = useMemo(
    () => (summarizeTargets ? summarizeTargets(autoPaintTargets, autoPaintTargetLayers) : null),
    [summarizeTargets, autoPaintTargets, autoPaintTargetLayers, version]
  );

  const cellColorStats = useMemo(() => {
    let factionCount = 0;
    const byColor = new Map<number, number>();
    for (const c of autoPaintTargets.cells) {
      if (typeof c.color_id === 'number') {
        byColor.set(c.color_id, (byColor.get(c.color_id) ?? 0) + 1);
      } else {
        factionCount += 1;
      }
    }
    const entries = Array.from(byColor.entries()).sort((a, b) => b[1] - a[1] || a[0] - b[0]);
    return { factionCount, entries };
  }, [autoPaintTargets.cells]);

  useEffect(() => {
    if (cellColorFilter === 'all') return;
    if (cellColorFilter === 'faction') {
      if (cellColorStats.factionCount === 0) setCellColorFilter('all');
      return;
    }
    if (!cellColorStats.entries.some(([cid]) => cid === cellColorFilter)) {
      setCellColorFilter('all');
    }
  }, [cellColorFilter, cellColorStats]);

  const filteredCells = useMemo(() => {
    if (cellColorFilter === 'all') return autoPaintTargets.cells;
    if (cellColorFilter === 'faction') {
      return autoPaintTargets.cells.filter((c) => typeof c.color_id !== 'number');
    }
    return autoPaintTargets.cells.filter((c) => c.color_id === cellColorFilter);
  }, [autoPaintTargets.cells, cellColorFilter]);

  const visibleCells = showAllCells
    ? filteredCells
    : filteredCells.slice(0, DEFAULT_VISIBLE_CELLS_LIMIT);

  const pickerRef = useRef<HTMLDivElement>(null);
  const pickerTriggerRef = useRef<HTMLButtonElement | null>(null);
  const allCellsRef = useRef<HTMLButtonElement>(null);

  useLayoutEffect(() => {
    if (colorPickerTarget) {
      pickerRef.current?.focus({ preventScroll: true });
      pickerRef.current?.scrollIntoView({ block: 'start' });
    } else if (pickerTriggerRef.current) {
      const trigger = pickerTriggerRef.current;
      pickerTriggerRef.current = null;
      // 色変更で絞り込み対象から外れた場合は一覧の操作に戻す。
      const destination = trigger.isConnected ? trigger : allCellsRef.current;
      destination?.focus({ preventScroll: true });
      destination?.scrollIntoView({ block: 'nearest' });
    }
  }, [colorPickerTarget]);

  const activePickerColor: number | null = (() => {
    if (!colorPickerTarget) return null;
    if (colorPickerTarget.kind === 'newRect') return rectColor;
    if (colorPickerTarget.kind === 'newCell') return cellColor;
    if (colorPickerTarget.kind === 'rect') {
      const r = autoPaintTargets.rects[colorPickerTarget.index];
      return r && typeof r.color_id === 'number' ? r.color_id : null;
    }
    const c = autoPaintTargets.cells.find(
      (item) => item.x === colorPickerTarget.x && item.y === colorPickerTarget.y
    );
    return c && typeof c.color_id === 'number' ? c.color_id : null;
  })();

  const activePickerTitle = (() => {
    if (!colorPickerTarget) return '';
    if (colorPickerTarget.kind === 'newRect') return '新規矩形範囲の色を選択';
    if (colorPickerTarget.kind === 'newCell') return '新規個別マスの色を選択';
    if (colorPickerTarget.kind === 'rect') {
      return `矩形 #${colorPickerTarget.index + 1} の色を選択`;
    }
    return `個別マス (${colorPickerTarget.x}, ${colorPickerTarget.y}) の色を選択`;
  })();

  const applyPickedColor = (cid: number | null) => {
    if (!colorPickerTarget) return;
    if (cid !== null) {
      onRecordRecentColor?.(cid);
    }
    if (colorPickerTarget.kind === 'newRect') {
      setRectColor(cid);
    } else if (colorPickerTarget.kind === 'newCell') {
      setCellColor(cid);
    } else if (colorPickerTarget.kind === 'rect') {
      const targetIdx = colorPickerTarget.index;
      setAutoPaintTargets((prev) => ({
        ...prev,
        rects: prev.rects.map((item, i) => {
          if (i !== targetIdx) return item;
          if (cid === null) {
            const { color_id: _omit, ...rest } = item;
            return rest;
          }
          return { ...item, color_id: cid };
        }),
      }));
    } else {
      const { x, y } = colorPickerTarget;
      setAutoPaintTargets((prev) => ({
        ...prev,
        cells: prev.cells.map((item) => {
          if (item.x !== x || item.y !== y) return item;
          if (cid === null) {
            const { color_id: _omit, ...rest } = item;
            return rest;
          }
          return { ...item, color_id: cid };
        }),
      }));
    }
    setColorPickerTarget(null);
  };

  const renderColorButton = (
    colorId: number | null,
    isActive: boolean,
    onClick: () => void,
    title?: string
  ) => {
    const hasCustom = colorId !== null;
    return (
      <button
        type="button"
        class={`btn btn-sm auto-paint-color-btn ${isActive ? 'active' : ''}`}
        disabled={busy || isPhaseLocked}
        title={title ?? '色を選択'}
        aria-expanded={isActive}
        onClick={(event) => {
          pickerTriggerRef.current = event.currentTarget;
          onClick();
        }}
      >
        <span
          class="color-dot"
          style={{
            background: hasCustom ? PALETTE_HEX[colorId! & 0xff] : PALETTE_HEX[factionColorId],
            opacity: hasCustom ? 1 : 0.65,
            marginRight: 0,
          }}
        />
        <span>{hasCustom ? `#${colorId}` : '勢力色'} ▾</span>
      </button>
    );
  };

  const maxCoordX = Math.max(0, boardWidth - 1);
  const maxCoordY = Math.max(0, boardHeight - 1);

  const handleAddManualRect = () => {
    if (rectX1 === '' || rectY1 === '' || rectX2 === '' || rectY2 === '') {
      onToast('矩形範囲の4座標（x1, y1, x2, y2）を入力してください', 'error');
      return;
    }
    const x1 = Math.min(rectX1, rectX2);
    const x2 = Math.max(rectX1, rectX2);
    const y1 = Math.min(rectY1, rectY2);
    const y2 = Math.max(rectY1, rectY2);
    if (x1 < 0 || y1 < 0 || x2 > maxCoordX || y2 > maxCoordY) {
      onToast(
        maxCoordX === maxCoordY
          ? `座標は 0〜${maxCoordX} の範囲で指定してください`
          : `座標は X: 0〜${maxCoordX}, Y: 0〜${maxCoordY} の範囲で指定してください`,
        'error'
      );
      return;
    }
    const newRect: AutoPaintRect = {
      x1,
      y1,
      x2,
      y2,
      ...(rectColor !== null ? { color_id: rectColor } : {}),
    };
    const upsertRes = upsertAutoPaintRect(autoPaintTargets.rects, newRect);
    if (upsertRes.status !== 'added') {
      if (upsertRes.status === 'unchanged') {
        onToast('同じ矩形範囲がすでに登録されています', 'info');
        return;
      }
      setAutoPaintTargets((prev) => ({
        ...prev,
        rects: upsertRes.rects,
      }));
      if (upsertRes.movedToFront) {
        setColorPickerTarget((prev) => (prev?.kind === 'rect' ? null : prev));
      }
      onToast(
        upsertRes.movedToFront
          ? '既存の矩形範囲を最前面へ移動し更新しました'
          : '既存の矩形範囲の色を更新しました',
        'success'
      );
      return;
    }
    if (autoPaintTargets.rects.length >= MAX_AUTO_PAINT_RECTS) {
      onToast(`矩形範囲は最大 ${MAX_AUTO_PAINT_RECTS} 件まで指定できます`, 'error');
      return;
    }
    const nextTotalArea = rectAreaTotal + (x2 - x1 + 1) * (y2 - y1 + 1);
    if (nextTotalArea > MAX_AUTO_PAINT_TOTAL_CELLS) {
      onToast(
        `矩形範囲の合計面積は最大 ${MAX_AUTO_PAINT_TOTAL_CELLS.toLocaleString()} マスまで指定できます`,
        'error'
      );
      return;
    }
    setAutoPaintTargets((prev) => ({
      ...prev,
      rects: [...prev.rects, newRect],
    }));
    setRectX1('');
    setRectY1('');
    setRectX2('');
    setRectY2('');
  };

  const handleAddManualCell = () => {
    if (cellX === '' || cellY === '') {
      onToast('個別マスの座標（x, y）を入力してください', 'error');
      return;
    }
    if (cellX < 0 || cellY < 0 || cellX > maxCoordX || cellY > maxCoordY) {
      onToast(
        maxCoordX === maxCoordY
          ? `座標は 0〜${maxCoordX} の範囲で指定してください`
          : `座標は X: 0〜${maxCoordX}, Y: 0〜${maxCoordY} の範囲で指定してください`,
        'error'
      );
      return;
    }
    const newCell = {
      x: cellX,
      y: cellY,
      ...(cellColor !== null ? { color_id: cellColor } : {}),
    };
    const existingIdx = autoPaintTargets.cells.findIndex((c) => c.x === cellX && c.y === cellY);
    if (existingIdx >= 0) {
      const prevColor = autoPaintTargets.cells[existingIdx].color_id ?? null;
      if (prevColor === cellColor) {
        onToast(`(${cellX}, ${cellY}) はすでに登録されています`, 'info');
        return;
      }
      setAutoPaintTargets((prev) => ({
        ...prev,
        cells: prev.cells.map((c, i) => (i === existingIdx ? newCell : c)),
      }));
      onToast(`(${cellX}, ${cellY}) の色を更新しました`, 'success');
      return;
    }
    if (autoPaintTargets.cells.length >= MAX_AUTO_PAINT_CELLS) {
      onToast(`個別マスは最大 ${MAX_AUTO_PAINT_CELLS} 件まで指定できます`, 'error');
      return;
    }
    setAutoPaintTargets((prev) => ({
      ...prev,
      cells: [...prev.cells, newCell],
    }));
    setCellX('');
    setCellY('');
  };

  const areaColor =
    rectAreaTotal > MAX_AUTO_PAINT_TOTAL_CELLS
      ? '#fca5a5'
      : rectAreaTotal >= 40_000
        ? '#fde047'
        : 'inherit';

  const hasTargets = autoPaintTargets.rects.length > 0 || autoPaintTargets.cells.length > 0;

  return (
    <div class="auto-paint-targets-box">
      <div class="auto-paint-targets-header">
        <div style={{ display: 'flex', gap: '8px', alignItems: 'center', flexWrap: 'wrap' }}>
          <button
            type="button"
            class="btn btn-sm btn-primary"
            disabled={busy || isPhaseLocked || timelapseMode || !onStartMapSelectAutoPaint}
            title={timelapseMode ? 'タイムラプス再生中はマップ上で範囲を編集できません（再生を終了してください）' : undefined}
            onClick={() => {
              onStartMapSelectAutoPaint?.({
                ...currentDraft,
                mode: 'targeted',
                targets: cloneAutoPaintTargets(autoPaintTargets),
              });
            }}
          >
            マップ上で範囲・マスを選択
          </button>
          <button
            type="button"
            class="btn btn-sm"
            disabled={busy || isPhaseLocked || timelapseMode || !onStartMapSelectAutoPaint}
            title={
              timelapseMode
                ? 'タイムラプス再生中はマップ上で範囲を編集できません（再生を終了してください）'
                : '選択範囲の自領土の範囲・現在色を取り込みます（重ね塗り数は含みません）'
            }
            onClick={() => {
              onStartMapSelectAutoPaint?.(
                {
                  ...currentDraft,
                  mode: 'targeted',
                  targets: cloneAutoPaintTargets(autoPaintTargets),
                },
                'capture'
              );
            }}
          >
            自領土をキャプチャ
          </button>
          <span style={{ fontSize: '11.5px', color: 'var(--text-muted)', fontVariantNumeric: 'tabular-nums' }}>
            矩形 {autoPaintTargets.rects.length}/{MAX_AUTO_PAINT_RECTS} ·{' '}
            <span style={{ color: areaColor }}>
              面積 {rectAreaTotal.toLocaleString()}/{MAX_AUTO_PAINT_TOTAL_CELLS.toLocaleString()}
            </span>{' '}
            · 個別マス {autoPaintTargets.cells.length}/{MAX_AUTO_PAINT_CELLS}
          </span>
        </div>
        {hasTargets && (
          <button
            type="button"
            class="btn btn-sm btn-danger"
            disabled={busy || isPhaseLocked}
            onClick={() => {
              setColorPickerTarget(null);
              setAutoPaintTargets({ rects: [], cells: [] });
            }}
          >
            すべてクリア
          </button>
        )}
      </div>

      {targetSummary && hasTargets && (
        <div class="multi-select-chips">
          <span class="multi-select-chip chip-claim">
            陸地 {targetSummary.landCells.toLocaleString()}
          </span>
          {targetSummary.actionableExpand > 0 && (
            <span class="multi-select-chip chip-capture">
              拡張・奪取 {targetSummary.actionableExpand.toLocaleString()}
            </span>
          )}
          {targetSummary.actionableReinforce > 0 && (
            <span class="multi-select-chip chip-reinforce">
              重ね塗り {targetSummary.actionableReinforce.toLocaleString()}
            </span>
          )}
          {targetSummary.actionableRecolor > 0 && (
            <span class="multi-select-chip chip-recolor">
              色変更 {targetSummary.actionableRecolor.toLocaleString()}
            </span>
          )}
          {targetSummary.alreadyDoneCells > 0 &&
            targetSummary.actionableExpand === 0 &&
            targetSummary.actionableReinforce === 0 &&
            targetSummary.actionableRecolor === 0 && (
              <span class="multi-select-chip chip-reinforce">
                完了済み {targetSummary.alreadyDoneCells.toLocaleString()}（AP温存中）
              </span>
            )}
          {targetSummary.seaCells + targetSummary.nonWarEnemyCells > 0 && (
            <span
              class="multi-select-chip chip-skip"
              title={`海域 ${targetSummary.seaCells} / 非戦争敵領土 ${targetSummary.nonWarEnemyCells}`}
            >
              海域・対象外{' '}
              {(targetSummary.seaCells + targetSummary.nonWarEnemyCells).toLocaleString()}
            </span>
          )}
        </div>
      )}

      <div style={{ fontSize: '11.5px', color: 'var(--text-muted)', lineHeight: 1.5 }}>
        <div>
          指定内では自勢力と隣接するマス（中核の隣 → 中核と繋がる領土の隣 → 飛び地の隣）から優先して塗り、隣接先がない場合は空き地の飛び地塗りや同一海域の沿岸からの海越え奪取を行います。
        </div>
        <div style={{ marginTop: '4px' }}>
          指定内が完了すると指定外は塗らず余ったAPを温存します。範囲・マスに色を指定すると、その色で塗り・色合わせ（消費0 AP）を行います（個別マスの指定・前面の矩形が優先）。
        </div>
      </div>

      {!canRecolor && (
        <div
          style={{
            padding: '6px 8px',
            borderRadius: '6px',
            background: 'rgba(245, 158, 11, 0.14)',
            border: '1px solid rgba(245, 158, 11, 0.35)',
            color: '#fcd34d',
            fontSize: '11.5px',
          }}
        >
          所属勢力の権限設定により、現在マス色変更が制限されています（カスタム色は権限付与後に反映され、現在は勢力代表色で塗られます）。
        </div>
      )}

      {/* 共有カラーピッカー（スクロール枠の外側に展開） */}
      {colorPickerTarget && (
        <div
          ref={pickerRef}
          class="auto-paint-modal-color-picker"
          role="group"
          aria-label={activePickerTitle}
          tabIndex={-1}
        >
          <div class="auto-paint-modal-color-picker-head">
            <span>{activePickerTitle}</span>
            <div style={{ display: 'flex', gap: '4px' }}>
              <button
                type="button"
                class={`btn btn-sm ${activePickerColor === null ? 'btn-primary' : ''}`}
                style={{ padding: '1px 6px', fontSize: '11px' }}
                onClick={() => applyPickedColor(null)}
              >
                勢力色（未指定）
              </button>
              <button
                type="button"
                class="btn btn-sm"
                style={{ padding: '1px 6px', fontSize: '11px' }}
                onClick={() => setColorPickerTarget(null)}
              >
                閉じる
              </button>
            </div>
          </div>
          {recentColors.length > 0 && (
            <div class="auto-paint-recent-scroll">
              <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
                最近:
              </span>
              {recentColors.map((cid) => (
                <button
                  key={cid}
                  type="button"
                  class={`recent-swatch ${activePickerColor === cid ? 'selected' : ''}`}
                  style={{ background: PALETTE_HEX[cid] }}
                  title={`最近使った色 #${cid}`}
                  aria-label={`色 #${cid}`}
                  onClick={() => applyPickedColor(cid)}
                />
              ))}
            </div>
          )}
          <ColorPaletteGrid
            selectedColorId={activePickerColor}
            ariaLabelPrefix="パレット"
            onSelect={applyPickedColor}
          />
        </div>
      )}

      {/* 矩形範囲リストと直接入力 */}
      <div class="auto-paint-subblock">
        <div class="auto-paint-subtitle">
          矩形範囲{' '}
          <span style={{ fontWeight: 400, color: 'var(--text-muted)', fontSize: '11px' }}>
            （下にある範囲ほど最前面優先）
          </span>
        </div>
        {autoPaintTargets.rects.length > 0 ? (
          <div class="auto-paint-rect-list">
            {autoPaintTargets.rects.map((r, idx) => {
              const w = Math.abs(r.x2 - r.x1) + 1;
              const h = Math.abs(r.y2 - r.y1) + 1;
              const cid = typeof r.color_id === 'number' ? r.color_id : null;
              const isPickerOpen =
                colorPickerTarget?.kind === 'rect' && colorPickerTarget.index === idx;
              return (
                <div key={`${r.x1}-${r.y1}-${r.x2}-${r.y2}-${idx}`} class="auto-paint-rect-item">
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: '6px' }}>
                    {renderColorButton(
                      cid,
                      isPickerOpen,
                      () =>
                        setColorPickerTarget((prev) =>
                          prev?.kind === 'rect' && prev.index === idx
                            ? null
                            : { kind: 'rect', index: idx }
                        ),
                      'この矩形の色を変更'
                    )}
                    <span>
                      #{idx + 1} ({r.x1},{r.y1})〜({r.x2},{r.y2}) [{w}×{h} ={' '}
                      {calcAutoPaintRectArea(r).toLocaleString()}マス]
                    </span>
                  </span>
                  <div style={{ display: 'flex', gap: '4px', alignItems: 'center' }}>
                    <button
                      type="button"
                      class="btn btn-sm auto-paint-order-btn"
                      disabled={busy || isPhaseLocked || idx <= 0}
                      title="1つ背面（下層）へ移動"
                      onClick={() => {
                        const toIdx = idx - 1;
                        setAutoPaintTargets((prev) => ({
                          ...prev,
                          rects: reorderAutoPaintRect(prev.rects, idx, toIdx),
                        }));
                        setColorPickerTarget((prev) => {
                          if (prev?.kind !== 'rect') return prev;
                          if (prev.index === idx) return { kind: 'rect', index: toIdx };
                          if (prev.index === toIdx) return { kind: 'rect', index: idx };
                          return prev;
                        });
                      }}
                    >
                      ▲
                    </button>
                    <button
                      type="button"
                      class="btn btn-sm auto-paint-order-btn"
                      disabled={
                        busy || isPhaseLocked || idx >= autoPaintTargets.rects.length - 1
                      }
                      title="1つ前面（優先）へ移動"
                      onClick={() => {
                        const toIdx = idx + 1;
                        setAutoPaintTargets((prev) => ({
                          ...prev,
                          rects: reorderAutoPaintRect(prev.rects, idx, toIdx),
                        }));
                        setColorPickerTarget((prev) => {
                          if (prev?.kind !== 'rect') return prev;
                          if (prev.index === idx) return { kind: 'rect', index: toIdx };
                          if (prev.index === toIdx) return { kind: 'rect', index: idx };
                          return prev;
                        });
                      }}
                    >
                      ▼
                    </button>
                    {onFocusAutoPaintRect && (
                      <button
                        type="button"
                        class="btn btn-sm"
                        style={{ padding: '2px 6px', fontSize: '11px' }}
                        onClick={() => {
                          onSyncDraftIfDirty();
                          onFocusAutoPaintRect(r, idx);
                        }}
                      >
                        移動
                      </button>
                    )}
                    <button
                      type="button"
                      class="btn btn-sm btn-danger"
                      style={{ padding: '2px 6px', fontSize: '11px' }}
                      disabled={busy || isPhaseLocked}
                      onClick={() => {
                        setAutoPaintTargets((prev) => ({
                          ...prev,
                          rects: prev.rects.filter((_, i) => i !== idx),
                        }));
                        setColorPickerTarget((prev) => {
                          if (prev?.kind !== 'rect') return prev;
                          if (prev.index === idx) return null;
                          if (prev.index > idx) {
                            return { kind: 'rect', index: prev.index - 1 };
                          }
                          return prev;
                        });
                      }}
                    >
                      削除
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        ) : (
          <div style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>
            矩形範囲は未指定です。
          </div>
        )}
        <div class="auto-paint-coord-row">
          <input
            type="number"
            class="input"
            placeholder="x1"
            min={0}
            max={maxCoordX}
            disabled={busy || isPhaseLocked}
            value={rectX1}
            onInput={(e) => setRectX1(parseIntInput((e.target as HTMLInputElement).value))}
          />
          <input
            type="number"
            class="input"
            placeholder="y1"
            min={0}
            max={maxCoordY}
            disabled={busy || isPhaseLocked}
            value={rectY1}
            onInput={(e) => setRectY1(parseIntInput((e.target as HTMLInputElement).value))}
          />
          <span>〜</span>
          <input
            type="number"
            class="input"
            placeholder="x2"
            min={0}
            max={maxCoordX}
            disabled={busy || isPhaseLocked}
            value={rectX2}
            onInput={(e) => setRectX2(parseIntInput((e.target as HTMLInputElement).value))}
          />
          <input
            type="number"
            class="input"
            placeholder="y2"
            min={0}
            max={maxCoordY}
            disabled={busy || isPhaseLocked}
            value={rectY2}
            onInput={(e) => setRectY2(parseIntInput((e.target as HTMLInputElement).value))}
          />
          {renderColorButton(
            rectColor,
            colorPickerTarget?.kind === 'newRect',
            () =>
              setColorPickerTarget((prev) =>
                prev?.kind === 'newRect' ? null : { kind: 'newRect' }
              ),
            '追加する矩形の色を選択'
          )}
          <button
            type="button"
            class="btn btn-sm"
            disabled={busy || isPhaseLocked}
            onClick={handleAddManualRect}
          >
            範囲追加
          </button>
        </div>
      </div>

      {/* 個別マスリストと直接入力 */}
      <div class="auto-paint-subblock">
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            flexWrap: 'wrap',
            gap: '6px',
          }}
        >
          <div class="auto-paint-subtitle">個別マス</div>
          {cellColorFilter !== 'all' && (
            <button
              type="button"
              class="btn btn-sm btn-danger"
              style={{ padding: '1px 6px', fontSize: '11px' }}
              disabled={busy || isPhaseLocked}
              onClick={() => {
                setAutoPaintTargets((prev) => ({
                  ...prev,
                  cells: prev.cells.filter((c) =>
                    cellColorFilter === 'faction'
                      ? typeof c.color_id === 'number'
                      : c.color_id !== cellColorFilter
                  ),
                }));
                setColorPickerTarget((prev) => (prev?.kind === 'cell' ? null : prev));
              }}
            >
              この色のマスを一括削除 ({filteredCells.length})
            </button>
          )}
        </div>

        {autoPaintTargets.cells.length > 0 && (
          <div class="auto-paint-cell-filter-row">
            <button
              ref={allCellsRef}
              type="button"
              class={`btn btn-sm ${cellColorFilter === 'all' ? 'btn-primary' : ''}`}
              style={{ padding: '1px 7px', fontSize: '11px' }}
              onClick={() => setCellColorFilter('all')}
            >
              すべて ({autoPaintTargets.cells.length})
            </button>
            {cellColorStats.factionCount > 0 && (
              <button
                type="button"
                class={`btn btn-sm ${cellColorFilter === 'faction' ? 'btn-primary' : ''}`}
                style={{ padding: '1px 7px', fontSize: '11px' }}
                onClick={() => setCellColorFilter('faction')}
              >
                <span
                  class="color-dot"
                  style={{
                    background: PALETTE_HEX[factionColorId],
                    opacity: 0.65,
                    marginRight: '4px',
                  }}
                />
                勢力色 ({cellColorStats.factionCount})
              </button>
            )}
            {cellColorStats.entries.map(([cid, count]) => (
              <button
                key={cid}
                type="button"
                class={`btn btn-sm ${cellColorFilter === cid ? 'btn-primary' : ''}`}
                style={{ padding: '1px 7px', fontSize: '11px' }}
                onClick={() => setCellColorFilter(cid)}
              >
                <span
                  class="color-dot"
                  style={{
                    background: PALETTE_HEX[cid & 0xff],
                    marginRight: '4px',
                  }}
                />
                #{cid} ({count})
              </button>
            ))}
          </div>
        )}

        {filteredCells.length > 0 ? (
          <>
            <div class="auto-paint-cell-chips">
              {visibleCells.map((c) => {
                const hasColor = typeof c.color_id === 'number';
                return (
                  <span
                    key={`${c.x}-${c.y}`}
                    class="auto-paint-cell-chip"
                    title={
                      hasColor
                        ? `(${c.x}, ${c.y}) 色 #${c.color_id}`
                        : `(${c.x}, ${c.y}) 勢力代表色`
                    }
                  >
                    <button
                      type="button"
                      class="auto-paint-chip-color-btn"
                      disabled={busy || isPhaseLocked}
                      title="色を変更"
                      aria-expanded={
                        colorPickerTarget?.kind === 'cell' &&
                        colorPickerTarget.x === c.x && colorPickerTarget.y === c.y
                      }
                      onClick={(event) => {
                        pickerTriggerRef.current = event.currentTarget;
                        setColorPickerTarget((prev) =>
                          prev?.kind === 'cell' && prev.x === c.x && prev.y === c.y
                            ? null
                            : { kind: 'cell', x: c.x, y: c.y }
                        );
                      }}
                    >
                      <span
                        class="color-dot"
                        style={{
                          background: hasColor
                            ? PALETTE_HEX[c.color_id! & 0xff]
                            : PALETTE_HEX[factionColorId],
                          opacity: hasColor ? 1 : 0.65,
                          marginRight: 0,
                        }}
                      />
                      ({c.x},{c.y}){hasColor ? ` #${c.color_id}` : ''}
                    </button>
                    {onFocusAutoPaintCell && (
                      <button
                        type="button"
                        class="auto-paint-chip-focus-btn"
                        title={`(${c.x}, ${c.y}) へ移動`}
                        aria-label={`(${c.x},${c.y})へ移動`}
                        onClick={() => {
                          onSyncDraftIfDirty();
                          onFocusAutoPaintCell({ x: c.x, y: c.y });
                        }}
                      >
                        ⌖
                      </button>
                    )}
                    <button
                      type="button"
                      aria-label={`(${c.x},${c.y})を削除`}
                      disabled={busy || isPhaseLocked}
                      onClick={() => {
                        setAutoPaintTargets((prev) => ({
                          ...prev,
                          cells: prev.cells.filter(
                            (item) => !(item.x === c.x && item.y === c.y)
                          ),
                        }));
                        setColorPickerTarget((prev) =>
                          prev?.kind === 'cell' && prev.x === c.x && prev.y === c.y
                            ? null
                            : prev
                        );
                      }}
                    >
                      ×
                    </button>
                  </span>
                );
              })}
            </div>
            {filteredCells.length > DEFAULT_VISIBLE_CELLS_LIMIT && (
              <div>
                <button
                  type="button"
                  class="btn btn-sm"
                  style={{ padding: '2px 8px', fontSize: '11px' }}
                  onClick={() => setShowAllCells((prev) => !prev)}
                >
                  {showAllCells
                    ? `${DEFAULT_VISIBLE_CELLS_LIMIT}件に折りたたむ`
                    : `すべて表示 (全${filteredCells.length}件)`}
                </button>
              </div>
            )}
          </>
        ) : (
          <div style={{ fontSize: '11.5px', color: 'var(--text-muted)' }}>
            個別マスは未指定です。
          </div>
        )}
        <div class="auto-paint-coord-row">
          <input
            type="number"
            class="input"
            placeholder="x"
            min={0}
            max={maxCoordX}
            disabled={busy || isPhaseLocked}
            value={cellX}
            onInput={(e) => setCellX(parseIntInput((e.target as HTMLInputElement).value))}
          />
          <input
            type="number"
            class="input"
            placeholder="y"
            min={0}
            max={maxCoordY}
            disabled={busy || isPhaseLocked}
            value={cellY}
            onInput={(e) => setCellY(parseIntInput((e.target as HTMLInputElement).value))}
          />
          {renderColorButton(
            cellColor,
            colorPickerTarget?.kind === 'newCell',
            () =>
              setColorPickerTarget((prev) =>
                prev?.kind === 'newCell' ? null : { kind: 'newCell' }
              ),
            '追加するマスの色を選択'
          )}
          <button
            type="button"
            class="btn btn-sm"
            disabled={busy || isPhaseLocked}
            onClick={handleAddManualCell}
          >
            マス追加
          </button>
        </div>
      </div>
    </div>
  );
}
