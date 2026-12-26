import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import type { AdminDebugAccount, AdminStatus } from '../../shared/protocol';
import type { AdminDebugTabProps } from './AdminDebugTab';
import { AdminPage } from '../AdminPage';
import { DebugPanel } from '../DebugPanel';
import { adminBoardScope, PendingAdminOperationsContext, usePendingAdminOperations } from './pendingAdminOperations';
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

it.each(['401', '切替', 'SSE切替'])('503から復旧したら停止したSSEだけ再接続し、%sと離脱で受信を終了する', async reason => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  vi.stubGlobal('EventSource', Stream);
  const me = vi.spyOn(api, 'adminMe').mockResolvedValue({ logout_id: 'old' } as AdminStatus);
  const props = {
    activeTab: 'players' as const, isAuthed: true, sessionId: 'old', onlineUsersOpen: true, debugAccounts: [],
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
    if (reason === 'SSE切替') {
      act(() => {
        second.dispatchEvent(new MessageEvent('online_users', {
          data: JSON.stringify({ logout_id: 'new', online_user_ids: [9] }),
        }));
      });
    } else {
      if (reason === '401') me.mockRejectedValueOnce(new ApiError(401, 'expired'));
      else me.mockResolvedValueOnce({ logout_id: 'new' } as AdminStatus);
      await poll();
    }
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
    gameTitleInput: string;
    onChangeGameTitleInput: (value: string) => void;
    onSaveGameTitle: (e: Event) => Promise<void>;
    onCreateDbBackup: () => Promise<void>;
    onTick: () => Promise<void>;
    onCaptureTimelapse: () => Promise<void>;
    tickLookupOnly?: boolean;
    dbBackupRotationWarning: string | null;
    dbBackupCanRetryRotation: boolean;
  }) => null),
  login: vi.fn((_props: { onRetry: () => void }) => null),
  debug: vi.fn((_props: AdminDebugTabProps) => null),
}));
vi.mock('./AdminMapTab', () => ({ AdminMapTab: forms.map }));
vi.mock('./AdminLoginView', () => ({ AdminLoginView: forms.login }));
vi.mock('./AdminDebugTab', () => ({ AdminDebugTab: forms.debug }));

it('定期更新中も詳細を開いたままにし、同じシーズンで盤面が変わったら同じIDの選択を引き継がない', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  Object.assign(doc, { querySelector: () => null });
  const status = { logout_id: 'active', season_id: 1, entity_generation: 'first',
    map_params: { width: 250, height: 250 } } as AdminStatus;
  const account = { id: 1, username: 'player-A', faction_id: 0, is_online: false, ap: 25,
    max_ap: 100, created_at: '2026-12-01T00:00:00Z', last_disconnected_at: null } as AdminDebugAccount;
  const me = vi.spyOn(api, 'adminMe').mockResolvedValue(status);
  const first = { accounts: [account], factions: [], season_id: 1, entity_generation: 'first' };
  const list = vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(first);
  const publicList = vi.spyOn(api, 'listFactions').mockResolvedValue([]);
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const button = (prefix: string) => doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent.startsWith(prefix))[0];
  const poll = () => act(async () => { await vi.advanceTimersByTimeAsync(15_000); });
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    act(() => button('プレイヤー').click());
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(doc.body.textContent).toContain('player-A');
    act(() => button('詳細').click());
    expect(doc.body.textContent).toContain('登録日時');
    let finish!: (value: typeof first) => void;
    list.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await poll();
    expect(doc.body.textContent).toContain('登録日時');
    await act(async () => { finish(first); });
    expect(doc.body.textContent).toContain('登録日時');
    expect(publicList).not.toHaveBeenCalled();
    me.mockResolvedValue({ ...status, entity_generation: 'second' });
    list.mockClear().mockResolvedValue({ ...first, accounts: [{ ...account, username: 'player-B' }], entity_generation: 'second' });
    await poll();
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(list).toHaveBeenCalledOnce();
    expect(doc.body.textContent).toContain('player-B');
    expect(doc.body.textContent).not.toContain('player-A');
    expect(doc.body.textContent).not.toContain('登録日時');
    // 別タブを表示中も盤面を切り替えたら古い一覧とその未完了の要求を失効させる。
    let rejectOld!: (err: Error) => void;
    list.mockImplementationOnce(() => new Promise((_, reject) => { rejectOld = reject; }));
    await poll();
    act(() => button('マップ・進行').click());
    me.mockResolvedValue({ ...status, entity_generation: 'third' });
    list.mockClear().mockResolvedValue({ ...first, accounts: [], entity_generation: 'third' });
    await poll();
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(list).toHaveBeenCalledOnce();
    await act(async () => { rejectOld(new ApiError(401, '旧盤面')); });
    expect(button('プレイヤー').textContent).toContain('(0)');
  } finally {
    act(() => render(null, root));
  }
});

