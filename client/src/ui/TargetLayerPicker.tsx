import { useEffect, useState } from 'preact/hooks';

export type TargetLayerZeroMode = 'plus_one' | 'rule_max';

const LARGE_LAYER_PRESET_CANDIDATES = [1, 2, 3, 5, 10, 15, 20, 25, 30, 50, 75, 100] as const;

/** 最大層数に応じたクイック選択プリセット一覧を返す（1..maxLayers、昇順・重複なし） */
export function buildTargetLayerPresets(maxLayers: number): number[] {
  const effMax = Math.max(1, Math.trunc(maxLayers));
  if (effMax <= 10) {
    return Array.from({ length: effMax }, (_, idx) => idx + 1);
  }
  const presets: number[] = [];
  for (const lv of LARGE_LAYER_PRESET_CANDIDATES) {
    if (lv <= effMax) {
      presets.push(lv);
    }
  }
  if (presets[presets.length - 1] !== effMax) {
    presets.push(effMax);
  }
  return presets;
}

/** ±ボタン押下時の次の層数を計算する（1..maxLayers にクランプ） */
export function stepTargetLayer(
  currentValue: number,
  delta: number,
  maxLayers: number,
  zeroMode: TargetLayerZeroMode
): number {
  const effMax = Math.max(1, Math.trunc(maxLayers));
  if (currentValue <= 0) {
    if (zeroMode === 'plus_one') {
      if (delta <= 0) return 1;
      return Math.min(effMax, delta);
    }
    // rule_max: 0 はルール上限（effMax）と同等として扱う
    return Math.min(effMax, Math.max(1, effMax + delta));
  }
  const base = Math.min(effMax, Math.trunc(currentValue));
  return Math.min(effMax, Math.max(1, base + delta));
}

export interface TargetLayerPickerPanelProps {
  value: number;
  maxLayers: number;
  zeroMode: TargetLayerZeroMode;
  zeroLabel: string;
  title: string;
  disabled?: boolean;
  onChange: (next: number) => void;
  onClose: () => void;
}

/** 目標層・重ね塗り上限のポップオーバー展開パネル */
export function TargetLayerPickerPanel({
  value,
  maxLayers,
  zeroMode,
  zeroLabel,
  title,
  disabled = false,
  onChange,
  onClose,
}: TargetLayerPickerPanelProps) {
  const effMax = Math.max(1, Math.trunc(maxLayers));
  const presets = buildTargetLayerPresets(effMax);
  const showTenSteps = effMax >= 15;
  const isOverMax = value > effMax;

  const [inputText, setInputText] = useState<string>(() => (value > 0 ? String(value) : ''));

  useEffect(() => {
    setInputText(value > 0 ? String(value) : '');
  }, [value]);

  const canDecrement =
    !disabled &&
    (value <= 0 ? zeroMode === 'rule_max' && effMax > 1 : Math.min(effMax, value) > 1);
  const canIncrement =
    !disabled && (value <= 0 ? zeroMode === 'plus_one' : value < effMax);

  const commitInput = (raw: string) => {
    const trimmed = raw.trim();
    if (trimmed === '') {
      setInputText(value > 0 ? String(value) : '');
      return;
    }
    const parsed = Number(trimmed);
    if (!Number.isFinite(parsed)) {
      setInputText(value > 0 ? String(value) : '');
      return;
    }
    const clamped = Math.min(effMax, Math.max(1, Math.trunc(parsed)));
    setInputText(String(clamped));
    if (clamped !== value) {
      onChange(clamped);
    }
  };

  const handleStep = (delta: number) => {
    if (disabled) return;
    const next = stepTargetLayer(value, delta, effMax, zeroMode);
    if (next !== value) {
      onChange(next);
    }
  };

  return (
    <div class="auto-paint-palette-popover target-layer-popover" role="region" aria-label={title}>
      <div class="palette-popover-header">
        <span>{title}</span>
        <button
          type="button"
          class="btn btn-sm"
          onClick={onClose}
        >
          閉じる
        </button>
      </div>

      <div class="target-layer-presets">
        <button
          type="button"
          class={`btn btn-sm target-layer-preset-btn ${value === 0 ? 'ms-toggle-active' : ''}`}
          aria-pressed={value === 0}
          disabled={disabled}
          onClick={() => {
            onChange(0);
            onClose();
          }}
        >
          {zeroLabel}
        </button>
        {presets.map((lv) => (
          <button
            key={lv}
            type="button"
            class={`btn btn-sm target-layer-preset-btn ${value === lv ? 'ms-toggle-active' : ''}`}
            aria-pressed={value === lv}
            disabled={disabled}
            onClick={() => {
              onChange(lv);
              onClose();
            }}
          >
            {lv}層
          </button>
        ))}
      </div>

      <div class="target-layer-stepper">
        <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>数値指定:</span>
        {showTenSteps && (
          <button
            type="button"
            class="btn btn-sm target-layer-step-btn"
            disabled={!canDecrement}
            aria-label="10層減らす"
            onClick={() => handleStep(-10)}
          >
            -10
          </button>
        )}
        <button
          type="button"
          class="btn btn-sm target-layer-step-btn"
          disabled={!canDecrement}
          aria-label="1層減らす"
          onClick={() => handleStep(-1)}
        >
          -1
        </button>
        <input
          type="number"
          inputMode="numeric"
          class="input target-layer-input"
          min={1}
          max={effMax}
          step={1}
          disabled={disabled}
          value={inputText}
          placeholder={zeroMode === 'plus_one' ? '+1' : String(effMax)}
          aria-label="目標層数を直接入力"
          onInput={(e) => {
            const raw = (e.target as HTMLInputElement).value;
            setInputText(raw);
            if (/^\d+$/.test(raw.trim())) {
              const n = Number(raw.trim());
              if (n >= 1 && n <= effMax && n !== value) {
                onChange(n);
              }
            }
          }}
          onBlur={(e) => commitInput((e.target as HTMLInputElement).value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              e.stopPropagation();
              if (e.repeat) return;
              commitInput((e.target as HTMLInputElement).value);
              onClose();
            }
          }}
        />
        <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>/ {effMax}層</span>
        <button
          type="button"
          class="btn btn-sm target-layer-step-btn"
          disabled={!canIncrement}
          aria-label="1層増やす"
          onClick={() => handleStep(1)}
        >
          +1
        </button>
        {showTenSteps && (
          <button
            type="button"
            class="btn btn-sm target-layer-step-btn"
            disabled={!canIncrement}
            aria-label="10層増やす"
            onClick={() => handleStep(10)}
          >
            +10
          </button>
        )}
      </div>

      {isOverMax && (
        <div style={{ fontSize: '11px', color: '#fcd34d', marginTop: '4px' }}>
          現在の設定は {value}層 ですが、ルール上限（{effMax}層）が適用されます。
        </div>
      )}
    </div>
  );
}
