import { h, options, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import type { PlayerLogEntry } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement, FakeNode } from '../testFakeDom';
import { LogsModal } from './LogsModal';

vi.mock('../useModalFocusTrap', () => ({ useModalFocusTrap: () => {} }));

function makeLog(id: number, summary = `log-${id}`): PlayerLogEntry {
  return {
    id,
    user_id: 1,
    username: 'u1',
    faction_id: 1,
    target_faction_id: 0,
    category: 'territory',
    visibility: 0,
    summary,
    created_at: '2026-04-05T00:00:00Z',
  };
}

describe('LogsModal', () => {
  it('過去ページ取得と新着切り詰めが並行しても古いカーソル応答を破棄して新しい末尾から再取得し欠落を防ぐ', async () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
    const prevWindow = globalThis.window;
    const fakeWin = {
      ...prevWindow,
      getSelection: () => null,
      setTimeout: (...args: Parameters<typeof setTimeout>) => globalThis.setTimeout(...args),
      clearTimeout: (...args: Parameters<typeof clearTimeout>) => globalThis.clearTimeout(...args),
      setInterval: (...args: Parameters<typeof setInterval>) => globalThis.setInterval(...args),
      clearInterval: (...args: Parameters<typeof clearInterval>) => globalThis.clearInterval(...args),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    };
    vi.stubGlobal('window', fakeWin);

    const root = doc.body as unknown as Element;
    const flush = async () => {
      for (let i = 0; i < 8; i++) await Promise.resolve();
    };

    // 初期表示で MAX_LIVE_LOGS (500) 件: id = 599..100
    const initialLogs = Array.from({ length: 500 }, (_, i) => makeLog(599 - i));
    let resolveStaleOlder!: (v: { logs: PlayerLogEntry[]; has_more: boolean; next_before_id: number | null }) => void;
    const staleOlderPromise = new Promise<{
      logs: PlayerLogEntry[];
      has_more: boolean;
      next_before_id: number | null;
    }>((r) => {
      resolveStaleOlder = r;
    });

    const getLogsSpy = vi.spyOn(api, 'getPlayerLogs').mockImplementation((_cat, _limit, opts) => {
      if (opts?.before_id === 100) {
        return staleOlderPromise;
      }
      if (opts?.after_id === 599) {
        return Promise.resolve({
          logs: [makeLog(601), makeLog(600)],
          has_more: false,
          next_before_id: null,
        });
      }
      if (opts?.before_id === 102) {
        return Promise.resolve({
          logs: [makeLog(101), makeLog(100), makeLog(99), makeLog(98)],
          has_more: false,
          next_before_id: null,
        });
      }
      return Promise.resolve({
        logs: initialLogs,
        has_more: true,
        next_before_id: 100,
      });
    });

    let liveCb: (() => void) | null = null;
    const subscribeLiveSignal = (cb: () => void) => {
      liveCb = cb;
      return () => {
        liveCb = null;
      };
    };

    try {
      act(() => {
        render(
          <LogsModal
            factions={[]}
            subscribeLiveSignal={subscribeLiveSignal}
            onClose={vi.fn()}
          />,
          root
        );
      });
      await act(async () => {
        await flush();
      });

      const findBtn = (label: string) =>
        doc.body.findAll((el) => el.tagName === 'BUTTON' && el.textContent === label)[0];

      // 1) 過去ログ閲覧中（スクロール済み）にライブ更新通知が届き、軽量確認で新着保留バナーが出る
      const tableWrap = doc.body.findAll((el) => el.className === 'logs-table-wrap')[0] as unknown as {
        scrollTop: number;
      };
      tableWrap.scrollTop = 100;
      vi.useFakeTimers();
      try {
        act(() => {
          liveCb?.();
          vi.advanceTimersByTime(500);
        });
        await act(async () => {
          await flush();
        });
      } finally {
        vi.useRealTimers();
      }
      const loadLatestBtn = findBtn('最新を読み込む');
      expect(loadLatestBtn).toBeDefined();

      // 2) 「さらに読み込む」を押下して before_id=100 を開始（未完了のまま保持）
      await act(async () => {
        findBtn('さらに読み込む').click();
        await flush();
      });
      expect(getLogsSpy).toHaveBeenCalledWith('all', 100, expect.objectContaining({ before_id: 100 }));

      // 3) 「最新を読み込む」で [601, 600] を先頭追加 → 末尾が 100 から 102 に切り詰められる
      await act(async () => {
        loadLatestBtn.click();
        await flush();
      });
      expect(getLogsSpy).toHaveBeenCalledWith('all', 100, expect.objectContaining({ after_id: 599 }));

      // 4) 遅延していた古い before_id=100 の応答が返る → 破棄され before_id=102 で再取得される
      await act(async () => {
        resolveStaleOlder({
          logs: [makeLog(99), makeLog(98)],
          has_more: false,
          next_before_id: null,
        });
        await flush();
      });

      expect(getLogsSpy).toHaveBeenCalledWith('all', 100, expect.objectContaining({ before_id: 102 }));
      // 切り詰められた 101, 100 を含めて連続して表示されていること（500 + 4 = 504 行）
      const rows = doc.body.findAll((el) => el.tagName === 'TR').slice(1);
      expect(rows).toHaveLength(504);
      const summaries = rows.slice(-6).map((tr) => tr.textContent);
      expect(summaries.some((s) => s.includes('log-103'))).toBe(true);
      expect(summaries.some((s) => s.includes('log-102'))).toBe(true);
      expect(summaries.some((s) => s.includes('log-101'))).toBe(true);
      expect(summaries.some((s) => s.includes('log-100'))).toBe(true);
      expect(summaries.some((s) => s.includes('log-99'))).toBe(true);
      expect(summaries.some((s) => s.includes('log-98'))).toBe(true);
    } finally {
      render(null, root);
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  });

  it('公開範囲コードごとに自勢力・管理権限者・本人含む・外交当事者双方を区別して表示する', async () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
    const prevWindow = globalThis.window;
    vi.stubGlobal('window', {
      ...prevWindow,
      getSelection: () => null,
      setTimeout: (...args: Parameters<typeof setTimeout>) => globalThis.setTimeout(...args),
      clearTimeout: (...args: Parameters<typeof clearTimeout>) => globalThis.clearTimeout(...args),
      setInterval: (...args: Parameters<typeof setInterval>) => globalThis.setInterval(...args),
      clearInterval: (...args: Parameters<typeof clearInterval>) => globalThis.clearInterval(...args),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    });
    const root = doc.body as unknown as Element;
    vi.spyOn(api, 'getPlayerLogs').mockResolvedValue({
      logs: [
        { ...makeLog(1), visibility: 0 },
        { ...makeLog(2), visibility: 1 },
        { ...makeLog(3), visibility: 2 },
        { ...makeLog(4), visibility: 3 },
        { ...makeLog(5), visibility: 4 },
      ],
      has_more: false,
      next_before_id: null,
    });
    try {
      act(() => {
        render(<LogsModal factions={[]} onClose={vi.fn()} />, root);
      });
      await act(async () => {
        for (let i = 0; i < 6; i++) await Promise.resolve();
      });
      const badges = doc.body
        .findAll((el) => el.tagName === 'SPAN' && (el.getAttribute('class') ?? '').includes('badge-log-private'))
        .map((el) => el.textContent);
      expect(badges).toEqual(['勢力限定', '勢力管理・本人', '勢力管理限定', '外交当事者限定']);
    } finally {
      render(null, root);
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  });
});

