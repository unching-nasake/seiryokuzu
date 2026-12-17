import { expect, it, vi } from 'vitest';
import { ApiError } from '../../shared/api';
import { clearIfUnauthorized, loadAdminAndPublic, runCommittedAdminMutation } from './adminSession';

it('管理操作は401またはadmin_session_changedの409でセッションを消去する', () => {
  const clear = vi.fn();
  for (const err of [
    new Error('offline'),
    new ApiError(403, ''),
    new ApiError(409, 'conflict', 'other_conflict'),
    new ApiError(429, ''),
    new ApiError(503, ''),
  ]) {
    expect(clearIfUnauthorized(err, clear)).toBe(false);
  }
  expect(clear).not.toHaveBeenCalled();
  expect(clearIfUnauthorized(new ApiError(401, ''), clear)).toBe(true);
  expect(clearIfUnauthorized(new ApiError(409, 'changed', 'admin_session_changed'), clear)).toBe(true);
  expect(clear).toHaveBeenCalledTimes(2);
});

it.each([[401, true, 1], [401, false, 0], [503, true, 0]] as const)(
  '公開APIの先行失敗後に管理APIが%dを返す（同じセッション %s）',
  async (status, current, count) => {
    const clear = vi.fn();
    let reject!: (err: Error) => void;
    const admin = new Promise<never>((_, fail) => { reject = fail; });
    const result = loadAdminAndPublic(admin, Promise.reject(new Error('offline')), () => current, clear);
    expect(await result).toBeNull();
    reject(new ApiError(status, ''));
    await Promise.resolve();
    expect(clear).toHaveBeenCalledTimes(count);
  }
);

it('runCommittedAdminMutation は確定成功後の再取得失敗を操作失敗と分離し、確定直後に失効を実行する', async () => {
  const order: string[] = [];
  const onCommitError = vi.fn();
  const onRefreshError = vi.fn();

  const ok = await runCommittedAdminMutation({
    commit: async () => {
      order.push('commit');
      return { ok: true, phase: 'frozen' };
    },
    onCommitted: () => {
      order.push('invalidate');
    },
    refresh: async () => {
      order.push('refresh');
      throw new ApiError(503, '一時的な再取得失敗');
    },
    onCommitError,
    onRefreshError,
  });

  expect(ok).toBe(true);
  expect(order).toEqual(['commit', 'invalidate', 'refresh']);
  expect(onCommitError).not.toHaveBeenCalled();
  expect(onRefreshError).toHaveBeenCalledOnce();
});

it('runCommittedAdminMutation は確定自体が失敗した場合は失効も再取得も呼ばない', async () => {
  const onCommitted = vi.fn();
  const refresh = vi.fn();
  const onCommitError = vi.fn();
  const onRefreshError = vi.fn();

  const ok = await runCommittedAdminMutation({
    commit: async () => {
      throw new ApiError(500, '再生成失敗');
    },
    onCommitted,
    refresh,
    onCommitError,
    onRefreshError,
  });

  expect(ok).toBe(false);
  expect(onCommitted).not.toHaveBeenCalled();
  expect(refresh).not.toHaveBeenCalled();
  expect(onRefreshError).not.toHaveBeenCalled();
  expect(onCommitError).toHaveBeenCalledOnce();
});
