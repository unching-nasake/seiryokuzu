import { ToastItem } from './appHelpers';
import { useCompactViewport } from './useCompactViewport';

export interface ToastStackProps {
  toasts: readonly ToastItem[];
  canOpenNotifications: boolean;
  onPauseTimer: (id: number, reason: 'hover' | 'focus') => void;
  onResumeTimer: (id: number, reason: 'hover' | 'focus') => void;
  onDismiss: (id: number) => void;
  onOpenNotifications: () => void;
}

/** 画面隅に表示されるクリック可能なトースト通知スタック */
export function ToastStack(props: ToastStackProps) {
  const { isTouchUi } = useCompactViewport();
  const {
    toasts,
    canOpenNotifications,
    onPauseTimer,
    onResumeTimer,
    onDismiss,
    onOpenNotifications,
  } = props;

  if (!toasts.length) return null;
  return (
    <div class="toast-stack" role="region" aria-label="通知" aria-live="polite">
      {toasts.map((t) => {
        const canOpenNotif = Boolean(t.clickable && canOpenNotifications);
        return (
          <div
            key={t.id}
            role={t.kind === 'error' || t.kind === 'war' ? 'alert' : 'status'}
            tabIndex={canOpenNotif ? 0 : undefined}
            class={`toast toast-${t.kind} ${canOpenNotif ? 'toast-clickable' : ''}`}
            onMouseEnter={() => onPauseTimer(t.id, 'hover')}
            onMouseLeave={() => onResumeTimer(t.id, 'hover')}
            onFocusIn={() => onPauseTimer(t.id, 'focus')}
            onFocusOut={(e) => {
              const next = e.relatedTarget as Node | null;
              if (next && e.currentTarget.contains(next)) return;
              onResumeTimer(t.id, 'focus');
            }}
            onClick={() => {
              if (canOpenNotif) {
                onDismiss(t.id);
                onOpenNotifications();
              }
            }}
            onKeyDown={(e) => {
              if (canOpenNotif && e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
                e.stopPropagation();
                e.preventDefault();
                onDismiss(t.id);
                onOpenNotifications();
              }
            }}
          >
            <div class="toast-body">
              {t.title && <div class="toast-title">{t.title}{t.periodicCount && t.periodicCount > 1 ? `（ほか${t.periodicCount - 1}件）` : ''}</div>}
              <div>{t.text}</div>
              {canOpenNotif && (
                <div class="toast-hint">
                  {isTouchUi ? 'タップ' : 'クリック'}して通知センターを開く
                </div>
              )}
            </div>
            <button
              type="button"
              class="toast-close"
              aria-label="閉じる"
              onClick={(e) => {
                e.stopPropagation();
                onDismiss(t.id);
              }}
            >
              ×
            </button>
          </div>
        );
      })}
    </div>
  );
}