function findButtonsByText(root: FakeNode, text: string): FakeHTMLElement[] {
  const out: FakeHTMLElement[] = [];
  const walk = (node: FakeNode) => {
    if (node instanceof FakeHTMLElement) {
      if (node.tagName === 'BUTTON' && node.textContent.includes(text)) {
        out.push(node);
      }
      for (const ch of node.childNodes) walk(ch);
    }
  };
  walk(root);
  return out;
}

describe('LogsModal viewer alignment', () => {
  let fakeDoc: FakeDocument;
  let container: FakeHTMLElement;
  let rafQueue: Array<() => void>;
  let prevRaf: typeof options.requestAnimationFrame;

  const flushEffects = async () => {
    for (let i = 0; i < 8; i += 1) {
      await Promise.resolve();
    }
    while (rafQueue.length > 0) {
      const batch = rafQueue.splice(0, rafQueue.length);
      for (const cb of batch) cb();
      for (let i = 0; i < 8; i += 1) {
        await Promise.resolve();
      }
    }
  };

  beforeEach(() => {
    vi.useFakeTimers();
    fakeDoc = new FakeDocument();
    container = fakeDoc.createElement('div');
    fakeDoc.body.appendChild(container);
    vi.stubGlobal('document', fakeDoc);
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
      setInterval: globalThis.setInterval,
      clearInterval: globalThis.clearInterval,
      getSelection: () => null,
    });
    rafQueue = [];
    prevRaf = options.requestAnimationFrame;
    options.requestAnimationFrame = (cb) => {
      rafQueue.push(cb);
    };
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    options.requestAnimationFrame = prevRaf;
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it('ゲスト表示では初回・追加・差分取得すべて認証情報なしで取得する', async () => {
    const liveBox: { fn: (() => void) | null } = { fn: null };
    const getLogs = vi
      .spyOn(api, 'getPlayerLogs')
      .mockResolvedValueOnce({
        logs: [makeLog(10, '公開ログ10')],
        has_more: true,
        next_before_id: 10,
        viewer_user_id: null,
        viewer_faction_id: 0,
      })
      .mockResolvedValueOnce({
        logs: [makeLog(9, '公開ログ9')],
        has_more: false,
        next_before_id: null,
        viewer_user_id: null,
        viewer_faction_id: 0,
      })
      .mockResolvedValueOnce({
        logs: [makeLog(11, '公開ログ11')],
        has_more: false,
        next_before_id: null,
        viewer_user_id: null,
        viewer_faction_id: 0,
      });

    render(
      <LogsModal
        factions={[]}
        subscribeLiveSignal={(fn) => {
          liveBox.fn = fn;
          return () => {
            liveBox.fn = null;
          };
        }}
        onClose={() => {}}
      />,
      container as unknown as Element
    );
    await flushEffects();

    // 追加読込
    const moreBtn = findButtonsByText(container, 'さらに読み込む')[0];
    expect(moreBtn).toBeDefined();
    moreBtn.click();
    await flushEffects();

    // 差分取得
    liveBox.fn?.();
    await vi.advanceTimersByTimeAsync(450);
    await flushEffects();

    expect(getLogs).toHaveBeenCalledTimes(3);
    expect(getLogs.mock.calls[0][2]).toMatchObject({ before_id: null, omitCredentials: true });
    expect(getLogs.mock.calls[1][2]).toMatchObject({ before_id: 10, omitCredentials: true });
    expect(getLogs.mock.calls[2][2]).toMatchObject({ after_id: 10, omitCredentials: true });
    expect(container.textContent).toContain('公開ログ11');
  });

  it('ログイン中に初回・追加・差分取得で閲覧者不一致が返ったら結果を使わず先頭から再同期する', async () => {
    const liveBox: { fn: (() => void) | null } = { fn: null };
    const getLogs = vi
      .spyOn(api, 'getPlayerLogs')
      // 1. 初回で別ユーザー応答 -> 破棄して再同期
      .mockResolvedValueOnce({
        logs: [makeLog(999, '他人の私的ログ')],
        has_more: true,
        next_before_id: 999,
        viewer_user_id: 2,
        viewer_faction_id: 2,
      })
      // 2. 初回再同期は一致
      .mockResolvedValueOnce({
        logs: [makeLog(20, '本人のログ20')],
        has_more: true,
        next_before_id: 20,
        viewer_user_id: 1,
        viewer_faction_id: 1,
      })
      // 3. 追加読込でゲスト応答（失効等） -> 破棄して先頭から再同期
      .mockResolvedValueOnce({
        logs: [makeLog(19, '不一致追加ログ')],
        has_more: false,
        next_before_id: null,
        viewer_user_id: null,
        viewer_faction_id: 0,
      })
      // 4. 追加不一致後の先頭再同期
      .mockResolvedValueOnce({
        logs: [makeLog(21, '再同期後のログ21')],
        has_more: false,
        next_before_id: null,
        viewer_user_id: 1,
        viewer_faction_id: 1,
      })
      // 5. 差分取得で別勢力応答 -> 破棄して先頭から再同期
      .mockResolvedValueOnce({
        logs: [makeLog(22, '不一致差分ログ')],
        has_more: false,
        next_before_id: null,
        viewer_user_id: 1,
        viewer_faction_id: 99,
      })
      // 6. 差分不一致後の先頭再同期
      .mockResolvedValueOnce({
        logs: [makeLog(23, '差分再同期後のログ23')],
        has_more: false,
        next_before_id: null,
        viewer_user_id: 1,
        viewer_faction_id: 1,
      });

    render(
      <LogsModal
        factions={[]}
        currentUserId={1}
        currentFactionId={1}
        subscribeLiveSignal={(fn) => {
          liveBox.fn = fn;
          return () => {
            liveBox.fn = null;
          };
        }}
        onClose={() => {}}
      />,
      container as unknown as Element
    );
    await flushEffects();

    expect(container.textContent).not.toContain('他人の私的ログ');
    expect(container.textContent).toContain('本人のログ20');

    // 追加読込で不一致 -> 先頭から再同期
    findButtonsByText(container, 'さらに読み込む')[0].click();
    await flushEffects();
    expect(container.textContent).not.toContain('不一致追加ログ');
    expect(container.textContent).toContain('再同期後のログ21');

    // 差分取得で不一致 -> 先頭から再同期
    liveBox.fn?.();
    await vi.advanceTimersByTimeAsync(450);
    await flushEffects();
    expect(container.textContent).not.toContain('不一致差分ログ');
    expect(container.textContent).toContain('差分再同期後のログ23');

    expect(getLogs).toHaveBeenCalledTimes(6);
    for (const call of getLogs.mock.calls) {
      expect(call[2]?.omitCredentials).toBe(false);
    }
  });
});

