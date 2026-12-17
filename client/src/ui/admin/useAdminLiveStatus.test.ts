import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import type { AdminStatus } from '../../shared/protocol';
import { AdminPage } from '../AdminPage';
import { FakeDocument } from '../testFakeDom';
import { checkAdminSession } from './adminSession';
import { useAdminLiveStatus } from './useAdminLiveStatus';

class Stream extends EventTarget {
  static CLOSED = 2;
  static instances: Stream[] = [];
  readyState = 1;
  close = vi.fn(() => { this.readyState = Stream.CLOSED; });
  constructor() {
    super();
    Stream.instances.push(this);
  }
  online() {
    this.dispatchEvent(new MessageEvent('online_users', { data: '{"online_user_ids":[4]}' }));
  }
}

afterEach(() => {
  Stream.instances = [];
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it.each(['401', '切替'])('503から復旧したら停止したSSEだけ再接続し、%sと離脱で受信を終了する', async reason => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  vi.stubGlobal('EventSource', Stream);
  const me = vi.spyOn(api, 'adminMe').mockResolvedValue({ logout_id: 'old' } as AdminStatus);
  const props = {
    activeTab: 'players' as const, isAuthed: true, onlineUsersOpen: true, debugAccounts: [],
    mountedRef: { current: true }, busyRef: { current: false }, statusGenRef: { current: 0 },
    matchesSession: (status: AdminStatus): boolean =>
      checkAdminSession('old', status.logout_id, props.clearAdminSession),
    setStatus: vi.fn(), setDebugAccounts: vi.fn(), setOnlineUsersLiveSignal: vi.fn(),
    setNowUnix: vi.fn(), loadDebugAccounts: vi.fn(), clearAdminSession: vi.fn(() => {
      props.isAuthed = false;
      props.statusGenRef.current++;
      render(h(Host, {}), root);
    }),
  };
  function Host() {
    useAdminLiveStatus(props);
    return null;
  }
  const poll = () => act(async () => { await vi.advanceTimersByTimeAsync(15_000); });
  try {
    act(() => render(h(Host, {}), root));
    const [first] = Stream.instances;
    first.readyState = Stream.CLOSED;
    me.mockRejectedValueOnce(new ApiError(503, 'temporary'));
    await poll();
    expect(props.clearAdminSession).not.toHaveBeenCalled();
    expect(Stream.instances).toHaveLength(1);
    await poll();
    expect(Stream.instances).toHaveLength(2);
    const second = Stream.instances[1];
    first.online();
    expect(props.setOnlineUsersLiveSignal).not.toHaveBeenCalled();
    second.online();
    expect(props.setOnlineUsersLiveSignal).toHaveBeenCalledOnce();
    await poll();
    second.readyState = 0;
    await poll();
    expect(Stream.instances).toHaveLength(2);
    props.setStatus.mockClear();
    props.loadDebugAccounts.mockClear();
    if (reason === '401') me.mockRejectedValueOnce(new ApiError(401, 'expired'));
    else me.mockResolvedValueOnce({ logout_id: 'new' } as AdminStatus);
    await poll();
    expect(props.setStatus).not.toHaveBeenCalled();
    expect(props.loadDebugAccounts).not.toHaveBeenCalled();
    expect(props.clearAdminSession).toHaveBeenCalledOnce();
    expect(second.close).toHaveBeenCalled();
    props.isAuthed = true;
    act(() => render(h(Host, {}), root));
    expect(Stream.instances).toHaveLength(3);
  } finally {
    act(() => render(null, root));
  }
  const last = Stream.instances[2];
  expect(last.close).toHaveBeenCalled();
  last.online();
  expect(props.setOnlineUsersLiveSignal).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
});

const forms = vi.hoisted(() => ({
  map: vi.fn((_props: {
    seedInput: string;
    onChangeSeedInput: (value: string) => void;
    onCreateDbBackup: () => Promise<void>;
    onTick: () => Promise<void>;
    dbBackupRotationWarning: string | null;
    dbBackupCanRetryRotation: boolean;
  }) => null),
  login: vi.fn((_props: { onRetry: () => void }) => null),
}));
vi.mock('./AdminMapTab', () => ({ AdminMapTab: forms.map }));
vi.mock('./AdminLoginView', () => ({ AdminLoginView: forms.login }));

it('同一セッションの更新ではシードを保ち、別セッションの再確認後には空欄に戻す', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  Object.assign(doc, { querySelector: () => null });
  const status = { logout_id: 'old', map_params: { width: 250, height: 250 } } as AdminStatus;
  const me = vi.spyOn(api, 'adminMe').mockResolvedValue(status);
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ accounts: [] });
  vi.spyOn(api, 'listFactions').mockResolvedValue([]);
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const map = () => forms.map.mock.lastCall![0];
  const poll = () => act(async () => { await vi.advanceTimersByTimeAsync(15_000); });
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(me).toHaveBeenCalledOnce();
    expect(forms.map).toHaveBeenCalled();
    act(() => map().onChangeSeedInput('12345'));
    await poll();
    expect(map().seedInput).toBe('12345');
    me.mockResolvedValue({ ...status, logout_id: 'new' });
    forms.login.mockClear();
    await poll();
    expect(forms.login).toHaveBeenCalled();
    await act(async () => { forms.login.mock.lastCall![0].onRetry(); });
    expect(map().seedInput).toBe('');
  } finally {
    act(() => render(null, root));
  }
});

