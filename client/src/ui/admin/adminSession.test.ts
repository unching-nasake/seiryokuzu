import { expect, it, vi } from 'vitest';
import { ApiError } from '../../shared/api';
import { clearIfUnauthorized, loadAccountsWithFactions, runCommittedAdminMutation } from './adminSession';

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
  '管理APIが%dを返す場合に公開APIを呼ばず、最新の要求の認証エラーだけ反映する（最新 %s）',
  async (status, current, count) => {
    const clear = vi.fn();
    const loadFactions = vi.fn();
    const result = loadAccountsWithFactions(Promise.reject(new ApiError(status, '')), loadFactions, () => current, clear);
    expect(await result).toBeNull();
    expect(loadFactions).not.toHaveBeenCalled();
    expect(clear).toHaveBeenCalledTimes(count);
  }
);

it('旧形式の一覧だけに公開APIを使い、公開APIの401や古い要求で管理セッションを変更しない', async () => {
  const clear = vi.fn();
  const fallback = vi.fn().mockResolvedValueOnce([]).mockRejectedValueOnce(new ApiError(401, 'public'));
  const legacy = Promise.resolve({ accounts: [] });
  const current = Promise.resolve({ accounts: [], factions: [] });
  const load = (response: typeof legacy, active = true) =>
    loadAccountsWithFactions(response, fallback, () => active, clear);
  expect(await load(current)).toEqual({ accounts: [], factions: [] });
  expect(await load(legacy, false)).toBeNull();
  expect(fallback).not.toHaveBeenCalled();
  expect(await load(legacy)).toEqual({ accounts: [], factions: [] });
  expect(await load(legacy)).toBeNull();
  expect(clear).not.toHaveBeenCalled();
});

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
