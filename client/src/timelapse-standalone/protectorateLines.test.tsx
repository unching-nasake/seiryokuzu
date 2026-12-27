import { render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { FakeDocument } from '../ui/testFakeDom';
import {
  TimelapseFrameReconstructor,
  resolveStandaloneOverlayMode,
  uint8ArrayToBase64,
} from '../shared/timelapse';

const {
  updateFactionMetadata,
  renderProtectorateLines,
  dispose,
} = vi.hoisted(() => ({
  updateFactionMetadata: vi.fn(),
  renderProtectorateLines: vi.fn(),
  dispose: vi.fn(),
}));

const upload = vi.fn();
let capturedOnAfterRender: (() => void) | null = null;

vi.mock('../renderer/glRenderer', () => ({
  subscribeReducedMotion: () => () => {},
  BoardGLRenderer: class {
    camera = { cx: 2, cy: 1, zoom: 10 };
    overlayMode = 6;
    getCssSize = () => ({ width: 800, height: 600 });
    uploadFullBoard = upload;
    dispose = dispose;
    updateFactionMetadata = updateFactionMetadata;
    requestRender() {}
    set onAfterRender(fn: (() => void) | null) {
      capturedOnAfterRender = fn;
    }
    get onAfterRender() {
      return capturedOnAfterRender;
    }
  },
}));

vi.mock('../shared/timelapseWarLines', async () => {
  const actual = await vi.importActual<typeof import('../shared/timelapseWarLines')>(
    '../shared/timelapseWarLines'
  );
  return {
    ...actual,
    renderProtectorateLines2d: renderProtectorateLines,
  };
});

vi.mock('../shared/boardViewport', async () => {
  const actual = await vi.importActual<typeof import('../shared/boardViewport')>(
    '../shared/boardViewport'
  );
  return {
    ...actual,
    prepareOverlay: () => ({ ctx: {}, dpr: 1, cssW: 800, cssH: 600 }),
  };
});

vi.mock('../shared/factionLabels', async () => {
  const actual = await vi.importActual<typeof import('../shared/factionLabels')>(
    '../shared/factionLabels'
  );
  return {
    ...actual,
    computeFactionLabelAnchors: () => [
      { factionId: 1, centerX: 0, centerY: 0, cellCount: 1, isPrimary: true },
      { factionId: 2, centerX: 1, centerY: 0, cellCount: 1, isPrimary: true },
    ],
    renderFactionLabels2d: () => {},
  };
});

it('書き出しHTMLは成立前・成立後・解除後の保護関係線を確定表示フレームから描く', async () => {
  expect(resolveStandaloneOverlayMode(6)).toBe(6);

  const doc = new FakeDocument();
  doc.hidden = true;
  const meta = {
    version: 2,
    season_id: 1,
    max_layers: 10,
    assimilation_required_ticks: 10,
    factions: [
      { id: 1, name: '宗主国A', color_id: 1 },
      { id: 2, name: '保護国B', color_id: 2 },
    ],
    diplomacy_snapshots: [
      { from_frame_id: 1, state: { wars: [], campaigns: [], truces: [], alliances: [], protectorates: [] } },
      {
        from_frame_id: 2,
        state: {
          wars: [],
          campaigns: [],
          truces: [],
          alliances: [],
          protectorates: [{ suzerain: 1, protectorate: 2 }],
        },
      },
      { from_frame_id: 3, state: { wars: [], campaigns: [], truces: [], alliances: [], protectorates: [] } },
    ],
    initial_settings: { overlayMode: 6, showFactionNames: true, showLeaderboard: false },
    frames: [0, 1, 2].map((i) => ({
      id: i + 1,
      tick_number: i * 10,
      board_width: 4,
      board_height: 2,
      created_at: '2026-12-20T00:00:00Z',
      encoding: 0,
    })),
  };

  const raw = new Uint8Array(4 * 2 * 8);
  const data = new Blob([raw]).stream().pipeThrough(new CompressionStream('gzip'));
  const valid = uint8ArrayToBase64(new Uint8Array(await new Response(data).arrayBuffer()));
  const elements = [valid, valid, valid].map((textContent) => ({ textContent }));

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
  vi.stubGlobal(
    'window',
    Object.assign(new EventTarget(), {
      innerWidth: 1200,
      innerHeight: 800,
      devicePixelRatio: 1,
    })
  );

  const slider = () => doc.body.findAll((el) => el.tagName === 'INPUT' && el.type === 'range')[0];
  const tick = () =>
    doc.body.findAll((el) => el.tagName === 'SPAN' && el.textContent.startsWith('Tick #'))[0]
      ?.textContent;
  const button = (text: string) =>
    doc.body.findButtons().find((el) => el.textContent.includes(text))!;
  const click = (text: string) => act(() => button(text).click());

  try {
    await act(async () => {
      await import('./main');
    });
    await vi.waitFor(() => expect(tick()).toBe('Tick #0'));

    // Frame 1 (成立前): 保護関係線を描かない
    renderProtectorateLines.mockClear();
    capturedOnAfterRender?.();
    expect(renderProtectorateLines).not.toHaveBeenCalled();

    // Bの復元を保留して停止し、遅着してもAから進まない。再開はBへ一度だけ。
    click('一時停止');
    doc.hidden = false;
    const original = TimelapseFrameReconstructor.prototype.reconstructAt;
    let release!: () => void;
    const gate = new Promise<void>(resolve => { release = resolve; });
    const restore = vi.spyOn(TimelapseFrameReconstructor.prototype, 'reconstructAt')
      .mockImplementationOnce(async function (this: TimelapseFrameReconstructor, ...args) {
        await gate;
        return original.apply(this, args);
      });
    upload.mockClear();
    vi.useFakeTimers();
    try {
      click('▶ 再生');
      await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
      expect(restore).toHaveBeenCalledOnce();
      click('一時停止');
      release();
      await act(async () => { await restore.mock.results[0].value; });
      expect(upload).not.toHaveBeenCalled();
      expect(tick()).toBe('Tick #0');
      click('▶ 再生');
      await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
      doc.hidden = true;
    } finally {
      vi.useRealTimers();
      restore.mockRestore();
    }
    // Frame 2 (成立後): 保護関係線を描く
    await vi.waitFor(() => expect(tick()).toBe('Tick #10'));
    expect(upload).toHaveBeenCalled();
    renderProtectorateLines.mockClear();
    capturedOnAfterRender?.();
    expect(renderProtectorateLines).toHaveBeenCalledOnce();
    expect(renderProtectorateLines).toHaveBeenCalledWith(
      expect.anything(),
      expect.objectContaining({
        protectorates: [{ suzerain_faction_id: 1, protectorate_faction_id: 2 }],
      })
    );

    // Frame 3 (解除後): 保護関係線を描かない
    click('次へ ▶');
    await vi.waitFor(() => expect(tick()).toBe('Tick #20'));
    renderProtectorateLines.mockClear();
    capturedOnAfterRender?.();
    expect(renderProtectorateLines).not.toHaveBeenCalled();

    // シークで Frame 2 へ戻ると再び描く
    act(() => slider().triggerInput('1'));
    await vi.waitFor(() => expect(tick()).toBe('Tick #10'));
    expect(upload).toHaveBeenCalled();
    renderProtectorateLines.mockClear();
    capturedOnAfterRender?.();
    expect(renderProtectorateLines).toHaveBeenCalledOnce();
    expect(renderProtectorateLines).toHaveBeenCalledWith(
      expect.anything(),
      expect.objectContaining({
        protectorates: [{ suzerain_faction_id: 1, protectorate_faction_id: 2 }],
      })
    );
  } finally {
    act(() => render(null, doc.body as unknown as Element));
    vi.unstubAllGlobals();
  }
  expect(dispose).toHaveBeenCalledOnce();
});
