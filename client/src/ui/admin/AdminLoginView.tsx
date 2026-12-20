export interface AdminLoginViewProps {
  checking: boolean;
  onRetry: () => void;
  loginId: string;
  loginPass: string;
  busy: boolean;
  notice: { text: string; kind: 'ok' | 'warn' | 'err' } | null;
  loginErr: string;
  onBackToMap: () => void;
  onChangeLoginId: (value: string) => void;
  onChangeLoginPass: (value: string) => void;
  onSubmit: (e: Event) => void | Promise<void>;
}

export function AdminLoginView({
  checking,
  onRetry,
  loginId,
  loginPass,
  busy,
  notice,
  loginErr,
  onBackToMap,
  onChangeLoginId,
  onChangeLoginPass,
  onSubmit,
}: AdminLoginViewProps) {
  if (checking) {
    return (
      <div class="admin-shell">
        <div class="admin-login-card">認証状態を確認中...</div>
      </div>
    );
  }

  return (
    <div class="admin-shell">
      <div class="admin-login-card">
        <div class="modal-header">
          <h2>勢力図 — 管理者ログイン</h2>
          <button class="btn btn-sm" onClick={onBackToMap}>
            マップへ戻る
          </button>
        </div>
        <p style={{ fontSize: '12px', color: 'var(--text-muted)', marginBottom: '14px' }}>
          管理者アカウントの ID とパスワードを入力してログインしてください。
        </p>
        <form onSubmit={onSubmit}>
          <div class="form-field">
            <label htmlFor="admin-login-id">管理者 ID</label>
            <input
              id="admin-login-id"
              class="input"
              required
              autoFocus
              autoComplete="username"
              placeholder="管理者 ID を入力"
              value={loginId}
              onInput={(e) => onChangeLoginId((e.target as HTMLInputElement).value)}
            />
          </div>
          <div class="form-field">
            <label htmlFor="admin-login-password">パスワード</label>
            <input
              id="admin-login-password"
              class="input"
              type="password"
              required
              autoComplete="current-password"
              placeholder="パスワードを入力"
              value={loginPass}
              onInput={(e) => onChangeLoginPass((e.target as HTMLInputElement).value)}
            />
          </div>
          {notice && (
            <div
              class={`admin-alert ${notice.kind === 'ok' ? 'admin-alert-ok' : 'admin-alert-err'}`}
              style={{ marginBottom: '12px' }}
            >
              {notice.text}
              <button type="button" class="btn btn-sm" disabled={busy} onClick={onRetry}>
                認証状態を再確認
              </button>
            </div>
          )}
          {loginErr && (
            <div class="admin-alert admin-alert-err" style={{ marginBottom: '12px' }}>
              {loginErr}
            </div>
          )}
          <button class="btn btn-primary" style={{ width: '100%' }} type="submit" disabled={busy}>
            ログイン
          </button>
        </form>
      </div>
    </div>
  );
}
