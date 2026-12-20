import { describe, expect, it } from 'vitest';
import { formatAp, formatApInText, tokenizeApText } from './apFormat';

describe('apFormat', () => {
  it('formatAp は 1000 未満をそのまま返し、1000 以上を小数第1位切り捨ての K 表記にする', () => {
    expect(formatAp(0)).toBe('0');
    expect(formatAp(50)).toBe('50');
    expect(formatAp(999)).toBe('999');
    expect(formatAp(1000)).toBe('1K');
    expect(formatAp(1050)).toBe('1K');
    expect(formatAp(1099)).toBe('1K');
    expect(formatAp(1623)).toBe('1.6K');
    expect(formatAp(1699)).toBe('1.6K');
    expect(formatAp(9999)).toBe('9.9K');
    expect(formatAp(10000)).toBe('10K');
    expect(formatAp(19998)).toBe('19.9K');
    expect(formatAp(-999)).toBe('-999');
    expect(formatAp(-1623)).toBe('-1.6K');
    expect(formatAp(Number.NaN)).toBe('0');
  });

  it('formatApInText はログやエラー文言の 1000 以上の AP 数値のみを K 単位へ変換する', () => {
    expect(formatApInText('(12, 34) の空き地を塗った (-1623 AP)')).toBe(
      '(12, 34) の空き地を塗った (-1.6K AP)'
    );
    expect(formatApInText('50 マス塗った（中核復活 2 マス / -1623 AP）')).toBe(
      '50 マス塗った（中核復活 2 マス / -1.6K AP）'
    );
    expect(formatApInText('自動塗りで「東軍」領土を 30 マス奪取 (-2500 AP)')).toBe(
      '自動塗りで「東軍」領土を 30 マス奪取 (-2.5K AP)'
    );
    expect(formatApInText('AP 設定を変更した（初期 1000 AP / 上限 9999 AP / 毎Tick補充 500〜1500 AP）')).toBe(
      'AP 設定を変更した（初期 1K AP / 上限 9.9K AP / 毎Tick補充 500〜1.5K AP）'
    );
    expect(
      formatApInText(
        'AP 設定を変更した（上限 1000 AP → 9999 AP / 毎Tick補充 500〜1500 AP → 1000〜2000 AP）'
      )
    ).toBe(
      'AP 設定を変更した（上限 1K AP → 9.9K AP / 毎Tick補充 500〜1.5K AP → 1K〜2K AP）'
    );
    expect(formatApInText('管理者により全プレイヤーの AP を +1500 変更した')).toBe(
      '管理者により全プレイヤーの AP を +1.5K 変更した'
    );
    expect(formatApInText('APが不足しています（必要: 1623 AP / 保有: 1000 AP）')).toBe(
      'APが不足しています（必要: 1.6K AP / 保有: 1K AP）'
    );
    expect(formatApInText('(12, 34) の空き地を塗った (-10 AP)')).toBe(
      '(12, 34) の空き地を塗った (-10 AP)'
    );
  });

  it('formatApInText は座標やマス数など AP 以外の数値を誤変換しない', () => {
    expect(formatApInText('(1200, 3400) の空き地を塗った (-1623 AP)')).toBe(
      '(1200, 3400) の空き地を塗った (-1.6K AP)'
    );
    expect(formatApInText('1200 マス塗った (-500 AP)')).toBe('1200 マス塗った (-500 AP)');
    expect(formatApInText('1000×1000 盤面')).toBe('1000×1000 盤面');
  });

  it('tokenizeApText は変換箇所の元の正確文字列を raw に保持する', () => {
    expect(tokenizeApText('(12, 34) を塗った (-1623 AP)')).toEqual([
      { kind: 'text', text: '(12, 34) を塗った (' },
      { kind: 'ap', text: '-1.6K AP', raw: '-1623 AP' },
      { kind: 'text', text: ')' },
    ]);
    expect(tokenizeApText('(12, 34) を塗った (-50 AP)')).toEqual([
      { kind: 'text', text: '(12, 34) を塗った (-50 AP)' },
    ]);
  });

  it('管理者APログの 10000 AP・1623 AP と接尾辞なしの符号付きAPを桁崩れなく変換する', () => {
    expect(tokenizeApText('全プレイヤーの AP を 10000 AP に設定した')).toEqual([
      { kind: 'text', text: '全プレイヤーの AP を ' },
      { kind: 'ap', text: '10K AP', raw: '10000 AP' },
      { kind: 'text', text: ' に設定した' },
    ]);
    expect(tokenizeApText('全プレイヤーの AP を 1623 AP に設定した')).toEqual([
      { kind: 'text', text: '全プレイヤーの AP を ' },
      { kind: 'ap', text: '1.6K AP', raw: '1623 AP' },
      { kind: 'text', text: ' に設定した' },
    ]);
    expect(tokenizeApText('管理者により AP が +1623 変更された')).toEqual([
      { kind: 'text', text: '管理者により AP が ' },
      { kind: 'ap', text: '+1.6K', raw: '+1623' },
      { kind: 'text', text: ' 変更された' },
    ]);
    expect(tokenizeApText('管理者により AP が -10000 変更された')).toEqual([
      { kind: 'text', text: '管理者により AP が ' },
      { kind: 'ap', text: '-10K', raw: '-10000' },
      { kind: 'text', text: ' 変更された' },
    ]);
  });
});