it('引き継ぎでIP制限の解消に削除を促さず、一覧と実行前の確認に両者の購読解除を示す', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  const confirm = vi.fn((_message: string) => false);
  vi.stubGlobal('confirm', confirm);
  Object.assign(doc, { querySelector: () => null });
  const board = { season_id: 1, entity_generation: 'one' };
  vi.spyOn(api, 'adminMe').mockResolvedValue({
    ...board, logout_id: 'active', map_params: { width: 250, height: 250 },
  } as AdminStatus);
  const accounts = ['元プレイヤー', '再登録プレイヤー'].map((username, index) => ({
    id: index + 1, username, faction_id: 0, ap: 20, max_ap: 100, last_disconnected_at: null,
  } as AdminDebugAccount));
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ ...board, accounts, factions: [] });
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const merge = vi.spyOn(api, 'adminMergeUser').mockRejectedValue(new Error('未承認'));
  const click = (prefix: string) => act(async () => {
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent.startsWith(prefix))[0].click();
    await vi.advanceTimersByTimeAsync(0);
  });
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await click('プレイヤー');
    await click('引き継ぎ');
    expect(doc.body.textContent).toContain('アカウントを削除しても解除されません');
    await click('再登録プレイヤー');
    expect(doc.body.textContent).toContain('プッシュ通知の購読も解除');
    await click('引き継ぎを実行');
    const message = confirm.mock.lastCall![0];
    expect(message).toContain('元プレイヤー (ID: 1)');
    expect(message).toContain('再登録プレイヤー (ID: 2)');
    expect(message).toContain('両アカウントは全端末でログアウト');
    expect(message).toContain('プッシュ通知の購読も解除');
    expect(merge).not.toHaveBeenCalled();
  } finally {
    act(() => render(null, root));
  }
});

it('一覧が先に別シーズンへ切り替わったら見出しの確認まで操作を止め、遅い旧応答を無視する', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  Object.assign(doc, { querySelector: () => null });
  const status = { logout_id: 'active', season_id: 1, entity_generation: 'first',
    map_params: { width: 250, height: 250 } } as AdminStatus;
  const account = { id: 1, username: 'old-player', faction_id: 0, is_online: false, ap: 25,
    max_ap: 100, created_at: '2026-12-01T00:00:00Z', last_disconnected_at: null } as AdminDebugAccount;
  const me = vi.spyOn(api, 'adminMe').mockResolvedValue(status);
  const first = { accounts: [account], factions: [], season_id: 1, entity_generation: 'first', logout_id: 'active' };
  const list = vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(first);
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const click = (prefix: string) => act(async () => {
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent.startsWith(prefix))[0].click();
    await vi.advanceTimersByTimeAsync(0);
  });
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    act(() => forms.map.mock.lastCall![0].onChangeGameTitleInput('編集中'));
    await click('プレイヤー');
    expect(doc.body.textContent).toContain('old-player');
    let old!: (me: AdminStatus) => void;
    me.mockImplementationOnce(() => new Promise(resolve => { old = resolve; }));
    await act(async () => { await vi.advanceTimersByTimeAsync(15_000); });

    const next = { season_id: 2, entity_generation: 'second' };
    list.mockClear().mockResolvedValue({ ...first, ...next, accounts: [{ ...account, username: 'new-player' }] });
    let fresh!: (me: AdminStatus) => void;
    me.mockImplementationOnce(() => new Promise(resolve => { fresh = resolve; }));
    await click('更新');
    expect(doc.body.textContent).not.toContain('old-player');
    expect(doc.body.textContent).not.toContain('new-player');
    expect(doc.body.textContent).toContain('読み込み中');
    await act(async () => { fresh({ ...status, ...next }); });
    expect(doc.body.textContent).toContain('シーズン #2');
    expect(doc.body.textContent).toContain('new-player');
    await act(async () => { old(status); });
    expect(doc.body.textContent).toContain('シーズン #2');
    expect(list).toHaveBeenCalledOnce();

    list.mockResolvedValue({ ...first, entity_generation: 'third' });
    me.mockRejectedValueOnce(new ApiError(503, '再取得失敗'));
    await click('更新');
    expect(doc.body.textContent).toContain('一覧の取得に失敗');
    expect(doc.body.textContent).not.toContain('new-player');
    expect(doc.body.textContent).not.toContain('old-player');
    await click('マップ・進行');
    expect(forms.map.mock.lastCall![0].gameTitleInput).toBe('編集中');
    forms.login.mockClear();
    list.mockResolvedValue({ ...first, logout_id: 'other-session' });
    await click('プレイヤー');
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(forms.login).toHaveBeenCalled();
    expect(doc.body.textContent).not.toContain('old-player');
  } finally {
    act(() => render(null, root));
  }
});

