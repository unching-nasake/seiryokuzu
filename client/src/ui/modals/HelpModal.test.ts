import { describe, expect, it } from 'vitest';
import { computeCoreDistanceExample, formatHelpTickInterval, HELP_TABS } from './HelpModal';

describe('HelpModal helpers', () => {
  describe('HELP_TABS', () => {
    it('用語集タブを含み、重複しないIDが定義されている', () => {
      const ids = HELP_TABS.map((t) => t.id);
      expect(new Set(ids).size).toBe(ids.length);
      expect(HELP_TABS).toContainEqual({ id: 'glossary', label: '用語集' });
    });
  });
  describe('formatHelpTickInterval', () => {
    it('60分のときは1時間表記を返す', () => {
      expect(formatHelpTickInterval(60)).toEqual({
        everyLabel: '1時間ごと',
        perTickLabel: '1時間/Tick',
      });
    });

    it('60分以外の正の値は分表記を返す', () => {
      expect(formatHelpTickInterval(30)).toEqual({
        everyLabel: '30分ごと',
        perTickLabel: '30分/Tick',
      });
      expect(formatHelpTickInterval(15)).toEqual({
        everyLabel: '15分ごと',
        perTickLabel: '15分/Tick',
      });
    });

    it('0以下は1分表記へクランプする', () => {
      expect(formatHelpTickInterval(0)).toEqual({
        everyLabel: '1分ごと',
        perTickLabel: '1分/Tick',
      });
      expect(formatHelpTickInterval(-10)).toEqual({
        everyLabel: '1分ごと',
        perTickLabel: '1分/Tick',
      });
    });
  });

  describe('computeCoreDistanceExample', () => {
    it('標準設定では閾値+1マスで増加する距離とコストを返す', () => {
      expect(computeCoreDistanceExample(1, 15, 10, 1)).toEqual({
        dist: 16,
        cost: 2,
      });
    });

    it('適用開始閾値10・ステップ5・コスト増加数1では距離11で2APを返す', () => {
      expect(computeCoreDistanceExample(1, 10, 5, 1)).toEqual({
        dist: 11,
        cost: 2,
      });
    });

    it('基本コスト3・コスト増加数2では閾値+1マスで+2APされたコストを返す', () => {
      expect(computeCoreDistanceExample(3, 15, 10, 2)).toEqual({
        dist: 16,
        cost: 5,
      });
    });

    it('コスト増加数0（無効）では基本コストのまま返す', () => {
      expect(computeCoreDistanceExample(1, 15, 10, 0)).toEqual({
        dist: 25,
        cost: 1,
      });
    });
  });
});
