import { describe, expect, it } from 'vitest';
import {
  countSpansCells,
  extractCoordTokens,
  formatLogDateTime,
  formatLogFullDateTime,
  getLogVisibilityMeta,
  mergeLiveLogs,
  resolveLogHighlightMeta,
} from './logFormatters';

describe('logFormatters', () => {
  it('日時フォーマットは妥当な ISO 文字列を整形し、不正値はそのまま返す', () => {
    const formatted = formatLogDateTime('2026-04-05T03:07:09.000Z');
    expect(formatted).toMatch(/^\d{2}\/\d{2} \d{2}:\d{2}:\d{2}$/);
    expect(formatLogDateTime('invalid-date')).toBe('invalid-date');

    expect(formatLogFullDateTime('not-a-date')).toBe('not-a-date');
    expect(formatLogFullDateTime('2026-04-05T03:07:09.000Z')).toContain('2026');
  });

  it('mergeLiveLogs は重複を除外して先頭追記し、上限超過時は切り捨て後の末尾IDを同期的に返す', () => {
    const mk = (id: number) => ({
      id,
      user_id: 1,
      username: 'u',
      faction_id: 1,
      category: 'territory' as const,
      visibility: 0,
      summary: `log ${id}`,
      created_at: '2026-04-05T00:00:00Z',
    });
    const prev = [mk(3), mk(2), mk(1)];
    // 上限内 + 重複混在
    const r1 = mergeLiveLogs(prev, [mk(4), mk(3)], 5);
    expect(r1.prependedCount).toBe(1);
    expect(r1.nextLogs.map((l) => l.id)).toEqual([4, 3, 2, 1]);
    expect(r1.trimmedTailId).toBeNull();

    // 上限超過時は末尾を切り捨てて trimmedTailId を返す
    const r2 = mergeLiveLogs(r1.nextLogs, [mk(6), mk(5)], 4);
    expect(r2.prependedCount).toBe(2);
    expect(r2.nextLogs.map((l) => l.id)).toEqual([6, 5, 4, 3]);
    expect(r2.trimmedTailId).toBe(3);

    // すべて既出なら元の配列参照を維持
    const r3 = mergeLiveLogs(r2.nextLogs, [mk(6), mk(5)], 4);
    expect(r3.prependedCount).toBe(0);
    expect(r3.nextLogs).toBe(r2.nextLogs);
    expect(r3.trimmedTailId).toBeNull();
  });

  it('getLogVisibilityMeta は公開範囲コードごとに仕様通りのラベルと説明を返す', () => {
    expect(getLogVisibilityMeta(0)).toBeNull();
    expect(getLogVisibilityMeta(1)).toEqual({
      label: '勢力限定',
      title: '自勢力メンバーにのみ表示されるログです',
    });
    expect(getLogVisibilityMeta(2)).toEqual({
      label: '勢力管理・本人',
      title: '勢力管理権限者と本人にのみ表示されるログです',
    });
    expect(getLogVisibilityMeta(3)).toEqual({
      label: '勢力管理限定',
      title: '勢力管理権限者にのみ表示されるログです',
    });
    expect(getLogVisibilityMeta(4)).toEqual({
      label: '外交当事者限定',
      title: '外交当事者の双方勢力メンバーにのみ表示されるログです',
    });
    expect(getLogVisibilityMeta(5)).toEqual({
      label: '管理者限定',
      title: '管理者にのみ表示されるログです',
    });
  });

  it('countSpansCells は反転座標を含む水平スパンのセル総数を正しく合算する', () => {
    expect(
      countSpansCells([
        [10, 5, 9],
        [11, 8, 3],
        [12, 0, 0],
      ])
    ).toBe(5 + 6 + 1);
    expect(countSpansCells([])).toBe(0);
  });

  it('extractCoordTokens は複数座標と前後のテキストを順序通り抽出する', () => {
    expect(extractCoordTokens('座標 (12, 34) から (56,78) を占領')).toEqual([
      { kind: 'text', text: '座標 ' },
      { kind: 'coord', text: '(12, 34)', x: 12, y: 34, index: 3 },
      { kind: 'text', text: ' から ' },
      { kind: 'coord', text: '(56,78)', x: 56, y: 78, index: 15 },
      { kind: 'text', text: ' を占領' },
    ]);
    expect(extractCoordTokens('座標なしメッセージ')).toEqual([
      { kind: 'text', text: '座標なしメッセージ' },
    ]);
    expect(extractCoordTokens('')).toEqual([]);
  });

  it('resolveLogHighlightMeta は割譲・包囲陥落・通常塗り・分離独立で適切なラベルを返す', () => {
    expect(
      resolveLogHighlightMeta(
        {
          category: 'diplomacy',
          username: 'alice',
          summary: '勢力「B」へ 12 マスの領土割譲を提案した',
        },
        12
      )
    ).toEqual({
      buttonLabel: '割譲範囲を表示',
      areaLabel: '割譲範囲（12マス）',
      title: '割譲範囲（12マス）をマップ上でハイライト表示',
    });

    expect(
      resolveLogHighlightMeta(
        {
          category: 'war',
          username: 'システム',
          summary: '包囲により勢力「孤立国」の孤立領土 15 マスを勢力「包囲国」が制圧した',
        },
        15
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: '包囲陥落範囲（15マス）',
      title: '包囲陥落範囲（15マス）をマップ上でハイライト表示',
    });

    expect(
      resolveLogHighlightMeta(
        {
          category: 'war',
          username: 'eve',
          summary: '「敵国」領土を 6 マス奪った (-12 AP)',
        },
        6
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: 'eve が奪った範囲（6マス）',
      title: '奪った範囲（6マス）をマップ上でハイライト表示',
    });

    expect(
      resolveLogHighlightMeta(
        {
          category: 'war',
          username: 'eve',
          summary: '10 マス塗った（うち「敵国」領土 1 マス奪取 / -12 AP）',
        },
        10
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: 'eve が塗った範囲（10マス）',
      title: '塗った範囲（10マス）をマップ上でハイライト表示',
    });

    expect(
      resolveLogHighlightMeta(
        {
          category: 'territory',
          username: 'bob',
          summary: '領土 4 マスを塗った',
        },
        4
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: 'bob が塗った範囲（4マス）',
      title: '塗った範囲（4マス）をマップ上でハイライト表示',
    });

    expect(
      resolveLogHighlightMeta(
        {
          category: 'diplomacy',
          username: 'charlie',
          summary: '勢力「A」から 8 マスで分離独立し、勢力「C」を設立して開戦した',
        },
        8
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: 'charlie の対象範囲（8マス）',
      title: 'charlie の対象範囲（8マス）をマップ上でハイライト表示',
    });
  });

  it('resolveLogHighlightMeta は勢力名に割譲や包囲によりが含まれても誤判定しない', () => {
    expect(
      resolveLogHighlightMeta(
        {
          category: 'diplomacy',
          username: 'システム',
          summary: '包囲により勢力「割譲帝国」の孤立領土 15 マスを勢力「包囲国」が制圧した',
        },
        15
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: '包囲陥落範囲（15マス）',
      title: '包囲陥落範囲（15マス）をマップ上でハイライト表示',
    });

    expect(
      resolveLogHighlightMeta(
        {
          category: 'diplomacy',
          username: 'dave',
          summary: '勢力「割譲帝国」から 6 マスで分離独立し、勢力「包囲により王国」を設立して開戦した',
        },
        6
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: 'dave の対象範囲（6マス）',
      title: 'dave の対象範囲（6マス）をマップ上でハイライト表示',
    });

    // 新フォーマットの割譲・包囲制圧・混合塗りも正しく判定する
    expect(
      resolveLogHighlightMeta(
        {
          category: 'diplomacy',
          username: 'alice',
          summary: '「B」へ割譲提案（12マス）',
        },
        12
      )
    ).toEqual({
      buttonLabel: '割譲範囲を表示',
      areaLabel: '割譲範囲（12マス）',
      title: '割譲範囲（12マス）をマップ上でハイライト表示',
    });
    expect(
      resolveLogHighlightMeta(
        {
          category: 'diplomacy',
          username: 'alice',
          summary: '「B」を併合承認（12マス / 移籍2人）',
        },
        12
      )
    ).toEqual({
      buttonLabel: '割譲範囲を表示',
      areaLabel: '割譲範囲（12マス）',
      title: '割譲範囲（12マス）をマップ上でハイライト表示',
    });
    expect(
      resolveLogHighlightMeta(
        {
          category: 'war',
          username: 'システム',
          summary: '包囲制圧：「包囲国」が「孤立国」15マス獲得',
        },
        15
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: '包囲陥落範囲（15マス）',
      title: '包囲陥落範囲（15マス）をマップ上でハイライト表示',
    });
    expect(
      resolveLogHighlightMeta(
        {
          category: 'war',
          username: 'eve',
          summary: '10マス塗り（「敵国」1マス奪取 / -12 AP）',
        },
        10
      )
    ).toEqual({
      buttonLabel: '範囲を表示',
      areaLabel: 'eve が塗った範囲（10マス）',
      title: '塗った範囲（10マス）をマップ上でハイライト表示',
    });
  });
});
