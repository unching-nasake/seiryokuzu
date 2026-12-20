import { describe, expect, it } from 'vitest';
import { AdminDebugAccount } from '../../shared/protocol';
import {
  countAccountsByIp,
  filterAdminAccounts,
  filterMergeSourceCandidates,
  formatReverseDnsStatus,
  sortAdminAccounts,
  summarizeUserAgent,
} from './AdminPlayersTab';

function makeAccount(overrides: Partial<AdminDebugAccount>): AdminDebugAccount {
  return {
    id: 1,
    username: 'user1',
    ap: 50,
    max_ap: 100,
    faction_id: 0,
    faction_name: '',
    faction_color_id: 0,
    is_leader: false,
    is_vice_leader: false,
    is_online: false,
    last_disconnected_at: null,
    registered_ip: null,
    last_ip: null,
    last_user_agent: null,
    registered_remote_host: null,
    last_remote_host: null,
    created_at: '2026-01-01T00:00:00Z',
    ...overrides,
  };
}

describe('filterMergeSourceCandidates', () => {
  const accounts: AdminDebugAccount[] = [
    makeAccount({ id: 1, username: 'target_unaffiliated', faction_id: 0 }),
    makeAccount({ id: 2, username: 'new_Alice', faction_id: 0 }),
    makeAccount({ id: 3, username: 'member_bob', faction_id: 10, faction_name: '勢力A' }),
    makeAccount({ id: 4, username: 'leader_carol', faction_id: 10, faction_name: '勢力A', is_leader: true }),
    makeAccount({ id: 5, username: 'recreated_dave', faction_id: 0 }),
  ];

  it('引き継ぎ先本人と勢力所属アカウントを除外し無所属アカウントのみ新しい登録順（ID降順）で返す', () => {
    const res = filterMergeSourceCandidates(accounts, 1, '');
    expect(res.map((a) => a.id)).toEqual([5, 2]);
  });

  it('検索クエリで大文字小文字を区別せず部分一致絞り込みを行う', () => {
    const res = filterMergeSourceCandidates(accounts, 1, '  ALICE ');
    expect(res.map((a) => a.id)).toEqual([2]);
  });

  it('一致する無所属アカウントがない場合は空配列を返す', () => {
    const res = filterMergeSourceCandidates(accounts, 1, 'bob');
    expect(res).toEqual([]);
  });
});

describe('summarizeUserAgent', () => {
  it('主要ブラウザと OS を簡潔に要約する', () => {
    expect(
      summarizeUserAgent(
        'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36'
      )
    ).toBe('Chrome 131 / Windows');
    expect(
      summarizeUserAgent(
        'Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1'
      )
    ).toBe('Safari 18.1 / iOS');
    expect(summarizeUserAgent(null)).toBe('UA未記録');
  });

  it('Android の Client Hints サフィックスと非削減/削減 UA を適切に要約する', () => {
    expect(
      summarizeUserAgent(
        'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36 [CH: Android 14; Pixel 8]'
      )
    ).toBe('Chrome 131 / Android 14 (Pixel 8)');
    expect(
      summarizeUserAgent(
        'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 Chrome/131.0.0.0 Mobile Safari/537.36 [CH: Android 15]'
      )
    ).toBe('Chrome 131 / Android 15');
    expect(
      summarizeUserAgent(
        'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 Chrome/131.0.0.0 Mobile Safari/537.36 [CH: Android; SC-51D]'
      )
    ).toBe('Chrome 131 / Android (SC-51D)');
    expect(
      summarizeUserAgent(
        'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 Chrome/131.0.0.0 Mobile Safari/537.36'
      )
    ).toBe('Chrome 131 / Android');
    expect(
      summarizeUserAgent('Mozilla/5.0 (Android 14; Mobile; rv:132.0) Gecko/132.0 Firefox/132.0')
    ).toBe('Firefox 132 / Android 14');
  });
});

describe('filterAdminAccounts & countAccountsByIp', () => {
  const accounts: AdminDebugAccount[] = [
    makeAccount({
      id: 1,
      username: 'alice',
      last_ip: '203.0.113.10',
      registered_ip: '198.51.100.1',
      last_user_agent: 'Mozilla/5.0 (Windows NT 10.0) Chrome/131.0',
      last_remote_host: 'p10.example.net',
    }),
    makeAccount({
      id: 2,
      username: 'bob',
      last_ip: '203.0.113.10',
      last_user_agent: 'Mozilla/5.0 (Android 14) Firefox/132.0 [CH: Android 14; Pixel 8]',
    }),
  ];

  it('IP・登録IP・UA・リモートホストで部分一致検索できる', () => {
    expect(filterAdminAccounts(accounts, '198.51.100.1').map((a) => a.id)).toEqual([1]);
    expect(filterAdminAccounts(accounts, 'firefox').map((a) => a.id)).toEqual([2]);
    expect(filterAdminAccounts(accounts, 'pixel 8').map((a) => a.id)).toEqual([2]);
    expect(filterAdminAccounts(accounts, 'example.net').map((a) => a.id)).toEqual([1]);
    expect(
      filterAdminAccounts(accounts, 'resolved.example.org', {
        '203.0.113.10': 'resolved.example.org',
      }).map((a) => a.id)
    ).toEqual([1, 2]);
  });

  it('同一最終IPのアカウント数を集計する', () => {
    expect(countAccountsByIp(accounts)).toEqual({ '203.0.113.10': 2 });
  });
});

