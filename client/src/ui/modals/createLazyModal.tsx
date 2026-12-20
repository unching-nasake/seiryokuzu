import type { ComponentType } from 'preact';
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';

export interface LazyModalOptions<P> {
  errorMessage: string;
  loadingLabel?: string;
  errorLabel?: string;
  getCloseHandler?: (props: P) => (() => void) | undefined;
}

export interface LazyFallbackProps {
  mode: 'loading' | 'error';
  ariaLabel: string;
  errorMessage?: string;
  onRetry?: () => void;
  onClose?: () => void;
}

/** 遅延読み込み中・エラー表示中のモーダル外枠（フォーカストラップと Escape クローズを独立管理する） */
function LazyModalFallback({
  mode,
  ariaLabel,
  errorMessage,
  onRetry,
  onClose,
}: LazyFallbackProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  // フォールバック専用の子コンポーネントに閉じ込めることで、本体マウント前に元要素へ同期復帰させる
  useModalFocusTrap(cardRef, true);

  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const hasCloseHandler = Boolean(onClose);

  useEffect(() => {
    if (!hasCloseHandler) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      if (e.key === 'Escape' && !e.ctrlKey && !e.metaKey && !e.altKey) {
        // App 側の window bubble リスナ（useKeyboardShortcuts）との二重発火を防ぐ
        e.stopPropagation();
        e.stopImmediatePropagation();
        onCloseRef.current?.();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [hasCloseHandler]);

  return (
    <div
      class="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose?.();
      }}
    >
      <div
        ref={cardRef}
        class="modal-card"
        role="dialog"
        aria-modal="true"
        aria-label={ariaLabel}
        tabIndex={-1}
        style={{ textAlign: 'center', padding: '24px' }}
      >
        {mode === 'error' ? (
          <>
            <p style={{ marginBottom: '14px', color: '#fca5a5' }}>{errorMessage}</p>
            <div style={{ display: 'flex', gap: '8px', justifyContent: 'center' }}>
              <button
                type="button"
                class="btn btn-primary"
                onClick={() => window.location.reload()}
              >
                ページを再読み込み
              </button>
              {onRetry && (
                <button type="button" class="btn" onClick={onRetry}>
                  再試行
                </button>
              )}
              {onClose && (
                <button type="button" class="btn btn-exit" onClick={onClose}>
                  閉じる
                </button>
              )}
            </div>
          </>
        ) : (
          <>
            <div style={{ marginBottom: '12px' }}>読み込み中...</div>
            {onClose && (
              <button type="button" class="btn btn-sm btn-exit" onClick={onClose}>
                閉じる
              </button>
            )}
          </>
        )}
      </div>
    </div>
  );
}

/** 動的 import によるモーダル遅延読み込み・エラー復旧・フォーカストラップを共通生成する */
export function createLazyModal<P extends object>(
  loader: () => Promise<ComponentType<P>>,
  opts: LazyModalOptions<P>
): ComponentType<P> {
  return createLazyComponent(loader, opts, LazyModalFallback);
}

/** 読み込み状態は表示ごとに管理し、取得済みのコンポーネントだけを再利用する。 */
export function createLazyComponent<P extends object>(
  loader: () => Promise<ComponentType<P>>,
  opts: LazyModalOptions<P>,
  Fallback: ComponentType<LazyFallbackProps>
): ComponentType<P> {
  let cached: ComponentType<P> | null = null;
  const {
    errorMessage,
    loadingLabel = 'モーダルを読み込み中',
    errorLabel = 'モーダル読み込みエラー',
    getCloseHandler,
  } = opts;

  return function LazyWrapper(props: P) {
    const [Comp, setComp] = useState<ComponentType<P> | null>(() => cached);
    const [loadError, setLoadError] = useState<string | null>(null);

    useLayoutEffect(() => {
      if (Comp || loadError) return;
      let alive = true;
      void loader()
        .then((Loaded) => {
          cached = Loaded;
          if (alive) setComp(() => Loaded);
        })
        .catch(() => {
          if (alive) setLoadError(errorMessage);
        });
      return () => {
        alive = false;
      };
    }, [Comp, loadError]);

    const onClose = getCloseHandler?.(props);

    if (loadError) {
      return (
        <Fallback
          key="error"
          mode="error"
          ariaLabel={errorLabel}
          errorMessage={loadError}
          onRetry={() => setLoadError(null)}
          onClose={onClose}
        />
      );
    }

    if (!Comp) {
      return (
        <Fallback
          key="loading"
          mode="loading"
          ariaLabel={loadingLabel}
          onClose={onClose}
        />
      );
    }

    return <Comp {...props} />;
  };
}