it('未確定コピーには保存先の案内を示し、自動整理見送りでも作成成功時に警告と再試行を解除する', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  Object.assign(doc, { querySelector: () => null });
  const status = { logout_id: 'old', map_params: { width: 250, height: 250 } } as AdminStatus;
  vi.spyOn(api, 'adminMe').mockResolvedValue(status);
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ accounts: [] });
  vi.spyOn(api, 'listFactions').mockResolvedValue([]);
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const map = () => forms.map.mock.lastCall![0];
  const created = { ok: true, backup: { filename: 'test.db', size_bytes: 1024, modified_unix: 1 } };
  const switchDir = '事前作成した別の保存先へ切り替えてください';
  vi.spyOn(api, 'adminCreateDbBackup')
    .mockResolvedValueOnce({ ...created, partial: true, partial_reason: 'protection_commit_failed', warning: switchDir })
    .mockRejectedValueOnce(new ApiError(500, '未確定のコピーが残る可能性があります', 'backup_post_publish_failed'))
    .mockResolvedValueOnce({ ...created, partial: true, partial_reason: 'rotation_failed', can_retry_rotation: true })
    .mockResolvedValueOnce({ ...created, auto_prune_applied: false, auto_prune_skipped_reason: '手動整理が必要です' });
  const create = () => act(async () => { await map().onCreateDbBackup(); });
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await create();
    expect(map().dbBackupRotationWarning).toContain(switchDir);
    expect(map().dbBackupRotationWarning).not.toContain('新規作成');
    expect(map().dbBackupCanRetryRotation).toBe(false);
    await create();
    expect(map().dbBackupRotationWarning).toContain('未確定のコピー');
    await create();
    expect(map().dbBackupCanRetryRotation).toBe(true);
    await create();
    expect(map().dbBackupRotationWarning).toBeNull();
    expect(map().dbBackupCanRetryRotation).toBe(false);
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('取得開始後に新しいSSEを受信した場合、古いadminMe結果でオンライン人数が巻き戻らない', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  vi.stubGlobal('EventSource', Stream);

  let resolveMe!: (value: AdminStatus) => void;
  vi.spyOn(api, 'adminMe').mockImplementation(
    () =>
      new Promise<AdminStatus>((resolve) => {
        resolveMe = resolve;
      })
  );

  const setStatus = vi.fn();
  const props = {
    activeTab: 'map' as const,
    isAuthed: true,
    onlineUsersOpen: false,
    debugAccounts: [],
    mountedRef: { current: true },
    busyRef: { current: false },
    statusGenRef: { current: 0 },
    matchesSession: () => true,
    setStatus,
    setDebugAccounts: vi.fn(),
    setOnlineUsersLiveSignal: vi.fn(),
    setNowUnix: vi.fn(),
    loadDebugAccounts: vi.fn(),
    clearAdminSession: vi.fn(),
  };
  function Host() {
    useAdminLiveStatus(props);
    return null;
  }

  try {
    act(() => render(h(Host, {}), root));
    // 15秒ポーリングで adminMe 取得を開始（まだ解決しない）
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    // 取得中に新しい SSE (online_user_count=3, ids=[1,2,3]) を受信
    const stream = Stream.instances[0];
    act(() => {
      stream.dispatchEvent(
        new MessageEvent('online_users', {
          data: JSON.stringify({ online_user_count: 3, online_user_ids: [1, 2, 3] }),
        })
      );
    });
    setStatus.mockClear();

    // 古い online_user_count=1 を持つ adminMe 応答が遅れて到着
    await act(async () => {
      resolveMe({ logout_id: 'old', online_user_count: 1 } as AdminStatus);
      await Promise.resolve();
    });

    expect(setStatus).toHaveBeenCalledWith(
      expect.objectContaining({ logout_id: 'old', online_user_count: 3 })
    );
  } finally {
    act(() => render(null, root));
  }
});