describe('formatReverseDnsStatus', () => {
  it('取得中・取得失敗・ホスト名あり・逆引きなしを正しく区別する', () => {
    const ip = '203.0.113.10';
    expect(formatReverseDnsStatus(ip, null, {}, { [ip]: true }, {})).toBe('（逆引き中...）');
    expect(formatReverseDnsStatus(ip, null, {}, {}, { [ip]: true })).toBe(' / 取得失敗');
    expect(formatReverseDnsStatus(ip, 'host.example.net', {}, {}, {})).toBe(' / host.example.net');
    expect(formatReverseDnsStatus(ip, null, { [ip]: null }, {}, {})).toBe(' / 逆引きなし');
    expect(formatReverseDnsStatus(ip, null, {}, {}, {})).toBe('');
  });
});

describe('filterAdminAccounts (extended filters) & sortAdminAccounts', () => {
  const accounts: AdminDebugAccount[] = [
    makeAccount({
      id: 1,
      username: 'charlie',
      ap: 80,
      faction_id: 10,
      faction_name: '勢力A',
      is_online: false,
      last_disconnected_at: 1000,
      last_ip: '203.0.113.10',
      created_at: '2026-01-01T00:00:00Z',
    }),
    makeAccount({
      id: 2,
      username: 'alice',
      ap: 20,
      faction_id: 10,
      faction_name: '勢力A',
      is_online: true,
      last_disconnected_at: null,
      last_ip: '203.0.113.10',
      created_at: '2026-01-03T00:00:00Z',
    }),
    makeAccount({
      id: 3,
      username: 'bob',
      ap: 100,
      faction_id: 0,
      faction_name: '',
      is_online: false,
      last_disconnected_at: 2000,
      last_ip: '198.51.100.5',
      created_at: '2026-01-02T00:00:00Z',
    }),
    makeAccount({
      id: 4,
      username: 'dave',
      ap: 50,
      faction_id: 20,
      faction_name: '勢力B',
      is_online: true,
      last_disconnected_at: null,
      last_ip: null,
      created_at: '2026-01-04T00:00:00Z',
    }),
  ];
  const ipCounts = countAccountsByIp(accounts);

  it('接続状態・勢力・無所属・同IP重複フィルタが正しく動作する', () => {
    expect(
      filterAdminAccounts(accounts, '', {}, { onlineFilter: 'online' }).map((a) => a.id)
    ).toEqual([2, 4]);
    expect(
      filterAdminAccounts(accounts, '', {}, { onlineFilter: 'offline' }).map((a) => a.id)
    ).toEqual([1, 3]);
    expect(
      filterAdminAccounts(accounts, '', {}, { factionFilter: 'unaffiliated' }).map((a) => a.id)
    ).toEqual([3]);
    expect(
      filterAdminAccounts(accounts, '', {}, { factionFilter: 10 }).map((a) => a.id)
    ).toEqual([1, 2]);
    expect(
      filterAdminAccounts(accounts, '', {}, { sameIpOnly: true, ipCounts }).map((a) => a.id)
    ).toEqual([1, 2]);
    // 複合フィルタ: オンライン + 勢力A + 同IP重複
    expect(
      filterAdminAccounts(
        accounts,
        'ali',
        {},
        { onlineFilter: 'online', factionFilter: 10, sameIpOnly: true, ipCounts }
      ).map((a) => a.id)
    ).toEqual([2]);
  });

  it('各ソートキーで期待通りの順序に並び替えられる', () => {
    expect(sortAdminAccounts(accounts, 'default', ipCounts).map((a) => a.id)).toEqual([1, 2, 3, 4]);
    expect(sortAdminAccounts(accounts, 'online', ipCounts).map((a) => a.id)).toEqual([2, 4, 3, 1]);
    expect(sortAdminAccounts(accounts, 'created_desc', ipCounts).map((a) => a.id)).toEqual([
      4, 2, 3, 1,
    ]);
    expect(sortAdminAccounts(accounts, 'created_asc', ipCounts).map((a) => a.id)).toEqual([
      1, 3, 2, 4,
    ]);
    expect(sortAdminAccounts(accounts, 'ap_desc', ipCounts).map((a) => a.id)).toEqual([3, 1, 4, 2]);
    expect(sortAdminAccounts(accounts, 'ap_asc', ipCounts).map((a) => a.id)).toEqual([2, 4, 1, 3]);
    expect(sortAdminAccounts(accounts, 'username_asc', ipCounts).map((a) => a.id)).toEqual([
      2, 3, 1, 4,
    ]);
    expect(sortAdminAccounts(accounts, 'same_ip_desc', ipCounts).map((a) => a.id)).toEqual([
      1, 2, 3, 4,
    ]);
  });
});
