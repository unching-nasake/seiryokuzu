import { formatAp } from '../../../shared/apFormat';
import {
  MAX_AUTO_PAINT_RESERVE_AP,
  normalizeAutoPaintReserveAp,
} from '../../../shared/autoPaint';

const parseIntInput = (raw: string): number | '' => {
  if (raw === '') return '';
  const n = Number(raw);
  return Number.isFinite(n) ? Math.trunc(n) : '';
};

export interface AutoPaintApSectionProps {
  autoPaintReserveAp: number | '';
  effectiveReserveAp: number;
  savedBaselineReserveAp: number;
  maxAp: number;
  busy: boolean;
  isPhaseLocked: boolean;
  onChangeReserveAp: (value: number | '' | ((prev: number | '') => number | '')) => void;
}

/** 自動塗りモーダル内の 温存AP設定 */
export function AutoPaintApSection({
  autoPaintReserveAp,
  effectiveReserveAp,
  savedBaselineReserveAp,
  maxAp,
  busy,
  isPhaseLocked,
  onChangeReserveAp,
}: AutoPaintApSectionProps) {
  return (
    <div class="auto-paint-ap-box">
      <strong style={{ fontSize: '13px' }}>温存するAP</strong>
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
            aria-label="温存するAP"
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
          <span>AP</span>
        </label>
      </div>
      <div style={{ fontSize: '11.5px', color: 'var(--text-muted)', lineHeight: 1.45 }}>
        AP補充後、{formatAp(effectiveReserveAp)} APを超えた分だけ使います（上限 {formatAp(maxAp)} AP）。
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
  );
}
