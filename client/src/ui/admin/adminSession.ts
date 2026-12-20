import { api, ApiError } from '../../shared/api';

// 表示中のログアウト対象は、明示的に再確認するまで差し替えない。
export function checkAdminSession(expected: string | null, received: string, onChanged: () => void) {
  if (expected && expected === received) return true;
  onChanged();
  return false;
}

export function isAdminSessionError(err: unknown): boolean {
  return err instanceof ApiError &&
    (err.status === 401 || (err.status === 409 && err.code === 'admin_session_changed'));
}

/** AP付与・手動Tickの応答喪失後、再照合が認証やレート制限で阻まれても操作IDを維持する。 */
export function isUncertainAdminOperation(err: unknown, retrying = false): boolean {
  if (!(err instanceof ApiError) || err.status < 400 || err.status >= 500) return true;
  if (err.status === 408 || err.status === 499) return true;
  return retrying && (err.status === 429 || err.status === 403 || isAdminSessionError(err));
}

export function clearIfUnauthorized(err: unknown, clearAdminSession: () => void): boolean {
  if (!isAdminSessionError(err)) return false;
  clearAdminSession();
  return true;
}

// 一覧と同じ時点の勢力情報を使う。旧形式の場合だけ公開APIで補う。
export async function loadAccountsWithFactions(
  admin: ReturnType<typeof api.adminDebugListAccounts>,
  loadFactions: typeof api.listFactions,
  current: () => boolean,
  clear: () => void
) {
  const accounts = await admin.catch(err => {
    if (current()) clearIfUnauthorized(err, clear);
    return null;
  });
  if (!accounts || !current()) return null;
  const factions = Array.isArray(accounts.factions)
    ? accounts.factions
    : await loadFactions().catch(() => null);
  return factions && current() ? { ...accounts, factions } : null;
}

/**
 * 管理操作の確定結果と、その後の状態再取得を分離して実行する。
 * 確定直後に旧状態を失効させ、再取得失敗時に操作自体が失敗したように扱わない。
 */
export async function runCommittedAdminMutation<T>(opts: {
  commit: () => Promise<T>;
  onCommitted: (result: T) => void;
  refresh: () => Promise<void>;
  onCommitError: (err: unknown) => Promise<void> | void;
  onRefreshError: (result: T, err: unknown) => void;
}): Promise<boolean> {
  let result: T;
  try {
    result = await opts.commit();
  } catch (err) {
    await opts.onCommitError(err);
    return false;
  }
  opts.onCommitted(result);
  try {
    await opts.refresh();
  } catch (err) {
    opts.onRefreshError(result, err);
  }
  return true;
}