it('AdminPageの手動Tickは初回拒否・結果不明後429・結果不明後401再認証で同一管理者/対象だけ元IDを照合し別対象へ引き継がない', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  const confirmMock = vi.fn((_msg?: string) => true);
  vi.stubGlobal('confirm', confirmMock);
  Object.assign(doc, { querySelector: () => null });

  const baseStatus = {
    logout_id: 'sess-1',
    authenticated: true,
    admin_id: 'admin-a',
    season_id: 1,
    entity_generation: 's1-b01-m0-e1',
    tick_number: 5,
    map_params: { width: 250, height: 250 },
  } as AdminStatus;

  const me = vi.spyOn(api, 'adminMe').mockResolvedValue(baseStatus);
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ accounts: [] });
  vi.spyOn(api, 'listFactions').mockResolvedValue([]);
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));

  const sentOpIds: string[] = [];
  const triggerTick = vi.spyOn(api, 'adminTriggerTick');
  const map = () => forms.map.mock.lastCall![0];
  const tickResult = (tick: number) => ({
    tick_number: tick,
    promoted_cores: 1,
    expired_old_cores: 0,
    changed_cell_count: 2,
    newly_extinct_factions: [],
  });

  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(forms.map).toHaveBeenCalled();

    // 1. 初回の明確な拒否(403): 操作IDは保持されない
    triggerTick.mockImplementationOnce(async (opId) => {
      sentOpIds.push(opId ?? '');
      throw new ApiError(403, '凍結フェーズ');
    });
    await act(async () => { await map().onTick(); });
    expect(sentOpIds).toHaveLength(1);

    // 2. 次の実行は別IDで開始し、504(結果不明) -> 429(再確認) -> 401(再確認) でも元のIDを維持
    triggerTick.mockImplementationOnce(async (opId) => {
      sentOpIds.push(opId ?? '');
      throw new ApiError(504, 'Gateway Timeout');
    });
    await act(async () => { await map().onTick(); });
    const uncertainOpId = sentOpIds[1];
    expect(uncertainOpId).not.toBe(sentOpIds[0]);

    triggerTick.mockImplementationOnce(async (opId) => {
      sentOpIds.push(opId ?? '');
      throw new ApiError(429, 'レート制限');
    });
    await act(async () => { await map().onTick(); });
    expect(sentOpIds[2]).toBe(uncertainOpId);
    expect(confirmMock.mock.lastCall?.[0]).toContain('同じ操作IDで再確認・再試行します');

    triggerTick.mockImplementationOnce(async (opId) => {
      sentOpIds.push(opId ?? '');
      throw new ApiError(401, 'セッション失効');
    });
    forms.login.mockClear();
    await act(async () => { await map().onTick(); });
    expect(sentOpIds[3]).toBe(uncertainOpId);
    // 401 で画面はログイン画面へ初期化され、自動再実行はされない
    expect(forms.login).toHaveBeenCalled();
    expect(sentOpIds).toHaveLength(4);

    // 3. 同じ管理者(admin-a)・同じシーズン(1)で再認証すると、手動実行時に元のIDで照合される
    me.mockResolvedValue({ ...baseStatus, logout_id: 'sess-2' });
    await act(async () => { await forms.login.mock.lastCall![0].onRetry(); });
    expect(sentOpIds).toHaveLength(4); // 自動再実行されない

    triggerTick.mockImplementationOnce(async (opId) => {
      sentOpIds.push(opId ?? '');
      return tickResult(6);
    });
    await act(async () => { await map().onTick(); });
    expect(confirmMock.mock.lastCall?.[0]).toContain('同じ操作IDで再確認・再試行します');
    expect(sentOpIds[4]).toBe(uncertainOpId);

    // 4. 確定後の意図した次の実行は新IDで発行される
    triggerTick.mockImplementationOnce(async (opId) => {
      sentOpIds.push(opId ?? '');
      throw new ApiError(504, 'Gateway Timeout');
    });
    await act(async () => { await map().onTick(); });
    const nextUncertainOpId = sentOpIds[5];
    expect(nextUncertainOpId).not.toBe(uncertainOpId);

    // 5. 401後に別の管理者(admin-b)で再認証した場合は元のIDを引き継がない
    triggerTick.mockImplementationOnce(async (opId) => {
      sentOpIds.push(opId ?? '');
      throw new ApiError(401, 'セッション失効');
    });
    forms.login.mockClear();
    await act(async () => { await map().onTick(); });
    expect(forms.login).toHaveBeenCalled();

    me.mockResolvedValue({ ...baseStatus, logout_id: 'sess-3', admin_id: 'admin-b' });
    await act(async () => { await forms.login.mock.lastCall![0].onRetry(); });
    triggerTick.mockImplementationOnce(async (opId) => {
      sentOpIds.push(opId ?? '');
      return tickResult(7);
    });
    await act(async () => { await map().onTick(); });
    expect(confirmMock.mock.lastCall?.[0]).not.toContain('同じ操作IDで再確認・再試行します');
    expect(sentOpIds[7]).not.toBe(nextUncertainOpId);
  } finally {
    act(() => render(null, root));
  }
});
