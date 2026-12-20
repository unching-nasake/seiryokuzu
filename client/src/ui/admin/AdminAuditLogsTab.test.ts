import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import { FakeDocument } from '../testFakeDom';
import {
  AdminAuditLogsTab,
  type AdminAuditLogsTabProps,
  AuditLogFilterState,
  buildAuditFilterKey,
  isAuditResultConsistent,
} from './AdminAuditLogsTab';

const BASE_FILTER: AuditLogFilterState = {
  category: 'all',
  visibility: 'all',
  factionId: 0,
  auditSeasonId: null,
  currentSeasonId: 5,
  searchQuery: '',
};

function auditProps(): AdminAuditLogsTabProps {
  return {
    ...BASE_FILTER, seasonId: 5, factions: [], availableSeasons: [], searchInput: '',
    clearAdminSession: vi.fn(), onChangeCategory: vi.fn(), onChangeVisibility: vi.fn(),
    onChangeFactionId: vi.fn(), onChangeAuditSeasonId: vi.fn(), onChangeAvailableSeasons: vi.fn(),
    onChangeSearchInput: vi.fn(), onChangeSearchQuery: vi.fn(),
  };
}

it('旧形式のAP操作ログも管理者限定と表示する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.spyOn(api, 'adminGetLogs').mockResolvedValue({
    logs: [{
      id: 1, season_id: 5, user_id: 1, username: '管理者', faction_id: 0,
      category: 'ap', summary: '旧形式のAP操作', visibility: 0, created_at: '2026-12-01T00:00:00Z',
    }],
    has_more: false, next_before_id: null, season_id: 5, available_seasons: [5], season_numbers: { 5: 1 },
  });
  try {
    await act(async () => { render(h(AdminAuditLogsTab, auditProps()), root); });
    await act(async () => { await Promise.resolve(); });
    const row = doc.body.findAll(el => el.tagName === 'TR' && el.textContent.includes('旧形式のAP操作'))[0];
    expect(row.textContent).toContain('管理者限定');
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('過去・全シーズンでは現在の勢力名を選択肢に使わず、勢力IDで絞り込める', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const props = auditProps();
  props.factions = [{ id: 1, name: '現在の国' } as AdminAuditLogsTabProps['factions'][number]];
  const list = vi.spyOn(api, 'adminGetLogs').mockResolvedValue({
    logs: [{
      id: 1, season_id: 4, user_id: 1, username: '管理者', faction_id: 1, faction_name: '過去の国',
      category: 'war', summary: '宣戦', visibility: 0, created_at: '2026-12-01T00:00:00Z',
    }],
    has_more: false, next_before_id: null, season_id: 4, available_seasons: [4, 5], season_numbers: {},
  });
  try {
    for (const auditSeasonId of [4, 0]) {
      await act(async () => { render(h(AdminAuditLogsTab, { ...props, auditSeasonId }), root); });
      await act(async () => { await Promise.resolve(); });
      expect(doc.body.textContent).toContain('過去の国 (#1)');
      expect(doc.body.textContent).not.toContain('現在の国');
      expect(list).toHaveBeenLastCalledWith('all', 100, expect.objectContaining({ season_id: auditSeasonId }));
      const input = doc.body.findAll(el => el.getAttribute('aria-label') === '勢力IDで絞り込み')[0];
      input.triggerInput('1');
      expect(props.onChangeFactionId).toHaveBeenLastCalledWith(1);
      input.triggerInput('');
      expect(props.onChangeFactionId).toHaveBeenLastCalledWith(0);
    }
    list.mockResolvedValueOnce({
      logs: [{
        id: 2, season_id: 5, user_id: 1, username: '管理者', faction_id: 1, faction_name: '改名後の国',
        target_faction_id: 7, category: 'war', summary: '現行の宣戦', visibility: 0, created_at: '2026-12-02T00:00:00Z',
      }],
      has_more: false, next_before_id: null, season_id: 5, available_seasons: [4, 5], season_numbers: {},
    });
    await act(async () => { render(h(AdminAuditLogsTab, { ...props, factionId: 7 }), root); });
    await act(async () => { await Promise.resolve(); });
    const row = doc.body.findAll(el => el.tagName === 'TR' && el.textContent.includes('現行の宣戦'))[0];
    expect(row.textContent).toContain('改名後の国');
    const select = doc.body.findAll(el => el.getAttribute('aria-label') === '勢力で絞り込み')[0];
    expect(select.textContent).toContain('現在の国');
    expect(select.textContent).toContain('勢力#7');
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

describe('AdminAuditLogsTab filter consistency guard', () => {
  it('公開範囲を全体公開のみへ切り替えた直後は旧条件の結果を出力・追加取得できない', () => {
    const loadedKey = buildAuditFilterKey(BASE_FILTER);
    const nextKey = buildAuditFilterKey({ ...BASE_FILTER, visibility: 'public' });

    expect(
      isAuditResultConsistent({
        currentFilterKey: loadedKey,
        loadedFilterKey: loadedKey,
        searchInput: '',
        searchQuery: '',
        loading: false,
        error: null,
      })
    ).toBe(true);

    expect(
      isAuditResultConsistent({
        currentFilterKey: nextKey,
        loadedFilterKey: loadedKey,
        searchInput: '',
        searchQuery: '',
        loading: false,
        error: null,
      })
    ).toBe(false);
  });

  it('現在シーズン切替・検索確定待ち・読み込み中・再取得失敗では旧結果を出力しない', () => {
    const loadedKey = buildAuditFilterKey(BASE_FILTER);

    // 現在シーズンが変わった場合
    const rolledSeasonKey = buildAuditFilterKey({ ...BASE_FILTER, currentSeasonId: 6 });
    expect(
      isAuditResultConsistent({
        currentFilterKey: rolledSeasonKey,
        loadedFilterKey: loadedKey,
        searchInput: '',
        searchQuery: '',
        loading: false,
        error: null,
      })
    ).toBe(false);

    // 検索入力がデバウンス確定待ちの場合
    expect(
      isAuditResultConsistent({
        currentFilterKey: loadedKey,
        loadedFilterKey: loadedKey,
        searchInput: 'alice',
        searchQuery: '',
        loading: false,
        error: null,
      })
    ).toBe(false);

    // 再取得中またはエラー発生時
    expect(
      isAuditResultConsistent({
        currentFilterKey: loadedKey,
        loadedFilterKey: loadedKey,
        searchInput: '',
        searchQuery: '',
        loading: true,
        error: null,
      })
    ).toBe(false);

    expect(
      isAuditResultConsistent({
        currentFilterKey: loadedKey,
        loadedFilterKey: loadedKey,
        searchInput: '',
        searchQuery: '',
        loading: false,
        error: '取得失敗',
      })
    ).toBe(false);
  });
});

it('追加取得の失敗時は取得済み200件と次ページ位置を保持し、同じ位置から重複なく再試行する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);

  const makePage = (startId: number, count: number, hasMore: boolean, nextBefore: number | null) => ({
    logs: Array.from({ length: count }, (_, i) => ({
      id: startId - i,
      season_id: 5,
      user_id: 1,
      username: 'user',
      faction_id: 0,
      category: 'system' as const,
      summary: `log-${startId - i}`,
      visibility: 0,
      created_at: '2026-12-01T00:00:00Z',
    })),
    has_more: hasMore,
    next_before_id: nextBefore,
    season_id: 5,
    available_seasons: [5],
    season_numbers: { 5: 1 },
  });

  const getLogsSpy = vi
    .spyOn(api, 'adminGetLogs')
    .mockResolvedValueOnce(makePage(300, 100, true, 201))
    .mockResolvedValueOnce(makePage(200, 100, true, 101))
    .mockRejectedValueOnce(new Error('3ページ目エラー'))
    .mockResolvedValueOnce({
      ...makePage(100, 2, false, null),
      logs: [
        // 境界重複が返ってきても重複排除される
        {
          id: 101,
          season_id: 5,
          user_id: 1,
          username: 'user',
          faction_id: 0,
          category: 'system' as const,
          summary: 'log-101',
          visibility: 0,
          created_at: '2026-12-01T00:00:00Z',
        },
        ...makePage(100, 2, false, null).logs,
      ],
    });

  const props = auditProps();
  try {
    await act(async () => { render(h(AdminAuditLogsTab, props), root); });
    await act(async () => { await Promise.resolve(); });
    expect(doc.body.textContent).toContain('100件表示中');

    // 2ページ目取得
    const loadMoreBtn = () => doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'さらに読み込む')[0];
    await act(async () => { loadMoreBtn().click(); });
    await act(async () => { await Promise.resolve(); });
    expect(doc.body.textContent).toContain('200件表示中');

    // 3ページ目で失敗 -> 200件・出力ボタン有効・再試行ボタン表示
    await act(async () => { loadMoreBtn().click(); });
    await act(async () => { await Promise.resolve(); });
    expect(doc.body.textContent).toContain('200件表示中');
    expect(doc.body.textContent).toContain('3ページ目エラー');
    const copyBtn = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'テキストコピー')[0];
    const csvBtn = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'CSV保存')[0];
    expect(copyBtn.disabled).toBe(false);
    expect(csvBtn.disabled).toBe(false);

    // 再試行で同じ before_id=101 から再開し、重複なく 202 件になる
    const retryBtn = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '再試行')[0];
    await act(async () => { retryBtn.click(); });
    await act(async () => { await Promise.resolve(); });
    expect(getLogsSpy).toHaveBeenLastCalledWith('all', 100, expect.objectContaining({ before_id: 101 }));
    expect(doc.body.textContent).toContain('202件表示中');
    expect(doc.body.textContent).not.toContain('3ページ目エラー');

    // 条件変更後は旧行がコピー・出力できない
    getLogsSpy.mockImplementationOnce(() => new Promise(() => {}));
    await act(async () => { render(h(AdminAuditLogsTab, { ...props, visibility: 'public' }), root); });
    const copyAfterChange = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'テキストコピー')[0];
    const csvAfterChange = doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'CSV保存')[0];
    expect(copyAfterChange.disabled).toBe(true);
    expect(csvAfterChange.disabled).toBe(true);
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('現シーズンで新勢力のログが届いたら勢力一覧を再取得し、別シーズンの同IDは混同しない', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const onRefreshFactions = vi.fn();
  const props = { ...auditProps(), onRefreshFactions, factions: [] };
  vi.spyOn(api, 'adminGetLogs').mockResolvedValueOnce({
    logs: [
      {
        id: 10, season_id: 5, user_id: 1, username: '創設者', faction_id: 42, faction_name: '新興国',
        category: 'faction', summary: '設立', visibility: 0, created_at: '2026-12-01T00:00:00Z',
      },
      {
        id: 9, season_id: 4, user_id: 1, username: '旧王', faction_id: 99, faction_name: '旧シーズンの国',
        category: 'faction', summary: '旧設立', visibility: 0, created_at: '2026-11-01T00:00:00Z',
      },
    ],
    has_more: false, next_before_id: null, season_id: 5, available_seasons: [4, 5], season_numbers: { 5: 2, 4: 1 },
  });
  try {
    await act(async () => { render(h(AdminAuditLogsTab, props), root); });
    await act(async () => { await Promise.resolve(); });
    expect(onRefreshFactions).toHaveBeenCalledTimes(1);
    const select = doc.body.findAll(el => el.getAttribute('aria-label') === '勢力で絞り込み')[0];
    expect(select.textContent).toContain('新興国');
    expect(select.textContent).not.toContain('旧シーズンの国');
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it.each([
  { category: 'territory' as const, visibility: 0, expected: null },
  { category: 'faction' as const, visibility: 1, expected: '勢力限定' },
  { category: 'faction' as const, visibility: 2, expected: '勢力管理・本人' },
  { category: 'faction' as const, visibility: 3, expected: '勢力管理限定' },
  { category: 'diplomacy' as const, visibility: 4, expected: '外交当事者限定' },
  { category: 'system' as const, visibility: 5, expected: '管理者限定' },
  { category: 'ap' as const, visibility: 0, expected: '管理者限定' },
])('画面表示で公開範囲 ($category / visibility=$visibility) を区別する', async ({ category, visibility, expected }) => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.spyOn(api, 'adminGetLogs').mockResolvedValueOnce({
    logs: [{
      id: 1, season_id: 5, user_id: 1, username: 'テスト', faction_id: 0,
      category, summary: '公開区分検証', visibility, created_at: '2026-12-01T00:00:00Z',
    }],
    has_more: false, next_before_id: null, season_id: 5, available_seasons: [5], season_numbers: { 5: 1 },
  });
  try {
    await act(async () => { render(h(AdminAuditLogsTab, auditProps()), root); });
    await act(async () => { await Promise.resolve(); });
    const row = doc.body.findAll(el => el.tagName === 'TR' && el.textContent.includes('公開区分検証'))[0];
    if (expected) {
      expect(row.textContent).toContain(expected);
    } else {
      expect(row.textContent).not.toContain('勢力限定');
      expect(row.textContent).not.toContain('管理者限定');
    }
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
