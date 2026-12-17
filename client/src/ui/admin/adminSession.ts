import { ApiError } from '../../shared/api';

// 表示中のログアウト対象は、明示的に再確認するまで差し替えない。
export function checkAdminSession(expected: string | null, received: string, onChanged: () => void) {
  if (expected && expected === received) return true;
  onChanged();
  return false;
}

export function clearIfUnauthorized(err: unknown, clearAdminSession: () => void): boolean {
  if (!(err instanceof ApiError)) return false;
  if (err.status !== 401 && !(err.status === 409 && err.code === 'admin_session_changed')) {
    return false;
  }
  clearAdminSession();
  return true;
}

// 公開APIの失敗や遅延にかかわらず、管理APIの401は対象セッションに即時反映する。
export async function loadAdminAndPublic<A, P>(
  admin: Promise<A>,
  publicData: Promise<P>,
  current: () => boolean,
  clear: () => void
): Promise<[A, P] | null> {
  const checked = admin.catch(err => {
    if (current()) clearIfUnauthorized(err, clear);
    throw err;
  });
  return Promise.all([checked, publicData]).catch(() => null);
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
