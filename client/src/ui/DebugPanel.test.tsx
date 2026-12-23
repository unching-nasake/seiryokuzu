import { render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { api, ApiError, getActiveAdminSessionId } from '../shared/api';
import { DebugPanel } from './DebugPanel';
import { FakeDocument } from './testFakeDom';

const testPlayer = { id: 7, username: 'tester', ap: 20, max_ap: 100 } as
  Awaited<ReturnType<typeof api.adminDebugListAccounts>>['accounts'][number];
const initialList = { accounts: [testPlayer], season_id: 1, entity_generation: 'first' };

it('管理者ログイン前もパネルを表示し、認証後は最小化しても再展開できる', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const onOpenAdmin = vi.fn();
  const button = (label: string) =>
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0];
  vi.spyOn(api, 'adminDebugListAccounts')
    .mockRejectedValueOnce(new ApiError(401, '未ログイン'))
    .mockResolvedValue({ accounts: [] });
  try {
    act(() => render(
      <DebugPanel currentUser={null} seasonId={1} currentPhase="active" devMode
        onSwitchUser={vi.fn()} onRefresh={vi.fn()} onOpenAdmin={onOpenAdmin} onToast={vi.fn()} />,
      root
    ));
    expect(button('Tick実行')).toBeUndefined();
    await act(async () => { await Promise.resolve(); });
    button('管理画面でログイン').click();
    expect(onOpenAdmin).toHaveBeenCalledOnce();
    expect(button('Tick実行')).toBeUndefined();
    await act(async () => { button('更新').click(); });
    expect(button('Tick実行')).toBeDefined();
    expect(button('終了')).toBeUndefined();
    act(() => button('最小化').click());
    expect(button('×')).toBeUndefined();
    const collapsedPanel = doc.body.findAll(el => el.tagName === 'ASIDE')[0];
    expect(collapsedPanel.className).toContain('debug-panel-collapsed');
    expect(collapsedPanel.childNodes).toHaveLength(1);
    expect(button('展開')).toBeDefined();
    expect(button('展開').getAttribute('aria-label')).toBe('デバッグパネルを展開');
    expect(doc.body.findAll(el => el.className.includes('debug-badge'))).toHaveLength(0);
    expect(doc.body.findAll(el => el.className.includes('debug-player-summary'))).toHaveLength(0);
    await act(async () => { button('展開').click(); });
    expect(button('Tick実行')).toBeDefined();
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('セッション切替を検出したら一覧を閉じ、同じ管理者・盤面で再確認した場合だけAP操作を再照合する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const button = (label: string) => doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0];
  const click = (label: string) => act(async () => {
    button(label).click();
    for (let i = 0; i < 6; i++) await Promise.resolve();
  });
  const user = { id: 7, username: 'tester', ap: 20, max_ap: 100 } as Parameters<typeof DebugPanel>[0]['currentUser'];
  const list = { ...initialList, admin_id: 'admin', logout_id: 'old' };
  const read = vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(list);
  const grant = vi.spyOn(api, 'adminDebugGrantAp')
    .mockRejectedValueOnce(new ApiError(408, '応答なし'))
    .mockRejectedValueOnce(new ApiError(409, '切替', 'admin_session_changed'))
    .mockRejectedValueOnce(new ApiError(499, '応答なし'))
    .mockResolvedValue({ ok: true, updated_count: 1, ap: 30 });
  try {
    await act(async () => render(
      <DebugPanel currentUser={user} seasonId={1} currentPhase="active" devMode
        onSwitchUser={vi.fn()} onRefresh={vi.fn()} onOpenAdmin={vi.fn()} onToast={vi.fn()} />, root
    ));
    await act(async () => { await Promise.resolve(); });
    expect(getActiveAdminSessionId()).toBe('old');
    await click('+10 AP');
    const opId = grant.mock.calls[0][0].operation_id;
    await click('+10 AP');
    expect(grant.mock.calls[1][0].operation_id).toBe(opId);
    expect(getActiveAdminSessionId()).toBeNull();
    expect(button('+10 AP')).toBeUndefined();
    read.mockResolvedValue({ ...list, logout_id: 'new' });
    await click('更新');
    expect(getActiveAdminSessionId()).toBe('new');
    await click('+10 AP');
    expect(grant.mock.calls[2][0].operation_id).toBe(opId);
    read.mockResolvedValue({ ...list, logout_id: 'new', entity_generation: 'new-board' });
    await click('更新');
    await click('+10 AP');
    expect(grant.mock.calls[3][0].operation_id).not.toBe(opId);
    expect(grant.mock.calls[3][0].entity_generation).toBe('new-board');
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
  expect(getActiveAdminSessionId()).toBeNull();
});

it.each(['401', '成功'])('一覧で再認証した後に旧AP操作の%sが届いても、新しい認証と表示を保つ', async outcome => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const button = (label: string) => doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0];
  const click = (label: string) => act(async () => {
    button(label).click();
    for (let i = 0; i < 6; i++) await Promise.resolve();
  });
  const list = vi.spyOn(api, 'adminDebugListAccounts')
    .mockResolvedValueOnce({ ...initialList, admin_id: 'a', logout_id: 'old' })
    .mockRejectedValueOnce(new ApiError(401, '期限切れ'))
    .mockResolvedValue({ ...initialList, admin_id: 'b', logout_id: 'new' });
  let complete!: () => void;
  vi.spyOn(api, 'adminDebugGrantAp').mockImplementationOnce(() => new Promise((resolve, reject) => {
    complete = () => outcome === '401' ? reject(new ApiError(401, '旧セッションの失効'))
      : resolve({ ok: true, updated_count: 1, ap: 30, applied_delta: 10 });
  }));
  const user = { id: 7, username: 'tester', ap: 20, max_ap: 100 } as Parameters<typeof DebugPanel>[0]['currentUser'];
  const onToast = vi.fn();
  const onRefresh = vi.fn();
  try {
    act(() => render(
      <DebugPanel currentUser={user} seasonId={1} currentPhase="active" devMode wsConnected={false}
        onSwitchUser={vi.fn()} onRefresh={onRefresh} onOpenAdmin={vi.fn()} onToast={onToast} />, root
    ));
    await act(async () => { await Promise.resolve(); });
    await click('+10 AP');
    await click('最小化');
    await click('展開');
    expect(getActiveAdminSessionId()).toBeNull();
    await click('最小化');
    await click('展開');
    expect(getActiveAdminSessionId()).toBe('new');
    await act(async () => {
      complete();
      for (let i = 0; i < 6; i++) await Promise.resolve();
    });
    expect(getActiveAdminSessionId()).toBe('new');
    expect(button('+10 AP').disabled).toBe(false);
    expect(list).toHaveBeenCalledTimes(3);
    expect(onToast).not.toHaveBeenCalled();
    expect(onRefresh).not.toHaveBeenCalled();
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('AP加算の結果不明時は同じ操作IDを再利用し、別操作や確定後画面更新失敗と区別する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const onToast = vi.fn();
  const onRefresh = vi.fn<() => Promise<void>>().mockResolvedValue(undefined);
  const button = (label: string) =>
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0];

  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(initialList);
  const grantSpy = vi.spyOn(api, 'adminDebugGrantAp')
    .mockRejectedValueOnce(new ApiError(0, '通信がタイムアウトしました'))
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 30, replayed: true })
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 40 })
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 70, applied_delta: 30 })
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 100, applied_delta: 5 })
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 100, applied_delta: 0 });

  const user = { id: 7, username: 'tester', ap: 20, max_ap: 100 } as Parameters<typeof DebugPanel>[0]['currentUser'];
  try {
    act(() => render(
      <DebugPanel currentUser={user} seasonId={1} currentPhase="active" devMode wsConnected={false}
        onSwitchUser={vi.fn()} onRefresh={onRefresh} onOpenAdmin={vi.fn()} onToast={onToast} />,
      root
    ));
    await act(async () => { await Promise.resolve(); });

    // 1回目: タイムアウト（結果不明）
    const flush = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); };
    await act(async () => { button('+10 AP').click(); await flush(); });
    const op1 = grantSpy.mock.calls[0]?.[0].operation_id;
    expect(op1).toBeTruthy();
    expect(onToast).toHaveBeenLastCalledWith(expect.stringContaining('同じ操作ID'), 'error');

    // 2回目: 同じ +10 AP 再実行 → 同じ operation_id を再利用
    await act(async () => { button('+10 AP').click(); await flush(); });
    expect(grantSpy.mock.calls[1]?.[0].operation_id).toBe(op1);
    expect(onToast).toHaveBeenLastCalledWith(expect.stringContaining('再実行はしていません'), 'success');

    // 3回目: 確定後に再度 +10 AP → 意図的な別操作として新しい operation_id
    await act(async () => { button('+10 AP').click(); await flush(); });
    const op3 = grantSpy.mock.calls[2]?.[0].operation_id;
    expect(op3).toBeTruthy();
    expect(op3).not.toBe(op1);
    expect(onToast).toHaveBeenLastCalledWith('現在 40 AP', 'success');

    // 4回目: AP更新確定後に onRefresh が失敗 → 加算失敗とは分けて表示する
    onRefresh.mockRejectedValueOnce(new Error('ネットワーク断'));
    await act(async () => { button('+30 AP').click(); await flush(); });
    expect(onToast).toHaveBeenCalledWith(expect.stringContaining('+30 AP を追加しました'), 'success');
    expect(onToast).toHaveBeenLastCalledWith(
      expect.stringContaining('AP更新は確定しましたが、画面の再取得に失敗しました'),
      'error'
    );
    await act(async () => { button('+10 AP').click(); await flush(); });
    expect(onToast).toHaveBeenLastCalledWith('+5 AP を追加しました（現在 100 AP）', 'success');
    await act(async () => { button('+10 AP').click(); await flush(); });
    expect(onToast).toHaveBeenLastCalledWith('APの増減はありません（現在 100 AP）', 'success');
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('AP加算の応答喪失後の429や成功応答の解析失敗では操作IDを維持し、確定後の意図的な次加算で新IDを発行する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const onToast = vi.fn();
  const onRefresh = vi.fn<() => Promise<void>>().mockResolvedValue(undefined);
  const button = (label: string) =>
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0];

  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(initialList);
  const grantSpy = vi.spyOn(api, 'adminDebugGrantAp')
    // 1. 応答喪失 (ApiError 0)
    .mockRejectedValueOnce(new ApiError(0, '通信がタイムアウトしました'))
    // 2. 再試行時に過去結果照合前の 429 -> 操作IDを破棄せず維持する
    .mockRejectedValueOnce(new ApiError(429, 'リクエストが多すぎます'))
    // 3. 再試行で確定
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 30, replayed: true })
    // 4. 成功応答の解析失敗 (HTTP 200 の不正レスポンス) -> 操作IDを維持する
    .mockRejectedValueOnce(new ApiError(200, 'サーバーから不正なレスポンスを受信しました'))
    // 5. 同じ操作IDで再試行して確定
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 40, replayed: true })
    // 6. 確定後の意図的な次の加算 -> 新しい操作ID
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 50 });

  const user = { id: 7, username: 'tester', ap: 20, max_ap: 100 } as Parameters<typeof DebugPanel>[0]['currentUser'];
  const flush = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); };
  try {
    act(() => render(
      <DebugPanel currentUser={user} seasonId={1} currentPhase="active" devMode wsConnected={false}
        onSwitchUser={vi.fn()} onRefresh={onRefresh} onOpenAdmin={vi.fn()} onToast={onToast} />,
      root
    ));
    await act(async () => { await Promise.resolve(); });

    // 1. 応答喪失
    await act(async () => { button('+10 AP').click(); await flush(); });
    const op1 = grantSpy.mock.calls[0]?.[0].operation_id;
    expect(op1).toBeTruthy();

    // 2. 再試行で 429 を受けても op1 を維持する
    await act(async () => { button('+10 AP').click(); await flush(); });
    expect(grantSpy.mock.calls[1]?.[0].operation_id).toBe(op1);

    // 3. 再試行で op1 が維持されたまま確定する
    await act(async () => { button('+10 AP').click(); await flush(); });
    expect(grantSpy.mock.calls[2]?.[0].operation_id).toBe(op1);

    // 4. 新しい加算で成功応答の解析失敗 (status=200) -> 新しい op2 を維持する
    await act(async () => { button('+10 AP').click(); await flush(); });
    const op2 = grantSpy.mock.calls[3]?.[0].operation_id;
    expect(op2).toBeTruthy();
    expect(op2).not.toBe(op1);

    // 5. 再試行で op2 がそのまま再利用されて確定する
    await act(async () => { button('+10 AP').click(); await flush(); });
    expect(grantSpy.mock.calls[4]?.[0].operation_id).toBe(op2);

    // 6. 確定後に意図的に次の加算 -> op3 が新規発行される
    await act(async () => { button('+10 AP').click(); await flush(); });
    const op3 = grantSpy.mock.calls[5]?.[0].operation_id;
    expect(op3).toBeTruthy();
    expect(op3).not.toBe(op2);
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('開催中に開催固定を選んだ場合も設定の変更を伝え、実際の自動凍結を優先して表示する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const confirm = vi.fn(() => true);
  vi.stubGlobal('window', { confirm });
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(initialList);
  vi.spyOn(api, 'adminSetPhase')
    .mockResolvedValueOnce({ ok: true, phase: 'active', phase_override: 'active' })
    .mockResolvedValueOnce({ ok: true, phase: 'frozen', phase_override: 'active' });
  const onToast = vi.fn();
  const setActive = () => act(async () => {
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '開催')[0].click();
    for (let i = 0; i < 6; i++) await Promise.resolve();
  });
  try {
    act(() => render(
      <DebugPanel currentUser={null} seasonId={1} currentPhase="active" devMode
        onSwitchUser={vi.fn()} onRefresh={vi.fn()} onOpenAdmin={vi.fn()} onToast={onToast} />, root
    ));
    await act(async () => { await Promise.resolve(); });
    await setActive();
    expect(confirm).toHaveBeenCalledWith(expect.stringContaining('開催に固定'));
    expect(onToast).toHaveBeenLastCalledWith(expect.stringContaining('開催固定'), 'success');
    await setActive();
    expect(onToast).toHaveBeenLastCalledWith(expect.stringContaining('自動凍結'), 'success');
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('プレイヤー側の再取得失敗を管理操作の失敗や失効と混同せず、競合時も一覧を再取得する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', { confirm: () => true });
  const onRefresh = vi.fn().mockRejectedValue(new ApiError(401, 'プレイヤー未認証'));
  const onToast = vi.fn();
  const adminList = { ...initialList, admin_id: 'admin', logout_id: 'current' };
  const list = vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(adminList);
  const seed = vi.spyOn(api, 'adminDebugSeedFactions').mockResolvedValueOnce({
    ok: true, created_count: 2, placed_cores: 2, factions: [],
  }).mockRejectedValueOnce(new ApiError(409, 'AP上限変更', 'max_ap_changed'));
  const phase = vi.spyOn(api, 'adminSetPhase').mockResolvedValue({ ok: true, phase: 'frozen' });
  const tick = vi.spyOn(api, 'adminTriggerTick').mockRejectedValue(new ApiError(409, 'Tick変更'));
  const click = (label: string) => act(async () => {
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0].click();
    await new Promise<void>(resolve => setTimeout(resolve, 0));
  });
  try {
    act(() => render(
      <DebugPanel currentUser={null} seasonId={1} currentPhase="active" devMode
        onSwitchUser={vi.fn()} onRefresh={onRefresh} onOpenAdmin={vi.fn()} onToast={onToast} />, root
    ));
    await act(async () => { await Promise.resolve(); });
    list.mockResolvedValue({ ...adminList, entity_generation: 'second' });
    await click('+2勢力生成');
    expect(seed).toHaveBeenCalledOnce();
    expect(onToast).toHaveBeenLastCalledWith(expect.stringContaining('勢力生成は確定しましたが'), 'error');
    expect(getActiveAdminSessionId()).toBe('current');
    await click('凍結');
    expect(phase).toHaveBeenCalledWith('frozen', 'second');
    expect(onToast).toHaveBeenLastCalledWith(expect.stringContaining('フェーズ変更は確定しましたが'), 'error');
    await click('Tick実行');
    expect(tick).toHaveBeenCalledOnce();
    expect(onToast).toHaveBeenCalledWith('Tick変更', 'error');
    await click('+2勢力生成');
    expect(onToast).toHaveBeenCalledWith('AP上限変更', 'error');
    expect(onRefresh).toHaveBeenCalledTimes(4);
    expect(list).toHaveBeenCalledTimes(5);
    expect(getActiveAdminSessionId()).toBe('current');
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('地図と管理一覧が別シーズンの間は操作を隠し、更新で両方が揃うと再開する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const button = (label: string) => doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0];
  const list = vi.spyOn(api, 'adminDebugListAccounts')
    .mockResolvedValue({ ...initialList, season_id: 2, entity_generation: 'second' });
  const grant = vi.spyOn(api, 'adminDebugGrantAp').mockResolvedValue({ ok: true, ap: 30, updated_count: 1 });
  const user = { id: 7, username: 'tester', ap: 20, max_ap: 100 } as Parameters<typeof DebugPanel>[0]['currentUser'];
  const onRefresh = vi.fn(async () => {});
  const show = (seasonId: number) => act(async () => {
    render(<DebugPanel currentUser={user} currentPhase="active" devMode seasonId={seasonId}
      onSwitchUser={vi.fn()} onRefresh={onRefresh} onOpenAdmin={vi.fn()} onToast={vi.fn()} />, root);
  });
  const click = (label: string) => act(async () => {
    button(label).click();
    for (let i = 0; i < 6; i++) await Promise.resolve();
  });
  try {
    await show(1);
    await act(async () => { await Promise.resolve(); });
    for (const label of ['+10 AP', '全員MAX', '+2勢力生成', '開催', 'Tick実行']) {
      expect(button(label)).toBeUndefined();
    }
    expect(doc.body.textContent).toContain('シーズン');
    await click('更新');
    expect(onRefresh).toHaveBeenCalledOnce();
    expect(list).toHaveBeenCalledTimes(2);
    expect(button('+10 AP')).toBeUndefined();
    await show(2);
    await click('+10 AP');
    expect(grant).toHaveBeenCalledWith(expect.objectContaining({ entity_generation: 'second' }));
    // WebSocket が先にシーズンを進めたときも、旧一覧を再取得する。
    list.mockClear();
    await show(3);
    expect(button('Tick実行')).toBeUndefined();
    expect(list).toHaveBeenCalledOnce();
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('表示中の盤面・人数・上限を送信し、IDだけが一致する別プレイヤーや世代不明の操作を拒否する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', { confirm: vi.fn(() => true) });
  const root = doc.body as unknown as Element;
  const click = (label: string) => act(async () => {
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent.includes(label))[0].click();
    await new Promise<void>(resolve => setTimeout(resolve, 0));
  });
  const list = vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(initialList);
  const grant = vi.spyOn(api, 'adminDebugGrantAp').mockRejectedValue(new ApiError(409, '上限変更'));
  const impersonate = vi.spyOn(api, 'adminDebugImpersonate').mockRejectedValue(new ApiError(409, '盤面変更'));
  const seed = vi.spyOn(api, 'adminDebugSeedFactions').mockRejectedValue(new ApiError(409, '盤面変更'));
  const onToast = vi.fn();
  const user = { id: 7, username: 'tester', max_ap: 100 } as Parameters<typeof DebugPanel>[0]['currentUser'];
  try {
    act(() => render(
      <DebugPanel currentUser={user} seasonId={1} currentPhase="active" devMode
        onSwitchUser={vi.fn()} onRefresh={vi.fn()} onOpenAdmin={vi.fn()} onToast={onToast} />, root
    ));
    await act(async () => { await Promise.resolve(); });
    const next = { ...initialList, entity_generation: 'second', accounts: [
      { ...testPlayer, username: 'new-player', max_ap: 200 },
    ] };
    list.mockResolvedValue(next);
    await click('全員MAX');
    expect(grant).toHaveBeenCalledWith(expect.objectContaining({
      entity_generation: 'first', expected_user_count: 1, expected_max_ap: 100, amount: 100,
    }));
    expect(doc.body.textContent).toContain('new-player');
    await click('+10 AP');
    expect(grant).toHaveBeenCalledOnce();
    expect(onToast).toHaveBeenLastCalledWith(expect.stringContaining('プレイヤーを確認できません'), 'error');
    await click('new-player');
    expect(impersonate).toHaveBeenCalledWith(7, 'second');
    list.mockResolvedValue({ accounts: [testPlayer] });
    await click('+2勢力生成');
    expect(seed).toHaveBeenCalledWith(expect.objectContaining({
      entity_generation: 'second', expected_max_ap: 200, initial_ap: 200,
    }));
    await click('+2勢力生成');
    await click('tester');
    await click('全員MAX');
    expect(impersonate).toHaveBeenCalledOnce();
    expect(grant).toHaveBeenCalledOnce();
    expect(seed).toHaveBeenCalledOnce();
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('手動Tickは確認メッセージなしで即時実行する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const confirm = vi.fn(() => false);
  vi.stubGlobal('window', { confirm });
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(initialList);
  const tick = vi.spyOn(api, 'adminTriggerTick').mockResolvedValue({
    tick_number: 1,
    promoted_cores: 0,
    expired_old_cores: 0,
    changed_cell_count: 0,
    newly_extinct_factions: [],
  });
  try {
    act(() => render(
      <DebugPanel currentUser={null} seasonId={1} currentPhase="active" tickNumber={5} maxTicks={100} devMode wsConnected={false}
        onSwitchUser={vi.fn()} onRefresh={vi.fn().mockResolvedValue(undefined)} onOpenAdmin={vi.fn()} onToast={vi.fn()} />,
      root
    ));
    await act(async () => { await Promise.resolve(); });
    const btn = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'Tick実行')[0];
    expect(btn).toBeDefined();
    expect(doc.body.textContent).not.toContain('最終Tick');
    expect(doc.body.textContent).not.toContain('結果不明');
    await act(async () => {
      btn.click();
      await new Promise<void>(resolve => setTimeout(resolve, 0));
    });
    expect(confirm).not.toHaveBeenCalled();
    expect(tick).toHaveBeenCalledOnce();
    expect(tick.mock.calls[0]?.[1]).toMatchObject({
      expected_tick_number: 5,
      expected_max_ticks: 100,
      lookup_only: false,
    });
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('最終Tick直前(99/100)はボタン名と補足表示で凍結移行・AP補充/自動塗り省略を示し、確認なしで即時実行する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const confirm = vi.fn(() => false);
  vi.stubGlobal('window', { confirm });
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(initialList);
  const tick = vi.spyOn(api, 'adminTriggerTick').mockResolvedValue({
    tick_number: 100,
    promoted_cores: 0,
    expired_old_cores: 0,
    changed_cell_count: 0,
    newly_extinct_factions: [],
  });
  try {
    act(() => render(
      <DebugPanel currentUser={null} seasonId={1} currentPhase="active" tickNumber={99} maxTicks={100} devMode wsConnected={false}
        onSwitchUser={vi.fn()} onRefresh={vi.fn().mockResolvedValue(undefined)} onOpenAdmin={vi.fn()} onToast={vi.fn()} />,
      root
    ));
    await act(async () => { await Promise.resolve(); });
    const btn = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '最終Tick実行')[0];
    expect(btn).toBeDefined();
    expect(doc.body.textContent).toContain('凍結移行');
    expect(doc.body.textContent).toContain('AP補充/自動塗り省略');
    await act(async () => {
      btn.click();
      await new Promise<void>(resolve => setTimeout(resolve, 0));
    });
    expect(confirm).not.toHaveBeenCalled();
    expect(tick).toHaveBeenCalledOnce();
    expect(tick.mock.calls[0]?.[1]).toMatchObject({
      expected_tick_number: 99,
      expected_max_ticks: 100,
      lookup_only: false,
    });
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('初回確定後の応答喪失後は開催中で再確認/再試行として識別し、同じ操作IDで二重実行を防ぎ、非開催時は結果照会に切り替える', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const confirm = vi.fn(() => false);
  vi.stubGlobal('window', { confirm });
  const list = { ...initialList, admin_id: 'admin-a', logout_id: 'sess-1' };
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(list);
  const tick = vi.spyOn(api, 'adminTriggerTick')
    .mockRejectedValueOnce(new ApiError(0, '通信がタイムアウトしました'))
    .mockResolvedValueOnce({
      tick_number: 10,
      replayed: true,
      promoted_cores: 0,
      expired_old_cores: 0,
      changed_cell_count: 0,
      newly_extinct_factions: [],
    });
  const onToast = vi.fn();
  const show = (phase: 'active' | 'frozen', tickNumber = 9) => act(async () => {
    render(
      <DebugPanel currentUser={null} seasonId={1} currentPhase={phase} tickNumber={tickNumber} maxTicks={100} devMode wsConnected={false}
        onSwitchUser={vi.fn()} onRefresh={vi.fn().mockResolvedValue(undefined)} onOpenAdmin={vi.fn()} onToast={onToast} />,
      root
    );
  });
  const flush = async () => { await new Promise<void>(resolve => setTimeout(resolve, 0)); };
  try {
    await show('active', 9);
    await act(async () => { await Promise.resolve(); });
    // 初回: 通常実行 → 応答喪失（結果不明）
    await act(async () => {
      doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'Tick実行')[0].click();
      await flush();
    });
    const opId = tick.mock.calls[0]?.[0];
    expect(opId).toBeTruthy();
    expect(confirm).not.toHaveBeenCalled();

    // 開催中の再実行表示: 照会のみと誤認させず、再確認・再試行と未実行時は実行され得ることを示す
    const retryBtn = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'Tick再確認/再試行')[0];
    expect(retryBtn).toBeDefined();
    expect(doc.body.textContent).toContain('再確認・再試行');
    expect(doc.body.textContent).toContain('未実行なら実行されます');

    // 非開催へ切替: 結果照会のみに切り替わり、同じ操作IDで lookup_only: true を送る
    await show('frozen', 10);
    const lookupBtn = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'Tick結果照会')[0];
    expect(lookupBtn).toBeDefined();
    expect(lookupBtn.disabled).toBe(false);
    expect(doc.body.textContent).toContain('新規Tickは実行しません');

    await act(async () => {
      lookupBtn.click();
      // 連打しても二重送信されない
      lookupBtn.click();
      await flush();
    });
    expect(confirm).not.toHaveBeenCalled();
    expect(tick).toHaveBeenCalledTimes(2);
    expect(tick.mock.calls[1]?.[0]).toBe(opId);
    expect(tick.mock.calls[1]?.[1]).toMatchObject({
      expected_tick_number: 9,
      expected_max_ticks: 100,
      lookup_only: true,
    });
    expect(onToast).toHaveBeenLastCalledWith(expect.stringContaining('手動Tickの確定結果を確認'), 'success');
    // 照会確定後は通常ラベルに戻る
    expect(doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'Tick実行')[0]).toBeDefined();
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('開催中の結果不明再試行は確認なし・同じ操作ID・lookup_only: false で再実行される', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const confirm = vi.fn(() => false);
  vi.stubGlobal('window', { confirm });
  const list = { ...initialList, admin_id: 'admin-a', logout_id: 'sess-1' };
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue(list);
  const tick = vi.spyOn(api, 'adminTriggerTick')
    .mockRejectedValueOnce(new ApiError(0, '通信がタイムアウトしました'))
    .mockResolvedValueOnce({
      tick_number: 100,
      replayed: true,
      promoted_cores: 0,
      expired_old_cores: 0,
      changed_cell_count: 0,
      newly_extinct_factions: [],
    });
  const flush = async () => { await new Promise<void>(resolve => setTimeout(resolve, 0)); };
  try {
    act(() => render(
      <DebugPanel currentUser={null} seasonId={1} currentPhase="active" tickNumber={99} maxTicks={100} devMode wsConnected={false}
        onSwitchUser={vi.fn()} onRefresh={vi.fn().mockResolvedValue(undefined)} onOpenAdmin={vi.fn()} onToast={vi.fn()} />,
      root
    ));
    await act(async () => { await Promise.resolve(); });
    await act(async () => {
      doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '最終Tick実行')[0].click();
      await flush();
    });
    const opId = tick.mock.calls[0]?.[0];
    const retryFinalBtn = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '最終Tick再確認/再試行')[0];
    expect(retryFinalBtn).toBeDefined();
    expect(doc.body.textContent).toContain('未実行なら最終Tick');
    await act(async () => {
      retryFinalBtn.click();
      retryFinalBtn.click();
      await flush();
    });
    expect(confirm).not.toHaveBeenCalled();
    expect(tick).toHaveBeenCalledTimes(2);
    expect(tick.mock.calls[1]?.[0]).toBe(opId);
    expect(tick.mock.calls[1]?.[1]).toMatchObject({
      expected_tick_number: 99,
      expected_max_ticks: 100,
      lookup_only: false,
    });
  } finally {
    render(null, root);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