describe('LogsModal reading pause', () => {
  it('スクロール中・文字選択中の15秒経過で、新着なし・検索条件に該当なしではバナーを出さず、新着ありでのみ一覧を維持してバナーを出す', async () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    let selectionMock: {
      isCollapsed: boolean;
      toString: () => string;
      anchorNode: unknown;
      focusNode: unknown;
    } | null = null;
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
      setInterval: globalThis.setInterval,
      clearInterval: globalThis.clearInterval,
      getSelection: () => selectionMock,
    });
    const root = doc.body as unknown as Element;

    let signal!: () => void;
    const initialLog = makeLog(10, '初回ログ');
    const newMatchingLog = makeLog(11, '新着ログ');

    const getPlayerLogs = vi
      .spyOn(api, 'getPlayerLogs')
      // 1) 初回取得
      .mockResolvedValueOnce({ logs: [initialLog], has_more: false, next_before_id: null })
      // 2) スクロール中15秒経過: 新着なし
      .mockResolvedValueOnce({ logs: [], has_more: false, next_before_id: null })
      // 3) 検索条件適用時の初回取得
      .mockResolvedValueOnce({ logs: [initialLog], has_more: false, next_before_id: null })
      // 4) 文字選択中15秒経過: 検索条件に該当なし
      .mockResolvedValueOnce({ logs: [], has_more: false, next_before_id: null })
      // 5) 文字選択中さらに15秒経過: 新着あり
      .mockResolvedValueOnce({ logs: [newMatchingLog], has_more: false, next_before_id: null });

    try {
      await act(async () => {
        render(
          h(LogsModal, {
            factions: [],
            subscribeLiveSignal: (listener) => {
              signal = listener;
              return () => {};
            },
            currentUserId: 1,
            currentFactionId: 1,
            onClose: vi.fn(),
          }),
          root
        );
      });
      await vi.waitFor(() => expect(doc.body.textContent).toContain('初回ログ'));

      const tableWrap = doc.body.findAll((el) => el.className === 'logs-table-wrap')[0] as unknown as {
        scrollTop: number;
        contains: (n: unknown) => boolean;
      };
      expect(tableWrap).toBeDefined();
      tableWrap.contains = (n: unknown) => n === tableWrap;

      // ケース1: スクロール中に15秒経過（新着なし） -> バナーは出ない
      tableWrap.scrollTop = 120;
      await act(async () => {
        await vi.advanceTimersByTimeAsync(15_000);
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(2);
      expect(doc.body.textContent).not.toContain('新しい行動ログがあります');

      // 検索語を入力して条件絞り込みを有効にする（scrollTop=0、文字選択中へ切替）
      tableWrap.scrollTop = 0;
      const searchInput = doc.body.findAll((el) => el.tagName === 'INPUT')[0];
      expect(searchInput).toBeDefined();
      await act(async () => {
        searchInput.triggerInput('初回');
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(500);
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(3);

      // ケース2: 文字選択中に15秒経過（検索条件に該当なし） -> バナーは出ない
      selectionMock = {
        isCollapsed: false,
        toString: () => '初回ログ',
        anchorNode: tableWrap,
        focusNode: tableWrap,
      };
      await act(async () => {
        await vi.advanceTimersByTimeAsync(15_000);
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(4);
      expect(doc.body.textContent).not.toContain('新しい行動ログがあります');

      // ケース3: 文字選択中に15秒経過（条件一致の新着あり） -> バナーを表示し、一覧はまだ書き換えない
      await act(async () => {
        await vi.advanceTimersByTimeAsync(15_000);
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(5);
      expect(doc.body.textContent).toContain('新しい行動ログがあります');
      expect(doc.body.textContent).not.toContain('新着ログ');

      await act(async () => {
        for (let i = 0; i < 3; i++) {
          signal();
          await vi.advanceTimersByTimeAsync(500);
        }
        await vi.advanceTimersByTimeAsync(30_000);
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(5);
      expect(doc.body.textContent).toContain('新しい行動ログがあります');
      selectionMock = null;
      getPlayerLogs.mockResolvedValueOnce({
        logs: [makeLog(12, '後続ログ')], has_more: true, next_before_id: 12,
      }).mockResolvedValueOnce({
        logs: [newMatchingLog], has_more: false, next_before_id: null,
      });
      await act(async () => {
        signal();
        await vi.advanceTimersByTimeAsync(500);
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(7);
      expect(getPlayerLogs.mock.calls[5][2]?.after_id).toBe(10);
      expect(getPlayerLogs.mock.calls[6][2]).toMatchObject({ after_id: 10, before_id: 12 });
      expect(doc.body.textContent).toContain('新着ログ');
      expect(doc.body.textContent).toContain('後続ログ');
      expect(doc.body.textContent).not.toContain('新しい行動ログがあります');
    } finally {
      act(() => render(null, root));
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });

  it('過去ログ追加取得中は新着バナーを誤表示せず、完了後に現行条件で照会して新着0件・あり・途中条件変更を正しく扱う', async () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
      setInterval: globalThis.setInterval.bind(globalThis),
      clearInterval: globalThis.clearInterval.bind(globalThis),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      getSelection: () => null,
    });
    const root = doc.body as unknown as HTMLElement;

    type LogsRes = Awaited<ReturnType<typeof api.getPlayerLogs>>;
    let resolveLoadMore1!: (v: LogsRes) => void;
    let resolveLoadMore2!: (v: LogsRes) => void;
    let resolveLoadMore3!: (v: LogsRes) => void;
    const getPlayerLogs = vi
      .spyOn(api, 'getPlayerLogs')
      // 1. 初回取得 (id=10, has_more=true)
      .mockResolvedValueOnce({
        logs: [{
          id: 10, user_id: 1, username: 'alice', faction_id: 1,
          category: 'territory', visibility: 0, summary: 'ログ10', created_at: '2026-01-01T00:00:00Z',
        }],
        has_more: true,
        next_before_id: 10,
      })
      // 2. 追加取得1回目 (保留)
      .mockImplementationOnce(() => new Promise<LogsRes>((r) => { resolveLoadMore1 = r; }))
      // 3. 追加取得1回目完了後の保留照会 (after_id=10 -> 新着0件)
      .mockResolvedValueOnce({ logs: [], has_more: false, next_before_id: null })
      // 4. 追加取得2回目 (保留)
      .mockImplementationOnce(() => new Promise<LogsRes>((r) => { resolveLoadMore2 = r; }))
      // 5. 追加取得2回目完了後の保留照会 (after_id=10 -> 新着あり)
      .mockResolvedValueOnce({
        logs: [{
          id: 11, user_id: 1, username: 'alice', faction_id: 1,
          category: 'territory', visibility: 0, summary: '新着11', created_at: '2026-01-01T00:01:00Z',
        }],
        has_more: false,
        next_before_id: null,
      })
      // 6. 追加取得3回目 (途中で検索条件変更が入る)
      .mockImplementationOnce(() => new Promise<LogsRes>((r) => { resolveLoadMore3 = r; }))
      // 7. 検索条件変更による先頭再取得
      .mockResolvedValueOnce({
        logs: [{
          id: 20, user_id: 1, username: 'alice', faction_id: 1,
          category: 'territory', visibility: 0, summary: '絞り込み20', created_at: '2026-01-01T00:02:00Z',
        }],
        has_more: false,
        next_before_id: null,
      });

    const loadMoreBtn = () =>
      doc.body.findAll((el) => el.tagName === 'BUTTON' && el.textContent.includes('さらに読み込む'))[0];

    try {
      act(() => {
        render(
          h(LogsModal, {
            factions: [],
            currentUserId: undefined,
            currentFactionId: undefined,
            onJumpToCoord: vi.fn(),
            onClose: vi.fn(),
          }),
          root
        );
      });
      await vi.waitFor(() => expect(doc.body.textContent).toContain('ログ10'));

      const tableWrap = doc.body.findAll((el) => el.className === 'logs-table-wrap')[0] as unknown as {
        scrollTop: number;
      };
      tableWrap.scrollTop = 100;

      // ケース1: 追加取得中に15秒経過 -> バナーはまだ出ない。完了後の照会で新着0件ならバナーは出ない
      act(() => { loadMoreBtn().click(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(15_000); });
      expect(doc.body.textContent).not.toContain('新しい行動ログがあります');
      expect(getPlayerLogs).toHaveBeenCalledTimes(2);

      await act(async () => {
        resolveLoadMore1({
          logs: [{
            id: 9, user_id: 1, username: 'alice', faction_id: 1,
            category: 'territory', visibility: 0, summary: '過去ログ9', created_at: '2025-12-31T23:59:00Z',
          }],
          has_more: true,
          next_before_id: 9,
        });
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(3);
      expect(getPlayerLogs.mock.calls[2]?.[2]).toMatchObject({ after_id: 10 });
      expect(doc.body.textContent).not.toContain('新しい行動ログがあります');

      // ケース2: 追加取得中に15秒経過 -> 完了後の照会で新着ありならバナーが出る
      act(() => { loadMoreBtn().click(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(15_000); });
      expect(doc.body.textContent).not.toContain('新しい行動ログがあります');

      await act(async () => {
        resolveLoadMore2({
          logs: [{
            id: 8, user_id: 1, username: 'alice', faction_id: 1,
            category: 'territory', visibility: 0, summary: '過去ログ8', created_at: '2025-12-31T23:58:00Z',
          }],
          has_more: true,
          next_before_id: 8,
        });
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(5);
      expect(doc.body.textContent).toContain('新しい行動ログがあります');

      // ケース3: 追加取得中に15秒経過し、さらに途中で検索条件を変更 -> 旧追加取得が完了しても旧条件の保留照会は発火せずバナーも消える
      act(() => { loadMoreBtn().click(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(15_000); });
      expect(getPlayerLogs).toHaveBeenCalledTimes(6);

      const searchInput = doc.body.findAll((el) => el.tagName === 'INPUT')[0];
      await act(async () => { searchInput.triggerInput('絞り込み'); });
      await act(async () => { await vi.advanceTimersByTimeAsync(500); });
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(7);
      expect(doc.body.textContent).toContain('絞り込み20');
      expect(doc.body.textContent).not.toContain('新しい行動ログがあります');

      await act(async () => {
        resolveLoadMore3({
          logs: [{
            id: 7, user_id: 1, username: 'alice', faction_id: 1,
            category: 'territory', visibility: 0, summary: '過去ログ7', created_at: '2025-12-31T23:57:00Z',
          }],
          has_more: false,
          next_before_id: null,
        });
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(getPlayerLogs).toHaveBeenCalledTimes(7);
      expect(doc.body.textContent).not.toContain('新しい行動ログがあります');
    } finally {
      act(() => render(null, root));
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });
});
