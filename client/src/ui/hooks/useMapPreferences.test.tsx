import { render } from 'preact';
import { afterEach, expect, it, vi } from 'vitest';
import { FakeDocument } from '../testFakeDom';
import { useMapPreferences } from './useMapPreferences';

afterEach(() => { vi.unstubAllGlobals(); });

it('複数選択の同盟・保護国支援は初回オンで、再マウント後も最後の選択を保つ', () => {
  const values = new Map<string, string>();
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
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
    prefs.handleToggleMultiSupport(enabled);
    render(null, container);
    render(<Probe />, container);
    expect(prefs.multiSupport).toBe(enabled);
  }
  render(null, container);
});
