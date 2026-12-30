import { render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { FakeDocument } from '../ui/testFakeDom';
import { uint8ArrayToBase64 } from '../shared/timelapse';

const { upload, dispose, createdRenderers } = vi.hoisted(() => ({
  upload: vi.fn(),
  dispose: vi.fn(),
  createdRenderers: [] as Array<{ showBorders?: boolean; showGrid?: boolean; showCoreMarker?: boolean }>,
}));
vi.mock('../renderer/glRenderer', () => ({
  subscribeReducedMotion: () => () => {},
  BoardGLRenderer: class {
    camera = { zoom: 1 };
    showBorders?: boolean;
    showGrid?: boolean;
    showCoreMarker?: boolean;
    uploadFullBoard = upload;
    dispose = dispose;
    constructor() {
      createdRenderers.push(this);
    }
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

it('独立ビューアは 6 で同盟表示に切り替え、ボタンやその内部要素の Space を横取りしない', async () => {
  vi.resetModules();
  const doc = new FakeDocument();
  doc.hidden = true;
  const meta = {
    version: 2, season_id: 1, max_layers: 10, assimilation_required_ticks: 10, factions: [],
    initial_settings: { overlayMode: 0, showFactionNames: false, showLeaderboard: false },
    frames: [0, 1].map(i => ({
      id: i + 1, tick_number: i * 10, board_width: 4, board_height: 2,
      created_at: '2026-12-16T00:00:00Z', encoding: 0,
    })),
  };
  const data = new Blob([new Uint8Array(4 * 2 * 8)]).stream().pipeThrough(new CompressionStream('gzip'));
  const valid = uint8ArrayToBase64(new Uint8Array(await new Response(data).arrayBuffer()));
  const elements = [valid, valid].map(textContent => ({ textContent }));
  Object.assign(doc, {
    getElementById(id: string) {
      if (id === 'app') return doc.body;
      if (id === 'seiryokuzu-timelapse-meta') return { textContent: JSON.stringify(meta) };
      if (id === 'seiryokuzu-timelapse-standalone-style') return {};
      return null;
    },
    querySelectorAll: () => elements,
  });
  const win = Object.assign(new EventTarget(), { innerWidth: 1200, innerHeight: 800 });
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', win);
  const dispatchKey = (target: unknown, key: string) => {
    const ev = new Event('keydown', { cancelable: true }) as KeyboardEvent;
    Object.defineProperties(ev, {
      key: { value: key },
      target: { value: target },
      isComposing: { value: false },
      keyCode: { value: key === ' ' ? 32 : 0 },
      ctrlKey: { value: false },
      metaKey: { value: false },
      altKey: { value: false },
      shiftKey: { value: false },
    });
    win.dispatchEvent(ev);
    return ev;
  };
  try {
    await act(async () => { await import('./main'); });
    const tick = () => doc.body.findAll(el => el.tagName === 'SPAN' && el.textContent.startsWith('Tick #'))[0]?.textContent;
    await vi.waitFor(() => expect(tick()).toBe('Tick #0'));

    const allianceLegend = () => doc.body.findAll(el => el.getAttribute('aria-label') === '同盟凡例');
    expect(allianceLegend()).toHaveLength(0);
    act(() => { dispatchKey(doc.body, '6'); });
    expect(allianceLegend()).toHaveLength(1);
    act(() => { dispatchKey(doc.body, '1'); });
    expect(allianceLegend()).toHaveLength(0);

    const btn = doc.body.findButtons()[0]!;
    Object.assign(btn, {
      closest: (sel: string) => (sel.includes('button') ? btn : null),
    });
    const btnSpace = dispatchKey(btn, ' ');
    expect(btnSpace.defaultPrevented).toBe(false);

    const innerChild = {
      tagName: 'SPAN',
      closest: (sel: string) => (sel.includes('button') ? btn : null),
    };
    const innerSpace = dispatchKey(innerChild, ' ');
    expect(innerSpace.defaultPrevented).toBe(false);

    // 対照: 背景(body)の Space は再生切替として処理(preventDefault)される
    const bgSpace = dispatchKey(doc.body, ' ');
    expect(bgSpace.defaultPrevented).toBe(true);
  } finally {
    act(() => render(null, doc.body as unknown as Element));
    vi.unstubAllGlobals();
  }
});

it.each([
  { label: 'showBorders=false', value: false, expected: false },
  { label: 'showBorders=true', value: true, expected: true },
  { label: '旧形式(未指定)', value: undefined, expected: true },
])('独立ビューアは initial_settings の国境表示設定を復元する（$label）', async ({ value, expected }) => {
  vi.resetModules();
  createdRenderers.length = 0;
  const doc = new FakeDocument();
  doc.hidden = true;
  const meta = {
    version: 2, season_id: 1, max_layers: 10, assimilation_required_ticks: 10, factions: [],
    initial_settings: {
      overlayMode: 0,
      showFactionNames: false,
      showLeaderboard: false,
      ...(value !== undefined ? { showBorders: value } : {}),
    },
    frames: [{ id: 1, tick_number: 0, board_width: 4, board_height: 2, created_at: '2026-12-16T00:00:00Z', encoding: 0 }],
  };
  const data = new Blob([new Uint8Array(4 * 2 * 8)]).stream().pipeThrough(new CompressionStream('gzip'));
  const valid = uint8ArrayToBase64(new Uint8Array(await new Response(data).arrayBuffer()));
  Object.assign(doc, {
    getElementById(id: string) {
      if (id === 'app') return doc.body;
      if (id === 'seiryokuzu-timelapse-meta') return { textContent: JSON.stringify(meta) };
      if (id === 'seiryokuzu-timelapse-standalone-style') return {};
      return null;
    },
    querySelectorAll: () => [{ textContent: valid }],
  });
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', Object.assign(new EventTarget(), { innerWidth: 1200, innerHeight: 800 }));
  try {
    await act(async () => { await import('./main'); });
    await vi.waitFor(() => expect(createdRenderers).toHaveLength(1));
    expect(createdRenderers[0].showBorders).toBe(expected);
  } finally {
    act(() => render(null, doc.body as unknown as Element));
    vi.unstubAllGlobals();
  }
});
