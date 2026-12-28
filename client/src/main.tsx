import { Component, type ComponentChildren, render } from 'preact';
import './styles.css';
import { handleVitePreloadError } from './shared/preloadRecovery';
import { App } from './ui/App';

// 操作中は状態を保持して各UIの再試行・戻るを優先し、安全な初回起動時のみ同一ビルド・チャンクで1回だけ自動復旧する
window.addEventListener('vite:preloadError', (event) => {
  handleVitePreloadError({
    event: event as Event & { payload?: unknown },
  });
});

interface ErrorBoundaryState {
  error: Error | null;
}

class AppErrorBoundary extends Component<{ children: ComponentChildren }, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error) {
    console.error('Uncaught UI error:', error);
  }

  render() {
    if (this.state.error) {
      return (
        <div class="admin-shell">
          <div class="admin-login-card" style={{ maxWidth: '480px', textAlign: 'center' }}>
            <h2 style={{ marginBottom: '12px', color: '#fca5a5' }}>画面の表示中にエラーが発生しました</h2>
            <p style={{ fontSize: '13px', color: 'var(--text-muted)', lineHeight: 1.7, marginBottom: '16px' }}>
              予期しない描画エラーが発生したため、画面を継続できませんでした。ページを再読み込みしてください。
            </p>
            <div
              class="admin-alert admin-alert-err"
              style={{ marginBottom: '16px', fontSize: '12px', wordBreak: 'break-word' }}
            >
              {this.state.error.message || '不明なエラー'}
            </div>
            <button
              type="button"
              class="btn btn-primary"
              onClick={() => window.location.reload()}
            >
              ページを再読み込み
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

render(
  <AppErrorBoundary>
    <App />
  </AppErrorBoundary>,
  document.getElementById('app')!
);
// 静的依存を含めて初回描画が完了するまで HTML の復旧導線を残す。
document.getElementById('startup')?.remove();
