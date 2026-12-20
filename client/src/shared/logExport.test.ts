import { describe, expect, it } from 'vitest';
import { formatLogsAsCsv, formatLogsAsText } from './logExport';
import {
  AdminLogEntry,
  FactionSummary,
  LOG_VISIBILITY_ADMIN_ONLY,
  PlayerLogEntry,
} from './protocol';

function makeFaction(id: number, name: string): FactionSummary {
  return {
    id,
    name,
    color_id: 1,
    leader_user_id: 10,
    leader_name: 'leader',
    initial_core_used: 1,
    territory_count: 10,
    core_count: 1,
    member_count: 1,
  };
}

describe('logExport formatting and CSV formula neutralization', () => {
  const factionMap = new Map<number, FactionSummary>([[1, makeFaction(1, '翡翠藩')]]);

  it('formatLogsAsText resolves faction names in normal and season audit modes', () => {
    const logs: Array<PlayerLogEntry & { season_id?: number }> = [
      {
        id: 1,
        user_id: 10,
        username: 'alice',
        faction_id: 1,
        faction_name: '履歴名A',
        category: 'territory',
        summary: '(1,2) を塗った',
        visibility: 0,
        created_at: 'not-an-iso-date',
        season_id: 4,
      },
      {
        id: 2,
        user_id: 20,
        username: 'bob',
        faction_id: 99,
        category: 'diplomacy',
        summary: '宣戦布告',
        visibility: 1,
        created_at: 'invalid-date',
        season_id: 4,
      },
      {
        id: 3,
        user_id: 0,
        username: 'システム',
        faction_id: 0,
        category: 'system',
        summary: 'Tick 進行',
        visibility: 0,
        created_at: '2026-11-30T00:00:00Z',
      },
      {
        id: 4,
        user_id: 0,
        username: '管理者',
        faction_id: 0,
        category: 'ap',
        summary: '全プレイヤーの AP を +10 変更した',
        visibility: 0,
        created_at: '2026-11-30T00:05:00Z',
        season_id: 4,
      },
      {
        id: 5,
        user_id: 30,
        username: 'carol',
        faction_id: 1,
        category: 'war',
        summary: '「敵国」領土を 3 マス奪った',
        visibility: 0,
        created_at: '2026-11-30T00:10:00Z',
        season_id: 4,
      },
    ];

    // 通常モードでは factionMap を優先、includeSeason=true ではログ保存時の faction_name を優先
    const normal = formatLogsAsText(logs, factionMap, false);
    expect(normal).toContain('[not-an-iso-date] [領土] alice (翡翠藩): (1,2) を塗った');
    expect(normal).toContain('[外交][勢力限定] bob (勢力#99): 宣戦布告');
    expect(normal).toContain('[システム] システム: Tick 進行');
    expect(normal).toContain('[戦争] carol (翡翠藩): 「敵国」領土を 3 マス奪った');

    const audit = formatLogsAsText(logs, factionMap, true);
    expect(audit).toContain('[S4] [not-an-iso-date] [領土] alice (履歴名A): (1,2) を塗った');
    expect(audit).toContain('[S4] [invalid-date] [外交][勢力限定] bob (勢力#99): 宣戦布告');
    expect(audit).toContain('[AP][管理者限定] 管理者: 全プレイヤーの AP を +10 変更した');
  });

  it('formatLogsAsCsv outputs UTF-8 BOM, CRLF, proper quoting and neutralizes spreadsheet formulas', () => {
    const logs: Array<PlayerLogEntry & { season_id?: number }> = [
      {
        id: 1,
        user_id: 1,
        username: '=CMD()',
        faction_id: 1,
        faction_name: '+ATTACK',
        category: 'territory',
        summary: ' "引用"\n改行,カンマ',
        visibility: 0,
        created_at: ' =SUM(A1)',
        season_id: 2,
      },
      {
        id: 2,
        user_id: 2,
        username: '@user',
        faction_id: 0,
        category: 'faction',
        summary: '-10 AP',
        visibility: 1,
        created_at: '2026-11-30T01:00:00Z',
        season_id: 2,
      },
      {
        id: 3,
        user_id: 0,
        username: '管理者',
        faction_id: 0,
        category: 'ap',
        summary: 'AP を +10 変更した',
        visibility: 0,
        created_at: '2026-11-30T02:00:00Z',
        season_id: 2,
      },
    ];

    const csv = formatLogsAsCsv(logs, factionMap, true);
    expect(csv.startsWith('\uFEFF')).toBe(true);
    const body = csv.slice(1);
    const lines = body.split('\r\n');
    expect(lines[0]).toBe('シーズン,日時,種別,公開範囲,プレイヤー,勢力,行動内容,シーズンID');
    expect(body).toContain("' =SUM(A1)");
    expect(body).toContain("'=CMD()");
    expect(body).toContain("'+ATTACK");
    expect(body).toContain('" ""引用""\n改行,カンマ"');
    expect(body).toContain("'@user");
    expect(body).toContain("'-10 AP");
    expect(body).toContain('勢力限定');
    const apLine = lines.find((line) => line.includes(',AP,')) ?? '';
    expect(apLine).toContain('管理者限定');
    expect(apLine).not.toContain('全体公開');
  });

  it('過去のログに現在と同じ勢力IDがあっても履歴名がなければIDだけを出力する', () => {
    const logs: AdminLogEntry[] = [4, 5].map(id => ({
      id, season_id: id, user_id: 3, username: '管理者', faction_id: 1, category: 'war',
      summary: '宣戦', visibility: 0, created_at: '2026-12-01T00:00:00Z',
    }));
    const text = formatLogsAsText(logs, factionMap, true, 5).split('\n');
    const csv = formatLogsAsCsv(logs, factionMap, true, 5).split('\r\n');
    expect(text[0]).toContain('管理者 (勢力#1)');
    expect(csv[1]).toContain(',管理者,勢力#1,');
    expect(text[1]).toContain('管理者 (翡翠藩)');
    expect(csv[2]).toContain(',管理者,翡翠藩,');
  });

  it('同じ表示番号のシーズンを監査テキストとCSVで区別する', () => {
    const logs: AdminLogEntry[] = [7, 8].map(id => ({
      id, season_id: id, season_number: 1, user_id: 0, username: '管理者', faction_id: 0,
      category: 'system', summary: '開始', visibility: 0, created_at: 'now',
    }));
    const text = formatLogsAsText(logs, factionMap, true);
    expect(text).toContain('[S1 (ID 7)]');
    expect(text).toContain('[S1 (ID 8)]');
    const rows = formatLogsAsCsv(logs, factionMap, true).split('\r\n');
    expect(rows[1]).toMatch(/^1,.*,7$/);
    expect(rows[2]).toMatch(/^1,.*,8$/);
  });

  it('formatLogsAsText and formatLogsAsCsv output 管理者限定 for admin-only visibility logs', () => {
    const adminOnlyLogs: AdminLogEntry[] = [
      {
        id: 10,
        season_id: 4,
        user_id: 5,
        username: '管理者',
        faction_id: 1,
        faction_name: '翡翠藩',
        category: 'system',
        summary: 'アカウント「new_a」(ID:2) のログイン情報を「old_a」(ID:1) へ引き継ぎ統合した',
        visibility: LOG_VISIBILITY_ADMIN_ONLY,
        created_at: '2026-11-30T03:00:00Z',
      },
    ];

    const text = formatLogsAsText(adminOnlyLogs, factionMap, true);
    expect(text).toContain('[システム][管理者限定] 管理者 (翡翠藩): アカウント');
    expect(text).not.toContain('[勢力限定]');

    const csv = formatLogsAsCsv(adminOnlyLogs, factionMap, true);
    expect(csv).toContain(',システム,管理者限定,管理者,翡翠藩,アカウント');
    expect(csv).not.toContain('勢力限定');
  });

  it.each([
    { category: 'territory' as const, visibility: 0, textTag: '', csvLabel: '全体公開' },
    { category: 'faction' as const, visibility: 1, textTag: '[勢力限定]', csvLabel: '勢力限定' },
    { category: 'faction' as const, visibility: 2, textTag: '[勢力管理・本人]', csvLabel: '勢力管理・本人' },
    { category: 'faction' as const, visibility: 3, textTag: '[勢力管理限定]', csvLabel: '勢力管理限定' },
    { category: 'diplomacy' as const, visibility: 4, textTag: '[外交当事者限定]', csvLabel: '外交当事者限定' },
    { category: 'system' as const, visibility: 5, textTag: '[管理者限定]', csvLabel: '管理者限定' },
    { category: 'ap' as const, visibility: 0, textTag: '[管理者限定]', csvLabel: '管理者限定' },
  ])('公開範囲 ($category / visibility=$visibility) をコピー・CSVで共通ラベル出力する', ({ category, visibility, textTag, csvLabel }) => {
    const entry: AdminLogEntry = {
      id: 100,
      season_id: 5,
      user_id: 1,
      username: 'テスト',
      faction_id: 0,
      category,
      summary: '検証ログ',
      visibility,
      created_at: '2026-12-01T00:00:00Z',
    };
    const text = formatLogsAsText([entry], factionMap, true);
    if (textTag) {
      expect(text).toContain(textTag);
    } else {
      expect(text).not.toContain('[勢力限定]');
      expect(text).not.toContain('[管理者限定]');
    }
    const csvLines = formatLogsAsCsv([entry], factionMap, true).split('\r\n');
    expect(csvLines[1]).toContain(`,${csvLabel},`);
  });
});
