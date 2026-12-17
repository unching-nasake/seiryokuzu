import { describe, expect, it } from 'vitest';
import {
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
