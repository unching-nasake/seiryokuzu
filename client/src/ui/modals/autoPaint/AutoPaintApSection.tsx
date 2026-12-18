import { formatAp } from '../../../shared/apFormat';
import {
  AUTO_PAINT_PCT_STEPS,
  getAutoPaintPctLabel,
  MAX_AUTO_PAINT_RESERVE_AP,
  normalizeAutoPaintReserveAp,
} from '../../../shared/autoPaint';
import { AutoPaintApMode, AutoPaintPctStep } from '../../../shared/protocol';

const parseIntInput = (raw: string): number | '' => {
  if (raw === '') return '';
  const n = Number(raw);
  return Number.isFinite(n) ? Math.trunc(n) : '';
};

export interface AutoPaintApSectionProps {
  autoPaintApMode: AutoPaintApMode;
  autoPaintPct: AutoPaintPctStep;
  autoPaintReserveAp: number | '';
  effectiveReserveAp: number;
  savedBaselineReserveAp: number;
  maxAp: number;
  busy: boolean;
  isPhaseLocked: boolean;
  onChangeApMode: (mode: AutoPaintApMode) => void;
  onChangePct: (pct: AutoPaintPctStep) => void;
  onChangeReserveAp: (value: number | '' | ((prev: number | '') => number | '')) => void;
}

/** 自動塗りモーダル内の AP 消費方式セクション（割合消費 / AP 温存） */
export function AutoPaintApSection({
  autoPaintApMode,
  autoPaintPct,
  autoPaintReserveAp,
  effectiveReserveAp,
  savedBaselineReserveAp,
  maxAp,
  busy,
  isPhaseLocked,
  onChangeApMode,
  onChangePct,
  onChangeReserveAp,
}: AutoPaintApSectionProps) {
  return (
    <div class="auto-paint-ap-box">
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', alignItems: 'center' }}>
        <span style={{ fontSize: '12px', color: 'var(--text-muted)' }}>AP消費方式:</span>
        <div class="auto-paint-mode-switch">
          <button
            type="button"
            class={`btn btn-sm ${autoPaintApMode === 'ratio' ? 'btn-primary' : ''}`}
            disabled={busy || isPhaseLocked}
            onClick={() => onChangeApMode('ratio')}
          >
            割合消費
          </button>
          <button
            type="button"
            class={`btn btn-sm ${autoPaintApMode === 'reserve' ? 'btn-primary' : ''}`}
            disabled={busy || isPhaseLocked}
            onClick={() => onChangeApMode('reserve')}
          >
            AP温存
          </button>
        </div>
      </div>

      {autoPaintApMode === 'ratio' ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: '12px' }}>
            <span style={{ color: 'var(--text-muted)' }}>1回のTickで使う割合</span>
            <strong>
              {autoPaintPct}%（{getAutoPaintPctLabel(autoPaintPct)}）
            </strong>
          </div>
          <input
            type="range"
            class="auto-paint-slider"
            min={0}
            max={AUTO_PAINT_PCT_STEPS.length - 1}
            step={1}
            disabled={busy || isPhaseLocked}
            aria-label="AP消費割合"
            value={Math.max(
              0,
              AUTO_PAINT_PCT_STEPS.findIndex((s) => s.value === autoPaintPct)
            )}
            onInput={(e) => {
              const idx = Number((e.target as HTMLInputElement).value);
              const step = AUTO_PAINT_PCT_STEPS[idx];
              if (step) onChangePct(step.value);
            }}
          />
          <div class="auto-paint-pct-ticks">
            {AUTO_PAINT_PCT_STEPS.map((step) => (
              <button
                key={step.value}
                type="button"
                class={`auto-paint-pct-tick ${autoPaintPct === step.value ? 'active' : ''}`}
                disabled={busy || isPhaseLocked}
                onClick={() => onChangePct(step.value)}
              >
                {step.value}% ({step.label})
              </button>
            ))}
          </div>
          <div style={{ fontSize: '11px', color: 'var(--text-muted)', lineHeight: 1.45 }}>
            ※設定した割合を1Tickの消費上限とします。色合わせは追加AP不要で、重ね塗り時も含めて最大200マスです。
          </div>
        </div>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
          <div class="auto-paint-reserve-row">
            <input
              type="range"
              class="auto-paint-slider"
              min={0}
              max={Math.max(1, maxAp, effectiveReserveAp)}
              step={1}
              disabled={busy || isPhaseLocked}
              aria-label="温存AP"
              value={effectiveReserveAp}
              onInput={(e) =>
                onChangeReserveAp(Number((e.target as HTMLInputElement).value))
              }
            />
            <label style={{ display: 'inline-flex', alignItems: 'center', gap: '4px', fontSize: '12px', flexShrink: 0 }}>
              <input
                type="number"
                class="input"
                style={{ width: '74px', padding: '3px 6px', fontSize: '12px' }}
                min={0}
                max={MAX_AUTO_PAINT_RESERVE_AP}
                disabled={busy || isPhaseLocked}
                value={autoPaintReserveAp}
                onInput={(e) =>
                  onChangeReserveAp(parseIntInput((e.target as HTMLInputElement).value))
                }
                onBlur={() =>
                  onChangeReserveAp((v) =>
                    v === '' ? savedBaselineReserveAp : normalizeAutoPaintReserveAp(v)
                  )
                }
              />
              <span>AP 温存</span>
            </label>
          </div>
          <div style={{ fontSize: '11.5px', color: 'var(--text-muted)', lineHeight: 1.45 }}>
            TickのAP補充後、{formatAp(effectiveReserveAp)} APまでは温存し、余った分まで自動塗りに使えます（現在の上限: {formatAp(maxAp)} AP）。
          </div>
          {effectiveReserveAp === 0 && (
            <div style={{ fontSize: '11.5px', color: '#93c5fd' }}>
              0 AP温存のため、自動塗りには保有APまで使えます。
            </div>
          )}
          {effectiveReserveAp >= maxAp && (
            <div
              style={{
                padding: '5px 8px',
                borderRadius: '6px',
                background: 'rgba(245, 158, 11, 0.14)',
                border: '1px solid rgba(245, 158, 11, 0.35)',
                color: '#fcd34d',
                fontSize: '11.5px',
              }}
            >
              温存APが現在のAP上限（{formatAp(maxAp)} AP）以上のため、APを使う塗りは行いません。指定範囲・マスに色指定があり、色変更権限があれば、0 APの色合わせは行われます。完全に止めるにはOFFにして保存してください。
            </div>
          )}
        </div>
      )}
    </div>
  );
}