it('手動撮影が盤面切替で拒否されたら最新状態を表示し、次の操作でだけ新世代を送る', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  Object.assign(doc, { querySelector: () => null });
  const status = { logout_id: 'active', season_id: 1, entity_generation: 'first',
    map_params: { width: 250, height: 250 } } as AdminStatus;
  const me = vi.spyOn(api, 'adminMe').mockResolvedValue(status);
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ accounts: [], factions: [] });
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const capture = vi.spyOn(api, 'adminCaptureTimelapse')
    .mockRejectedValueOnce(new ApiError(409, '撮影対象の切替'))
    .mockResolvedValue({ ok: true, tick_number: 2 });
  const shoot = () => act(async () => { await forms.map.mock.lastCall![0].onCaptureTimelapse(); });
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    me.mockResolvedValue({ ...status, entity_generation: 'second' });
    await shoot();
    expect(capture).toHaveBeenCalledOnce();
    expect(capture).toHaveBeenLastCalledWith('first', expect.any(String));
    expect(doc.body.textContent).toContain('撮影対象の切替');
    await shoot();
    expect(capture).toHaveBeenLastCalledWith('second', expect.any(String));
    expect(doc.body.textContent).toContain('Tick #2');
  } finally {
    act(() => render(null, root));
  }
});

it('全員APの確認時点の盤面・人数・上限を送信し、競合後は最新の対象を再確認する', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  const confirm = vi.fn(() => true);
  vi.stubGlobal('confirm', confirm);
  Object.assign(doc, { querySelector: () => null });
  const status = { dev_mode: true, logout_id: 'active', entity_generation: 'first',
    effective_max_ap: 100, map_params: { width: 250, height: 250 } } as AdminStatus;
  const me = vi.spyOn(api, 'adminMe').mockResolvedValue(status);
  const list = vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({
    accounts: [{ id: 1 }], entity_generation: 'first',
  } as Awaited<ReturnType<typeof api.adminDebugListAccounts>>);
  vi.spyOn(api, 'listFactions').mockResolvedValue([]);
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const grant = vi.spyOn(api, 'adminDebugGrantAp')
    .mockRejectedValueOnce(new ApiError(409, '対象変更'))
    .mockRejectedValueOnce(new ApiError(0, '応答なし'))
    .mockResolvedValueOnce({ ok: true, updated_count: 2, ap: 200, replayed: true })
    .mockResolvedValue({ ok: true, updated_count: 2, ap: 200 });
  const debug = () => forms.debug.mock.lastCall![0];
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await act(async () => {
      doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'デバッグ')[0].click();
    });
    me.mockResolvedValue({ ...status, entity_generation: 'second', effective_max_ap: 200 });
    list.mockResolvedValue({
      accounts: [{ id: 1 }, { id: 2 }], entity_generation: 'second',
    } as Awaited<ReturnType<typeof api.adminDebugListAccounts>>);
    await act(async () => { await debug().onGrantAllAp(); });
    expect(confirm).toHaveBeenLastCalledWith(expect.stringContaining('1人'));
    expect(grant).toHaveBeenLastCalledWith(expect.objectContaining({
      entity_generation: 'first', expected_user_count: 1, expected_max_ap: 100, amount: 100,
    }));
    expect(grant).toHaveBeenCalledOnce();
    await act(async () => { await debug().onGrantAllAp(); });
    expect(confirm).toHaveBeenLastCalledWith(expect.stringContaining('2人'));
    expect(grant).toHaveBeenLastCalledWith(expect.objectContaining({
      entity_generation: 'second', expected_user_count: 2, expected_max_ap: 200, amount: 200,
    }));
    const op = grant.mock.calls[1][0].operation_id;
    expect(op).toBeTruthy();
    expect(op).not.toBe(grant.mock.calls[0][0].operation_id);
    await act(async () => { await debug().onGrantAllAp(); });
    expect(confirm).toHaveBeenLastCalledWith(expect.stringContaining('前回'));
    expect(grant.mock.calls[2][0].operation_id).toBe(op);
    expect(doc.body.textContent).toContain('前回のAP設定');
    await act(async () => { await debug().onGrantAllAp(); });
    expect(grant.mock.calls[3][0].operation_id).not.toBe(op);
  } finally {
    act(() => render(null, root));
  }
});

