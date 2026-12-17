import { render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { api, ApiError } from '../shared/api';
import { DebugPanel } from './DebugPanel';
import { FakeDocument } from './testFakeDom';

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
      <DebugPanel currentUser={null} currentPhase="active" devMode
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
    await act(async () => { button('展開').click(); });
    expect(button('Tick実行')).toBeDefined();
  } finally {
    render(null, root);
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

  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ accounts: [] });
  const grantSpy = vi.spyOn(api, 'adminDebugGrantAp')
    .mockRejectedValueOnce(new ApiError(0, '通信がタイムアウトしました'))
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 30, replayed: true })
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 40 })
    .mockResolvedValueOnce({ ok: true, updated_count: 1, ap: 70 });

  const user = { id: 7, username: 'tester', ap: 20, max_ap: 100 } as Parameters<typeof DebugPanel>[0]['currentUser'];
  try {
    act(() => render(
      <DebugPanel currentUser={user} currentPhase="active" devMode wsConnected={false}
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

    // 3回目: 確定後に再度 +10 AP → 意図的な別操作として新しい operation_id
    await act(async () => { button('+10 AP').click(); await flush(); });
    const op3 = grantSpy.mock.calls[2]?.[0].operation_id;
    expect(op3).toBeTruthy();
    expect(op3).not.toBe(op1);

    // 4回目: AP更新確定後に onRefresh が失敗 → 加算失敗とは分けて表示する
    onRefresh.mockRejectedValueOnce(new Error('ネットワーク断'));
    await act(async () => { button('+30 AP').click(); await flush(); });
    expect(onToast).toHaveBeenCalledWith(expect.stringContaining('+30 AP を追加しました'), 'success');
    expect(onToast).toHaveBeenLastCalledWith(
      expect.stringContaining('AP更新は確定しましたが、画面の再取得に失敗しました'),
      'error'
    );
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

  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({ accounts: [] });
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
      <DebugPanel currentUser={user} currentPhase="active" devMode wsConnected={false}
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
