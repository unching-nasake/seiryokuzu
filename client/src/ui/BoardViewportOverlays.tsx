import { GlContextStatus, isGlContextBlocked } from './hooks/glContextGuard';

/** WebGL2 が利用できない場合のフォールバック案内画面 */
export function WebGlUnsupportedView({ glError }: { glError: string }) {
  return (
    <div class="admin-shell">
      <div class="admin-login-card" style={{ maxWidth: '460px', textAlign: 'center' }}>
        <h2 style={{ marginBottom: '12px', color: '#fca5a5' }}>WebGL2 を利用できません</h2>
        <p style={{ fontSize: '13px', color: 'var(--text-muted)', lineHeight: 1.7, marginBottom: '16px' }}>
          勢力図のマップ描画には WebGL2 対応ブラウザおよびハードウェアアクセラレーションが必要です。
        </p>
        <div class="admin-alert admin-alert-err" style={{ marginBottom: '16px', fontSize: '12px' }}>
          {glError}
        </div>
        <button class="btn btn-primary" onClick={() => window.location.reload()}>
          再読み込み
        </button>
      </div>
    </div>
  );
}

export interface BoardViewportOverlaysProps {
  glContextStatus: GlContextStatus;
  workerStartupError?: string | null;
  boardLoaded: boolean;
  timelapseMode: boolean;
  metadataError: string | null;
  onRetryMetadata: () => void;
  allowToolbarInteraction?: boolean;
  onSkipToNextKeyframe?: (() => void) | null;
}

/** GPU コンテキスト喪失・初回読込・メタデータ取得エラー時にマップ上へ表示するオーバーレイ */
export function BoardViewportOverlays({
  glContextStatus,
  workerStartupError = null,
  boardLoaded,
  timelapseMode,
  metadataError,
  onRetryMetadata,
  allowToolbarInteraction = false,
  onSkipToNextKeyframe = null,
}: BoardViewportOverlaysProps) {
  if (isGlContextBlocked(glContextStatus)) {
    return (
      <div class="board-loading-overlay is-interactive" role="alert" aria-live="assertive">
        <div style={{ textAlign: 'center', maxWidth: '400px', padding: '16px' }}>
          <p style={{ color: '#fca5a5', marginBottom: '12px', fontSize: '13px' }}>
            {glContextStatus === 'lost'
              ? 'マップの描画が一時的に中断されました。自動復旧を待機しています…'
              : 'マップの描画を復元できませんでした。ページを再読み込みしてください。'}
          </p>
          <button
            type="button"
            class="btn btn-primary btn-sm"
            onClick={() => window.location.reload()}
          >
            ページを再読み込み
          </button>
        </div>
      </div>
    );
  }

  if (workerStartupError) {
    return (
      <div class="board-loading-overlay is-interactive" role="alert" aria-live="assertive">
        <div
          class="board-loading-error-card"
          style={{ textAlign: 'center', maxWidth: '400px', padding: '16px' }}
        >
          <p style={{ color: '#fca5a5', marginBottom: '12px', fontSize: '13px' }}>
            {workerStartupError}
          </p>
          <button
            type="button"
            class="btn btn-primary btn-sm"
            onClick={() => window.location.reload()}
          >
            ページを再読み込み
          </button>
        </div>
      </div>
    );
  }

  if (!((!boardLoaded && !timelapseMode) || Boolean(metadataError))) {
    return null;
  }

  const overlayClass = metadataError
    ? allowToolbarInteraction
      ? 'board-loading-overlay is-frame-error'
      : 'board-loading-overlay is-interactive'
    : 'board-loading-overlay';

  return (
    <div class={overlayClass} aria-live="polite">
      {metadataError ? (
        <div
          class="board-loading-error-card"
          style={{ textAlign: 'center', maxWidth: '380px', padding: '16px' }}
        >
          <p style={{ color: '#fca5a5', marginBottom: '10px', fontSize: '13px' }}>{metadataError}</p>
          <div style={{ display: 'flex', gap: '8px', justifyContent: 'center', flexWrap: 'wrap' }}>
            <button type="button" class="btn btn-primary btn-sm" onClick={onRetryMetadata}>
              再試行
            </button>
            {onSkipToNextKeyframe && (
              <button
                type="button"
                class="btn btn-gold btn-sm"
                onClick={onSkipToNextKeyframe}
              >
                次の全量フレームへ
              </button>
            )}
            <button
              type="button"
              class="btn btn-sm"
              onClick={() => window.location.reload()}
            >
              ページを再読み込み
            </button>
          </div>
        </div>
      ) : (
        <>
          <div class="board-loading-spinner" />
          <span>盤面を読み込み中...</span>
        </>
      )}
    </div>
  );
}
