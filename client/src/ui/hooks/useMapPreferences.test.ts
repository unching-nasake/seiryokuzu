import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  loadCompactTimelapsePanelPref,
  saveCompactTimelapsePanelPref,
} from './useMapPreferences';

describe('useMapPreferences compact timelapse panel persistence', () => {
  const store = new Map<string, string>();

  beforeEach(() => {
    store.clear();
    vi.stubGlobal('localStorage', {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('未保存時は leaderboard を既定とし、eventLog・leaderboard・null を再読み込み相当で復元できる', () => {
    expect(loadCompactTimelapsePanelPref()).toBe('leaderboard');

    saveCompactTimelapsePanelPref('eventLog');
    expect(loadCompactTimelapsePanelPref()).toBe('eventLog');

    saveCompactTimelapsePanelPref(null);
    expect(loadCompactTimelapsePanelPref()).toBeNull();

    saveCompactTimelapsePanelPref('leaderboard');
    expect(loadCompactTimelapsePanelPref()).toBe('leaderboard');

    // 不正値が入っていても既定値へ安全にフォールバックする
    store.set('seiryokuzu_timelapse_compact_panel', 'unexpected');
    expect(loadCompactTimelapsePanelPref()).toBe('leaderboard');
  });
});
