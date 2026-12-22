import { render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { FakeDocument } from '../ui/testFakeDom';
import { uint8ArrayToBase64 } from '../shared/timelapse';

const { upload, dispose } = vi.hoisted(() => ({ upload: vi.fn(), dispose: vi.fn() }));
vi.mock('../renderer/glRenderer', () => ({
  subscribeReducedMotion: () => () => {},
  BoardGLRenderer: class {
    camera = { zoom: 1 };
    uploadFullBoard = upload;
    dispose = dispose;
    updateFactionMetadata() {}
    requestRender() {}
  },
}));

it('独立ビューアの失敗時は表示位置を保持し、再試行・前後移動・次の全量への復帰を区別する', async () => {
  const doc = new FakeDocument();
  doc.hidden = true;
  const meta = {
    version: 2, season_id: 1, max_layers: 10, assimilation_required_ticks: 10, factions: [],
    initial_settings: { overlayMode: 0, showFactionNames: false, showLeaderboard: false },
    frames: [0, 1, 2, 3].map(i => ({
      id: i + 1, tick_number: i * 10, board_width: i === 3 ? 2 : 4, board_height: i === 3 ? 4 : 2,
      created_at: '2026-12-16T00:00:00Z', encoding: i === 2 ? 1 : 0, keyframe_id: i === 2 ? 2 : undefined,
    })),
  };
  const data = new Blob([new Uint8Array(4 * 2 * 8)]).stream().pipeThrough(new CompressionStream('gzip'));
  const valid = uint8ArrayToBase64(new Uint8Array(await new Response(data).arrayBuffer()));
  const elements = [valid, valid, 'broken!', valid].map(textContent => ({ textContent }));
  Object.assign(doc, {
    getElementById(id: string) {
      if (id === 'app') return doc.body;
      if (id === 'seiryokuzu-timelapse-meta') return { textContent: JSON.stringify(meta) };
      if (id === 'seiryokuzu-timelapse-standalone-style') return {};
      return null;
    },
    querySelectorAll: () => elements,
  });
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', Object.assign(new EventTarget(), { innerWidth: 1200, innerHeight: 800 }));
  const slider = () => doc.body.findAll(el => el.tagName === 'INPUT' && el.type === 'range')[0];
  const tick = () => doc.body.findAll(el => el.tagName === 'SPAN' && el.textContent.startsWith('Tick #'))[0]?.textContent;
  const button = (text: string) => doc.body.findButtons().find(el => el.textContent.includes(text))!;
  const click = (text: string) => act(() => button(text).click());
  try {
    await act(async () => { await import('./main'); });
    await vi.waitFor(() => expect(tick()).toBe('Tick #0'));
    act(() => slider().triggerInput('2'));
    await vi.waitFor(() => expect(button('再試行')).toBeDefined());
    expect(tick()).toBe('Tick #0');
    expect(Number(slider().value)).toBe(0);
    expect(button('前へ').disabled).toBe(true);
    expect(upload).toHaveBeenCalledOnce();
    click('再試行');
    await vi.waitFor(() => expect(button('再試行')).toBeDefined());
    expect(upload).toHaveBeenCalledOnce();
    click('次へ ▶');
    await vi.waitFor(() => expect(tick()).toBe('Tick #10'));
    click('次へ ▶');
    await vi.waitFor(() => expect(button('次の全量フレームへ')).toBeDefined());
    expect(tick()).toBe('Tick #10');
    click('次の全量フレームへ');
    await vi.waitFor(() => expect(tick()).toBe('Tick #30'));
    expect(upload).toHaveBeenLastCalledWith(expect.any(Uint8Array), 2, undefined, 4, false);
    expect(button('次へ ▶').disabled).toBe(true);
    expect(button('再試行')).toBeUndefined();
    act(() => {
      slider().triggerInput('2');
      slider().triggerInput('0');
    });
    await vi.waitFor(() => expect(tick()).toBe('Tick #0'));
    expect(button('再試行')).toBeUndefined();
  } finally {
    act(() => render(null, doc.body as unknown as Element));
    vi.unstubAllGlobals();
  }
  expect(dispose).toHaveBeenCalledOnce();
});
