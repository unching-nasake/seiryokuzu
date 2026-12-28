import { render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import { FakeDocument } from '../testFakeDom';
import { useMapPreferences } from './useMapPreferences';

afterEach(() => { vi.unstubAllGlobals(); });

it.each(['未保存', '破損', '保存失敗'])('複数選択の支援は同じ画面ですぐ反映し、再マウント時は保存値を使う（%s）', (scenario) => {
  const values = new Map<string, string>();
  if (scenario === '破損') values.set('seiryokuzu_multi_support', 'invalid');
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (scenario === '保存失敗') throw new Error('storage unavailable');
      values.set(key, value);
    },
  });
  vi.stubGlobal('document', new FakeDocument());
  const container = document.createElement('div');
  let prefs!: ReturnType<typeof useMapPreferences>;
  function Probe() {
    prefs = useMapPreferences();
    return null;
  }

  render(<Probe />, container);
  expect(prefs.multiSupport).toBe(true);
  for (const enabled of [false, true]) {
    act(() => prefs.handleToggleMultiSupport(enabled));
    expect(prefs.multiSupport).toBe(enabled);
    render(null, container);
    render(<Probe />, container);
    expect(prefs.multiSupport).toBe(scenario === '保存失敗' ? true : enabled);
  }
  render(null, container);
});
