import { useRef } from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { formatAp } from '../../shared/apFormat';
import { PALETTE_HEX } from '../../shared/protocol';

export interface WarConfirmModalProps {
  warning?: string;
  targetFactionName: string;
  targetColorId: number;
  x: number;
  y: number;
  costAp: number;
  availableAp?: number;
  myProtectionRemainingTicks?: number;
  onCancel: () => void;
  onConfirm: () => void;
}

export function WarConfirmModal({
  warning,
  targetFactionName,
  targetColorId,
  x,
  y,
  costAp,
  availableAp,
  myProtectionRemainingTicks = 0,
  onCancel,
  onConfirm,
}: WarConfirmModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const insufficientAp = availableAp !== undefined && costAp > availableAp;
  return (
    <div class="modal-backdrop" onClick={onCancel}>
      <div ref={cardRef} class="modal-card" role="dialog" aria-modal="true" aria-labelledby="war-confirm-modal-title" tabIndex={-1} style={{ maxWidth: '440px' }} onClick={(e) => e.stopPropagation()}>
        <div class="modal-header">
          <h2 id="war-confirm-modal-title" style={{ color: '#fca5a5' }}>開戦警告</h2>
          <button class="btn btn-sm btn-exit" onClick={onCancel}>
            閉じる
          </button>
        </div>
        <p style={{ fontSize: '13px', lineHeight: 1.7, marginBottom: '16px', overflowWrap: 'anywhere', wordBreak: 'break-word' }}>
          非戦争状態の勢力{' '}
          <strong>
            <span
              class="color-dot"
              style={{ background: PALETTE_HEX[targetColorId] }}
            />
            {targetFactionName}
          </strong>{' '}
          の領土 <code>({x}, {y})</code> を上書きしようとしています。
          <br />
          実行すると<strong>即座に開戦状態</strong>になります（消費コスト: {formatAp(costAp)} AP）。
        </p>
        {warning && <p class="notif-card" role="alert">{warning}</p>}
        {insufficientAp && (
          <div
            role="alert"
            style={{
              marginBottom: '16px',
              padding: '8px 10px',
              borderRadius: '8px',
              background: 'rgba(239, 68, 68, 0.14)',
              border: '1px solid rgba(239, 68, 68, 0.45)',
              color: '#fca5a5',
              fontSize: '12px',
              lineHeight: 1.55,
            }}
          >
            APが不足しています（必要: {formatAp(costAp)} AP / 保有: {formatAp(availableAp)} AP）
          </div>
        )}
        {myProtectionRemainingTicks > 0 && (
          <div
            style={{
              marginBottom: '16px',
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
            実行すると保護期間が<strong>即座に解除</strong>され、他勢力から攻撃されるようになります。
          </div>
        )}
        <div style={{ display: 'flex', justifyContent: 'flex-end', gap: '8px' }}>
          <button class="btn" onClick={onCancel}>
            キャンセル
          </button>
          <button class="btn btn-danger" disabled={insufficientAp} onClick={onConfirm}>
            宣戦布告して上書き
          </button>
        </div>
      </div>
    </div>
  );
}
