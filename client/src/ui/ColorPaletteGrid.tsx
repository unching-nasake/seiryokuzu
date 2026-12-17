import { useEffect, useState } from 'preact/hooks';
import { PALETTE_CATEGORIES, PALETTE_HEX } from '../shared/protocol';

export interface ColorPaletteGridProps {
  /** 選択中の色 ID（未選択は null / undefined） */
  selectedColorId?: number | null;
  onSelect: (colorId: number) => void;
  /** 勢力色選択用のコンパクト表示（列数を増やす） */
  compact?: boolean;
  /** 選択不可にする使用済みの色 ID 集合（勢力色の重複禁止用） */
  usedColors?: ReadonlySet<number>;
  /** 使用済み色のツールチップ文言 */
  usedLabel?: string;
  disabled?: boolean;
  /** aria-label の接頭辞（例: 塗るカラー） */
  ariaLabelPrefix?: string;
}

/** 256色パレットをカテゴリ切替付きで表示する共通グリッド */
export function ColorPaletteGrid({
  selectedColorId,
  onSelect,
  compact = false,
  usedColors,
  usedLabel = '使用中',
  disabled = false,
  ariaLabelPrefix = 'カラー',
}: ColorPaletteGridProps) {
  const [categoryKey, setCategoryKey] = useState<string>('all');
  // スポイトや履歴から外部変更された色が現在タブに含まれない場合は全256色タブへ追従する
  useEffect(() => {
    if (typeof selectedColorId !== 'number') return;
    setCategoryKey((prev) => {
      const cur = PALETTE_CATEGORIES.find((c) => c.key === prev) ?? PALETTE_CATEGORIES[0];
      return cur.colorIds.includes(selectedColorId) ? prev : 'all';
    });
  }, [selectedColorId]);
  const category =
    PALETTE_CATEGORIES.find((c) => c.key === categoryKey) ?? PALETTE_CATEGORIES[0];
  const [focusedId, setFocusedId] = useState<number | null>(null);
  const preferred = focusedId ?? selectedColorId;
  const tabStop = preferred != null && category.colorIds.includes(preferred) && !usedColors?.has(preferred)
    ? preferred
    : category.colorIds.find(id => !usedColors?.has(id));

  return (
    <div class="palette-picker">
      <div class="palette-category-tabs" role="tablist" aria-label="パレットカテゴリ">
        {PALETTE_CATEGORIES.map((c) => (
          <button
            key={c.key}
            type="button"
            role="tab"
            aria-selected={c.key === category.key}
            class={`palette-tab ${c.key === category.key ? 'active' : ''}`}
            onClick={() => setCategoryKey(c.key)}
          >
            {c.label}
          </button>
        ))}
      </div>
      <div
        class={`palette-grid${compact ? ' palette-grid-compact' : ''}`}
        onKeyDown={(e) => {
          if (!e.key.startsWith('Arrow') || e.altKey || e.ctrlKey || e.metaKey) return;
          e.preventDefault();
          e.stopPropagation();
          const grid = e.currentTarget;
          // コンパクト表示の列数は画面幅で変わるため、描画中のグリッドに合わせる。
          const columns = getComputedStyle(grid).gridTemplateColumns.split(' ').length;
          const steps: Record<string, number> = {
            ArrowLeft: -1, ArrowRight: 1, ArrowUp: -columns, ArrowDown: columns,
          };
          const step = steps[e.key];
          const start = Array.prototype.indexOf.call(grid.children, e.target);
          for (let i = start + step; i >= 0 && i < grid.children.length; i += step) {
            const button = grid.children[i] as HTMLButtonElement;
            if (button.disabled) continue;
            button.focus();
            break;
          }
        }}
      >
        {category.colorIds.map((idx) => {
          const hex = PALETTE_HEX[idx];
          const isUsed = usedColors?.has(idx) ?? false;
          return (
            <button
              key={idx}
              type="button"
              class={`swatch ${selectedColorId === idx ? 'selected' : ''} ${isUsed ? 'used' : ''}`}
              style={{ background: hex }}
              disabled={disabled || isUsed}
              tabIndex={!disabled && idx === tabStop ? 0 : -1}
              aria-pressed={selectedColorId === idx}
              onFocus={() => setFocusedId(idx)}
              onBlur={() => setFocusedId(null)}
              title={isUsed ? `ID #${idx}（${usedLabel}）` : `ID #${idx} (${hex})`}
              aria-label={isUsed ? `${ariaLabelPrefix} #${idx}（${usedLabel}）` : `${ariaLabelPrefix} #${idx}`}
              onClick={() => onSelect(idx)}
            />
          );
        })}
      </div>
    </div>
  );
}