it('タイトル保存の応答が遅れても送信後に入力した下書きは消さない', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  Object.assign(doc, { querySelector: () => null });
  vi.spyOn(api, 'adminMe').mockResolvedValue({ logout_id: 'active', game_title: '最初',
    map_params: { width: 250, height: 250 } } as AdminStatus);
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ accounts: [], factions: [] });
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  let finish!: () => void;
  vi.spyOn(api, 'adminUpdateGameTitle').mockImplementation(() => new Promise(resolve => {
    finish = () => resolve({ ok: true, game_title: '送信' });
  }));
  const map = () => forms.map.mock.lastCall![0];
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    act(() => map().onChangeGameTitleInput('送信'));
    act(() => { void map().onSaveGameTitle(new Event('submit')); });
    act(() => map().onChangeGameTitleInput('次の案'));
    await act(async () => { finish(); });
    expect(map().gameTitleInput).toBe('次の案');
  } finally {
    act(() => render(null, root));
  }
});

it('タイトルの競合後は入力を保ち、上書きの確認を得た最新タイトルだけを編集元として再送する', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  Object.assign(doc, { querySelector: () => null });
  const confirm = vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true);
  vi.stubGlobal('confirm', confirm);
  const status = { logout_id: 'active', game_title: '最初',
    map_params: { width: 250, height: 250 } } as AdminStatus;
  vi.spyOn(api, 'adminMe').mockResolvedValueOnce(status).mockResolvedValue({ ...status, game_title: '別画面' });
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ accounts: [], factions: [] });
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const save = vi.spyOn(api, 'adminUpdateGameTitle')
    .mockRejectedValueOnce(new ApiError(409, '編集が競合しました', 'config_conflict'))
    .mockResolvedValue({ ok: true, game_title: '変更案' });
  const map = () => forms.map.mock.lastCall![0];
  const submit = () => act(async () => { await map().onSaveGameTitle(new Event('submit')); });
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    act(() => map().onChangeGameTitleInput('変更案'));
    await submit();
    expect(save).toHaveBeenCalledWith('変更案', '最初');
    expect(map().gameTitleInput).toBe('変更案');
    await submit();
    expect(confirm).toHaveBeenLastCalledWith(expect.stringContaining('「別画面」'));
    expect(save).toHaveBeenCalledOnce();
    await submit();
    expect(save).toHaveBeenLastCalledWith('変更案', '別画面');
    act(() => map().onChangeGameTitleInput('次の案'));
    await submit();
    expect(confirm).toHaveBeenCalledTimes(2);
    expect(save).toHaveBeenLastCalledWith('次の案', '変更案');
  } finally {
    act(() => render(null, root));
  }
});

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
  const me = vi.spyOn(api, 'adminMe').mockImplementation(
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
    // バックグラウンドからの復帰などで取得が重なり、古い401が後着しても破棄する。
    let rejectOld!: (err: Error) => void;
    me.mockImplementationOnce(() => new Promise((_, reject) => { rejectOld = reject; }))
      .mockResolvedValueOnce({ logout_id: 'old', online_user_count: 5 } as AdminStatus);
    await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
    await act(async () => { rejectOld(new ApiError(401, '古い応答')); });
    expect(props.clearAdminSession).not.toHaveBeenCalled();
    expect(setStatus).toHaveBeenLastCalledWith(expect.objectContaining({ online_user_count: 5 }));
  } finally {
    act(() => render(null, root));
  }
});

