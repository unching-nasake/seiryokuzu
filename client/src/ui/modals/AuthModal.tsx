import { useEffect, useRef, useState } from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { formatAp } from '../../shared/apFormat';
import { api } from '../../shared/api';
import { USERNAME_MAX_LEN, USERNAME_MIN_LEN, UserProfile } from '../../shared/protocol';
import { loadTurnstileApi } from '../../shared/turnstile';

export function usernameError(username: string, registering: boolean): string | null {
  const len = Array.from(username.trim()).length;
  if (registering) {
    if (len < USERNAME_MIN_LEN || len > USERNAME_MAX_LEN) {
      return `ユーザー名は${USERNAME_MIN_LEN}〜${USERNAME_MAX_LEN}文字で入力してください`;
    }
  } else if (len === 0) {
    return 'ユーザー名を入力してください';
  }
  return null;
}

export function passwordError(password: string, registering: boolean): string | null {
  if (registering && Array.from(password).length < 8) {
    return 'パスワードは8文字以上で入力してください';
  }
  if (new TextEncoder().encode(password).length > 128) {
    return 'パスワードはUTF-8で128バイト以下にしてください';
  }
  return null;
}

export interface AuthModalProps {
  inviteRequired?: boolean;
  turnstileSiteKey?: string | null;
  registrationPolicyStatus?: 'loading' | 'ready' | 'error';
  onRetryRegistrationPolicy?: () => void;
  onBusyChange?: (busy: boolean) => void;
  onClose: () => void;
  authGenRef?: { current: number };
  onAuthSuccess: (user: UserProfile) => void;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

export function AuthModal({
  inviteRequired = false,
  turnstileSiteKey = null,
  registrationPolicyStatus = 'ready',
  onRetryRegistrationPolicy,
  onBusyChange,
  onClose,
  authGenRef, onAuthSuccess,
  onToast,
}: AuthModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const [isRegister, setIsRegister] = useState(true);
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [inviteCode, setInviteCode] = useState('');
  const [turnstileToken, setTurnstileToken] = useState<string | null>(null);
  const [turnstileError, setTurnstileError] = useState<string | null>(null);
  const [turnstileRetrySeq, setTurnstileRetrySeq] = useState(0);
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const mountedRef = useRef(true);
  const submittingRef = useRef(false);
  const onBusyChangeRef = useRef(onBusyChange);
  onBusyChangeRef.current = onBusyChange;
  const turnstileContainerRef = useRef<HTMLDivElement>(null);
  const turnstileWidgetIdRef = useRef<string | null>(null);
  const registrationPolicyReady = registrationPolicyStatus === 'ready';
  const turnstileActive = isRegister && registrationPolicyReady && Boolean(turnstileSiteKey);
  const usernameLen = Array.from(username.trim()).length;
  const usernameCounterClass =
    usernameLen > USERNAME_MAX_LEN
      ? 'char-counter is-over-limit'
      : usernameLen >= USERNAME_MAX_LEN
        ? 'char-counter is-at-limit'
        : 'char-counter';

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      onBusyChangeRef.current?.(false);
    };
  }, []);

  useEffect(() => {
    if (!turnstileActive || !turnstileSiteKey) {
      setTurnstileToken(null);
      setTurnstileError(null);
      return;
    }
    let cancelled = false;
    setTurnstileToken(null);
    setTurnstileError(null);

    loadTurnstileApi()
      .then((ts) => {
        if (cancelled || !turnstileContainerRef.current) return;
        const widgetId = ts.render(turnstileContainerRef.current, {
          sitekey: turnstileSiteKey,
          theme: 'dark',
          callback: (token: string) => {
            if (cancelled || !mountedRef.current) return;
            setTurnstileToken(token);
            setTurnstileError(null);
          },
          'expired-callback': () => {
            if (cancelled || !mountedRef.current) return;
            setTurnstileToken(null);
            setTurnstileError('人間確認の有効期限が切れました。もう一度確認してください');
          },
          'error-callback': () => {
            if (cancelled || !mountedRef.current) return;
            setTurnstileToken(null);
            setTurnstileError('人間確認の読み込みに失敗しました。再読み込みをお試しください');
          },
        });
        turnstileWidgetIdRef.current = widgetId;
      })
      .catch((err: unknown) => {
        if (cancelled || !mountedRef.current) return;
        setTurnstileToken(null);
        setTurnstileError(
          err instanceof Error ? err.message : '人間確認の読み込みに失敗しました'
        );
      });

    return () => {
      cancelled = true;
      const widgetId = turnstileWidgetIdRef.current;
      turnstileWidgetIdRef.current = null;
      if (widgetId && window.turnstile) {
        try {
          window.turnstile.remove(widgetId);
        } catch {
          // 既に破棄済みの場合は無視
        }
      }
    };
  }, [turnstileActive, turnstileSiteKey, turnstileRetrySeq]);

  const submit = async (e: Event) => {
    e.preventDefault();
    if (submittingRef.current) return;
    if (isRegister && !registrationPolicyReady) {
      setErrorMsg(
        registrationPolicyStatus === 'error'
          ? '登録条件を取得できませんでした。再試行してから登録してください'
          : '登録条件を確認しています。しばらくお待ちください'
      );
      return;
    }
    const nameError = usernameError(username, isRegister);
    if (nameError) {
      setErrorMsg(nameError);
      return;
    }
    const error = passwordError(password, isRegister);
    if (error) {
      setErrorMsg(error);
      return;
    }
    if (turnstileActive && !turnstileToken) {
      setErrorMsg('人間確認（Turnstile）を完了してから登録してください');
      return;
    }
    const generation = authGenRef?.current;
    submittingRef.current = true;
    onBusyChangeRef.current?.(true);
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = isRegister
        ? await api.register(
            username,
            password,
            inviteRequired ? inviteCode : undefined,
            turnstileActive ? (turnstileToken ?? undefined) : undefined
          )
        : await api.login(username, password);
      // 認証成功後はアンマウント済みでもセッション状態と WebSocket 再接続を必ず反映する
      if (generation !== authGenRef?.current) return;
      onAuthSuccess(res.user);
      onToast(
        isRegister ? `アカウントを作成しました（初期 ${formatAp(res.user.ap)} AP）` : 'ログインしました',
        'success'
      );
      if (mountedRef.current) {
        onClose();
      }
    } catch (err) {
      if (generation !== authGenRef?.current) return;
      const msg = (err as Error).message;
      if (mountedRef.current) {
        setErrorMsg(msg);
        // Turnstile トークンは使い切りのため、エラー時はリセットして再試行可能にする
        if (turnstileActive) {
          setTurnstileToken(null);
          if (turnstileWidgetIdRef.current && window.turnstile) {
            try {
              window.turnstile.reset(turnstileWidgetIdRef.current);
            } catch {
              // リセット失敗時はウィジェットを再マウントして復旧する
              setTurnstileRetrySeq((s) => s + 1);
            }
          } else {
            setTurnstileRetrySeq((s) => s + 1);
          }
        }
      } else {
        onToast(msg, 'error');
      }
    } finally {
      submittingRef.current = false;
      onBusyChangeRef.current?.(false);
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  return (
    <div class="modal-backdrop" onClick={() => { if (!busy) onClose(); }}>
      <div ref={cardRef} class="modal-card" role="dialog" aria-modal="true" aria-labelledby="auth-modal-title" tabIndex={-1} style={{ maxWidth: '400px' }} onClick={(e) => e.stopPropagation()}>
        <div class="modal-header">
          <h2 id="auth-modal-title">{isRegister ? '新規アカウント作成' : 'ログイン'}</h2>
          <button type="button" class="btn btn-sm btn-exit" onClick={onClose} disabled={busy}>
            閉じる
          </button>
        </div>

        <form onSubmit={submit}>
          <div class="form-field">
            <div class="form-field-label-row">
              <label htmlFor="auth-username">
                {isRegister ? `ユーザー名（${USERNAME_MIN_LEN}〜${USERNAME_MAX_LEN}文字）` : 'ユーザー名'}
              </label>
              {isRegister && (
                <span class={usernameCounterClass} aria-live="polite">
                  {usernameLen} / {USERNAME_MAX_LEN}
                </span>
              )}
            </div>
            <input
              id="auth-username"
              class="input"
              required
              autoFocus
              autoComplete="username"
              disabled={busy}
              value={username}
              onInput={(e) => setUsername((e.target as HTMLInputElement).value)}
            />
          </div>
          <div class="form-field">
            <label htmlFor="auth-password">{isRegister ? 'パスワード（8文字以上、UTF-8で128バイト以下）' : 'パスワード（UTF-8で128バイト以下）'}</label>
            <input
              id="auth-password"
              class="input"
              type="password"
              required
              autoComplete={isRegister ? 'new-password' : 'current-password'}
              disabled={busy}
              value={password}
              onInput={(e) => setPassword((e.target as HTMLInputElement).value)}
            />
          </div>
          {isRegister && !registrationPolicyReady && (
            <div class="form-field">
              <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                <span class="form-error" role="alert" style={{ margin: 0 }}>
                  {registrationPolicyStatus === 'error'
                    ? '登録条件を取得できませんでした。再試行してください'
                    : '登録条件を確認しています...'}
                </span>
                {registrationPolicyStatus === 'error' && onRetryRegistrationPolicy && (
                  <button
                    type="button"
                    class="btn btn-sm"
                    disabled={busy}
                    onClick={() => onRetryRegistrationPolicy()}
                  >
                    再試行
                  </button>
                )}
              </div>
            </div>
          )}
          {isRegister && registrationPolicyReady && inviteRequired && (
            <div class="form-field">
              <label htmlFor="auth-invite-code">招待コード</label>
              <input
                id="auth-invite-code"
                class="input"
                type="text"
                required
                autoComplete="off"
                maxLength={128}
                disabled={busy}
                value={inviteCode}
                onInput={(e) => setInviteCode((e.target as HTMLInputElement).value)}
                placeholder="管理者から共有された招待コード"
              />
            </div>
          )}
          {turnstileActive && (
            <div class="form-field">
              <div ref={turnstileContainerRef} style={{ minHeight: '65px' }} />
              {turnstileError && (
                <div style={{ display: 'flex', alignItems: 'center', gap: '8px', marginTop: '6px' }}>
                  <span class="form-error" role="alert" style={{ margin: 0 }}>
                    {turnstileError}
                  </span>
                  <button
                    type="button"
                    class="btn btn-sm"
                    disabled={busy}
                    onClick={() => setTurnstileRetrySeq((s) => s + 1)}
                  >
                    再読み込み
                  </button>
                </div>
              )}
            </div>
          )}
          {errorMsg && (
            <div class="form-error" role="alert">
              {errorMsg}
            </div>
          )}
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginTop: '14px' }}>
            <button
              type="button"
              class="btn btn-sm"
              disabled={busy}
              onClick={() => {
                if (busy) return;
                setIsRegister(!isRegister);
                setErrorMsg(null);
              }}
            >
              {isRegister ? 'ログインへ切替' : '新規登録へ切替'}
            </button>
            <button
              type="submit"
              class="btn btn-primary"
              disabled={
                busy ||
                (isRegister && !registrationPolicyReady) ||
                (turnstileActive && !turnstileToken)
              }
            >
              {isRegister ? '登録して開始' : 'ログイン'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