it('再起動後も永続世代とシーズンが一致する管理操作だけを照合する', () => {
  const key = adminBoardScope('s2-b0123456789abcdef-m4-e7');
  expect(adminBoardScope('s2-b1123456789abcdef-m0-e7')).toEqual(key);
  expect(adminBoardScope('s2-b1123456789abcdef-m0-e8')).not.toEqual(key);
  expect(adminBoardScope('s3-b1123456789abcdef-m0-e7')).not.toEqual(key);
  expect(adminBoardScope('s2-binvalid-m0-e7')).not.toEqual(key);
});

it('地図から管理画面を開いて再認証し、戻っても結果不明のAP・手動Tickを同じIDで照合する', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  vi.stubGlobal('confirm', () => true);
  Object.assign(doc, { querySelector: () => null });
  const board = { admin_id: 'admin', season_id: 1, entity_generation: 'one' };
  const account = { id: 7, username: 'player', ap: 50, max_ap: 100 } as AdminDebugAccount;
  const list = { ...board, accounts: [account], factions: [] };
  vi.spyOn(api, 'adminDebugListAccounts')
    .mockResolvedValueOnce({ ...list, logout_id: 'first' })
    .mockResolvedValue({ ...list, logout_id: 'second' });
  vi.spyOn(api, 'adminMe').mockResolvedValue({
    ...board, logout_id: 'second', phase: 'active', tick_number: 6,
    map_params: { width: 250, height: 250 },
  } as AdminStatus);
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  const grant = vi.spyOn(api, 'adminDebugGrantAp')
    .mockRejectedValueOnce(new ApiError(0, '応答なし'))
    .mockRejectedValueOnce(new ApiError(401, '再認証'))
    .mockResolvedValue({ ok: true, ap: 60, updated_count: 1, replayed: true });
  const tick = vi.spyOn(api, 'adminTriggerTick')
    .mockRejectedValueOnce(new ApiError(0, '応答なし'))
    .mockResolvedValue({ replayed: true, tick_number: 6, promoted_cores: 0, expired_old_cores: 0,
      changed_cell_count: 0, newly_extinct_factions: [] });
  const seed = vi.spyOn(api, 'adminDebugSeedFactions')
    .mockRejectedValueOnce(new ApiError(0, '応答なし'))
    .mockResolvedValueOnce({ ok: true, created_count: 2, placed_cores: 2, factions: [], replayed: true })
    .mockResolvedValue({ ok: true, created_count: 2, placed_cores: 2, factions: [], replayed: false });
  function Routes({ admin }: { admin: boolean }) {
    const value = usePendingAdminOperations();
    return h(PendingAdminOperationsContext.Provider, { value }, admin
      ? h(AdminPage, { onBackToMap: vi.fn() })
      : h(DebugPanel, {
          currentUser: account as unknown as Parameters<typeof DebugPanel>[0]['currentUser'],
          seasonId: 1, currentPhase: 'active', tickNumber: 5, devMode: true,
          onSwitchUser: vi.fn(), onRefresh: vi.fn(), onOpenAdmin: vi.fn(), onToast: vi.fn(),
        }));
  }
  const open = async (admin: boolean) => {
    act(() => render(h(Routes, { admin }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  };
  const click = (label: string) => act(async () => {
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0].click();
    await vi.advanceTimersByTimeAsync(0);
  });
  try {
    await open(false);
    await click('Tick実行');
    await click('+10 AP');
    await click('+10 AP');
    expect(doc.body.textContent).toContain('管理者ログインが必要');
    await open(true);
    await act(async () => { await forms.map.mock.lastCall![0].onTick(); });
    expect(tick.mock.calls[1][0]).toBe(tick.mock.calls[0][0]);
    expect(tick.mock.calls[1][1]?.expected_tick_number).toBe(5);
    await open(false);
    await click('+10 AP');
    expect(grant.mock.calls[2][0].operation_id).toBe(grant.mock.calls[0][0].operation_id);
    await click('+10 AP');
    expect(grant.mock.calls[3][0].operation_id).not.toBe(grant.mock.calls[0][0].operation_id);
    // 勢力生成: 応答喪失 -> 管理画面と地図を往復 -> 同じ操作IDで照合再生 -> 明示的な追加生成は新ID
    await click('+2勢力生成');
    expect(seed).toHaveBeenCalledTimes(1);
    const firstSeedOpId = seed.mock.calls[0][0].operation_id;
    expect(firstSeedOpId).toBeTruthy();
    await open(true);
    await open(false);
    await click('+2勢力生成');
    expect(seed).toHaveBeenCalledTimes(2);
    expect(seed.mock.calls[1][0].operation_id).toBe(firstSeedOpId);
    expect(seed.mock.calls[1][0].lookup_only).toBe(true);
    await click('+2勢力生成');
    expect(seed).toHaveBeenCalledTimes(3);
    expect(seed.mock.calls[2][0].operation_id).not.toBe(firstSeedOpId);
    // 画面Aの成功がBの照会より遅れても、Bの503後にCで同じIDを使用する。
    for (const capture of [false, true]) {
      let finish!: () => void;
      let fail!: () => void;
      const first = new Promise<void>(resolve => { finish = resolve; });
      const second = new Promise<never>((_, reject) => { fail = () => reject(new ApiError(503, '停止中')); });
      const shoot = vi.spyOn(api, 'adminCaptureTimelapse');
      if (capture) {
        shoot.mockImplementationOnce(async () => { await first; return { ok: true, tick_number: 6 }; })
          .mockImplementationOnce(() => second).mockResolvedValue({ ok: true, tick_number: 6, replayed: true });
      } else {
        seed.mockClear().mockImplementationOnce(async () => {
          await first;
          return { ok: true, created_count: 2, placed_cores: 2, factions: [] };
        }).mockImplementationOnce(() => second);
      }
      const run = async () => {
        await open(!capture);
        await open(capture);
        if (capture) { void forms.map.mock.lastCall![0].onCaptureTimelapse(); }
        else await click('+2勢力生成');
      };
      await run();
      await run();
      await act(async () => { finish(); await vi.advanceTimersByTimeAsync(0); });
      await act(async () => { fail(); await vi.advanceTimersByTimeAsync(0); });
      await run();
      const ids = capture ? shoot.mock.calls.map(call => call[1]) : seed.mock.calls.map(call => call[0].operation_id);
      expect(ids).toHaveLength(3);
      expect(new Set(ids).size).toBe(1);
      shoot.mockRestore();
    }
    // 確定直後の再取得で失効し、実行結果を表示できなかった場合も再認証後に照合する。
    await open(true);
    forms.login.mockClear();
    vi.mocked(api.adminMe).mockRejectedValueOnce(new ApiError(401, '期限切れ'));
    tick.mockResolvedValueOnce({ tick_number: 7, promoted_cores: 0, expired_old_cores: 0,
      changed_cell_count: 0, newly_extinct_factions: [] });
    await act(async () => { await forms.map.mock.lastCall![0].onTick(); });
    expect(forms.login).toHaveBeenCalled();
    await act(async () => { await forms.login.mock.lastCall![0].onRetry(); });
    await act(async () => { await forms.map.mock.lastCall![0].onTick(); });
    expect(tick.mock.calls[3][0]).toBe(tick.mock.calls[2][0]);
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
    phase: 'active',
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

    // 定期Tickとの競合は状態だけ再取得し、編集途中の入力と拒否理由を残す。
    act(() => map().onChangeSeedInput('9182'));
    act(() => map().onChangeGameTitleInput('編集中のタイトル'));
    triggerTick.mockRejectedValueOnce(new ApiError(409, '定期更新を待ってください', 'scheduled_tick_pending'));
    await act(async () => { await map().onTick(); });
    expect(map().seedInput).toBe('9182');
    expect(map().gameTitleInput).toBe('編集中のタイトル');
    expect(doc.body.textContent).toContain('定期更新を待ってください');
    expect(triggerTick.mock.lastCall?.[1]).toMatchObject({ expected_tick_number: 5 });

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
      return { ...tickResult(6), replayed: true };
    });
    await act(async () => { await map().onTick(); });
    expect(doc.body.textContent).toContain('実行済みのTick');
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

    // 最終回の応答喪失後に凍結を検出した場合は、元のIDと確認内容で照合だけ許可する。
    triggerTick.mockRejectedValueOnce(new ApiError(0, '応答なし'));
    await act(async () => { await map().onTick(); });
    const lastOpId = triggerTick.mock.lastCall![0];
    me.mockResolvedValue({
      ...baseStatus, logout_id: 'sess-3', admin_id: 'admin-b', phase: 'frozen', tick_number: 6,
    });
    await act(async () => { await vi.advanceTimersByTimeAsync(15_000); });
    expect(map().tickLookupOnly).toBe(true);
    triggerTick.mockResolvedValueOnce({ ...tickResult(6), replayed: true });
    await act(async () => { await map().onTick(); });
    expect(confirmMock.mock.lastCall?.[0]).toContain('新しいTickは実行しません');
    expect(triggerTick).toHaveBeenLastCalledWith(lastOpId, expect.objectContaining({
      expected_tick_number: 5, lookup_only: true,
    }));
    expect(map().tickLookupOnly).toBe(false);
  } finally {
    act(() => render(null, root));
  }
});

it('オンライン通知の盤面世代が管理一覧と合わないときは行単位更新をせず一覧を再同期する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  vi.stubGlobal('EventSource', Stream);

  const loadDebugAccounts = vi.fn(async () => {});
  const setDebugAccounts = vi.fn();
  const setStatus = vi.fn();
  const statusBoardRef = { current: 'gen-1' as string | null };
  const snapshotRef: { current: import('./useAdminLiveStatus').AdminOnlineSnapshot } = {
    current: { seq: 0, onlineCount: 0, onlineIds: new Set<number>(), receivedAtUnix: 0 },
  };
  const accounts: AdminDebugAccount[] = [
    { id: 1, username: 'alice', is_online: false, last_disconnected_unix: 100 } as unknown as AdminDebugAccount,
  ];

  function Harness() {
    useAdminLiveStatus({
      activeTab: 'players',
      isAuthed: true,
      sessionId: 'sess-1',
      onlineUsersOpen: false,
      debugAccounts: accounts,
      mountedRef: { current: true },
      busyRef: { current: false },
      statusGenRef: { current: 1 },
      statusBoardRef,
      latestOnlineSnapshotRef: snapshotRef,
      matchesSession: () => true,
      setStatus,
      setDebugAccounts,
      setOnlineUsersLiveSignal: vi.fn(),
      setNowUnix: vi.fn(),
      loadDebugAccounts,
      clearAdminSession: vi.fn(),
    });
    return null;
  }

  act(() => render(h(Harness, {}), root));
  const es = Stream.instances[Stream.instances.length - 1];

  // 新通知 (gen-2) が旧一覧 (gen-1) 表示中に届いた場合: 行更新せず再同期のみ行う
  act(() => {
    es.dispatchEvent(
      new MessageEvent('online_users', {
        data: JSON.stringify({
          logout_id: 'sess-1',
          entity_generation: 'gen-2',
          online_user_count: 1,
          online_user_ids: [1],
        }),
      })
    );
  });
  expect(setDebugAccounts).not.toHaveBeenCalled();
  expect(setStatus).not.toHaveBeenCalled();
  expect(loadDebugAccounts).toHaveBeenCalledTimes(1);
  expect(snapshotRef.current.entityGeneration).toBe('gen-2');

  // 一覧が gen-2 に更新された後に同じ gen-2 通知が来た場合: 行更新する
  statusBoardRef.current = 'gen-2';
  act(() => {
    es.dispatchEvent(
      new MessageEvent('online_users', {
        data: JSON.stringify({
          logout_id: 'sess-1',
          entity_generation: 'gen-2',
          online_user_count: 1,
          online_user_ids: [1],
        }),
      })
    );
  });
  expect(setDebugAccounts).toHaveBeenCalledTimes(1);
  expect(setStatus).toHaveBeenCalledTimes(1);

  // 旧通知 (gen-1) が新一覧 (gen-2) 表示中に届いた場合: 行更新せず再同期のみ
  setDebugAccounts.mockClear();
  setStatus.mockClear();
  vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 5000);
  act(() => {
    es.dispatchEvent(
      new MessageEvent('online_users', {
        data: JSON.stringify({
          logout_id: 'sess-1',
          entity_generation: 'gen-1',
          online_user_count: 0,
          online_user_ids: [],
        }),
      })
    );
  });
  expect(setDebugAccounts).not.toHaveBeenCalled();
  expect(setStatus).not.toHaveBeenCalled();
  expect(loadDebugAccounts).toHaveBeenCalledTimes(2);

  act(() => render(null, root));
});
