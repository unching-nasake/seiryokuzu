import { h, options, render } from 'preact';
import { act } from 'preact/test-utils';
import { FakeDocument } from '../testFakeDom';
import { api } from '../../shared/api';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  getTimelapseCacheLimit,
  putTimelapseCacheEntry,
  touchTimelapseCacheEntry,
} from '../../shared/timelapse';
import { fetchTimelapseFrame, useTimelapseController, type TimelapseCacheEntry, type UseTimelapseControllerParams } from './useTimelapseController';

function mountTimelapseController(doc: FakeDocument) {
  const root = doc.body as unknown as Element;
  const params = {
    glPlaybackReady: true,
    logicWorkerRef: { current: null as null | { postMessage: ReturnType<typeof vi.fn> } },
    stateRef: { current: { season: { game_title: 'test' } } },
    rendererRef: { current: { invalidateRestoreUpload: vi.fn(), requestRender: vi.fn(), uploadFullBoard: vi.fn(), updateFactionMetadata: vi.fn() } },
    labelGenRef: { current: 0 }, labelDirtyRef: {}, labelFailRetryCountRef: {}, factionLabelsRef: {},
    labelRecomputeInFlightRef: {}, pendingFocusFactionRef: {}, showFactionNamesRef: { current: false },
    clearScheduledLabelRecomputeRef: { current: vi.fn() }, clearLabelFailRetryRef: { current: vi.fn() },
    onBeforeEnterTimelapseRef: { current: vi.fn() }, setMobileMenuOpen: vi.fn(),
    setHighlightedLogArea: vi.fn(), addToast: vi.fn(),
  };
  let controller!: ReturnType<typeof useTimelapseController>;
  function Host() {
    controller = useTimelapseController(params as unknown as UseTimelapseControllerParams);
    return null;
  }
  act(() => render(h(Host, {}), root));
  return { params, read: () => controller, rerender: () => act(() => render(h(Host, {}), root)), unmount: () => act(() => render(null, root)) };
}

function gate<T>() {
  let release!: (value: T) => void;
  const promise = new Promise<T>(resolve => { release = resolve; });
  return { promise, release };
}

function setupPlayback() {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const seasons = [1, 2].map(season_id => ({
    season_id, season_number: season_id, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10,
  }));
  vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons });
  vi.spyOn(api, 'listTimelapseFrames').mockImplementation(async id => ({
    season: seasons[id - 1], factions: [], frames: (id === 1 ? [1, 2, 3] : [4]).map(frame => ({
      id: frame, board_width: 4, board_height: 4, tick_number: frame, created_at: '',
    })),
  }));
  const host = mountTimelapseController(doc);
  act(() => host.read().setTimelapseSpeed(8));
  return host;
}

const frameResponse = () => new Response(new Uint8Array(128));
const flushPlayback = () => act(async () => { await vi.advanceTimersByTimeAsync(0); });
async function nextPlayback() {
  await act(async () => { await vi.advanceTimersToNextTimerAsync(); });
  await flushPlayback();
}

describe('タイムラプスフレーム取得', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it.each(['network', '429', '404', 'broken', 'pause', 'stop', 'seek', 'switch', 'repeat'])(
    '8倍速の先読み失敗を表示時だけ再取得し、失効後は反映しない %s', async mode => {
      const host = setupPlayback();
      const first = gate<void>();
      const retry = gate<Response>();
      const calls = [0, 0, 0, 0, 0];
      vi.stubGlobal('fetch', async (url: string) => {
        const id = Number(url.match(/frames\/(\d+)/)![1]);
        calls[id]++;
        if (id !== 3) return frameResponse();
        if (calls[id] > 1) return retry.promise;
        await first.promise;
        if (mode === 'network') throw new TypeError('offline');
        if (mode === 'broken') return new Response(new Uint8Array(1));
        return new Response(null, { status: mode === '404' ? 404 : 429 });
      });
      try {
        await act(() => host.read().openTimelapse());
        await flushPlayback();
        expect(host.read().timelapseDisplayedIndex).toBe(0);
        expect(calls.slice(1, 4)).toEqual([1, 1, 1]);
        first.release();
        await flushPlayback();
        await nextPlayback();
        expect(host.read().timelapseDisplayedIndex).toBe(1);
        expect(calls[3]).toBe(1);
        if (mode === 'pause') {
          act(() => host.read().timelapseControls.bar.onTogglePlay());
          expect(host.read().timelapsePlaying).toBe(false);
          expect(calls[3]).toBe(1);
          return;
        }
        if (mode === 'network' || mode === '429') retry.release(frameResponse());
        await nextPlayback();
        if (mode === '404' || mode === 'broken') {
          expect(calls[3]).toBe(1);
          expect(host.read().timelapseLoadFailed).toBe(true);
          return;
        }
        expect(calls.slice(1, 4)).toEqual([1, 1, 2]);
        if (mode === 'stop') act(() => host.read().timelapseControls.bar.onTogglePlay());
        if (mode === 'seek') act(() => host.read().timelapseControls.bar.onSeekIndex(0));
        if (mode === 'switch') await act(() => host.read().openTimelapse(2));
        retry.release(mode === 'repeat' ? new Response(null, { status: 429 }) : frameResponse());
        await flushPlayback();
        expect(calls[3]).toBe(2);
        expect(host.read().timelapseLoadFailed).toBe(mode === 'repeat');
        expect(host.read().lastTimelapseFrameIdRef.current).toBe(
          mode === 'seek' ? 1 : mode === 'switch' ? 4 : mode === 'repeat' || mode === 'stop' ? 2 : 3
        );
      } finally { host.unmount(); }
    }
  );

  it.each(['success', 'timeout', 'failure', 'stop', 'seek', 'switch', 'gl'])(
    '進行中の勢力名先行計算を表示要求に引き継ぐ %s', async mode => {
      const host = setupPlayback();
      vi.stubGlobal('window', globalThis);
      vi.stubGlobal('fetch', async () => frameResponse());
      const posts = vi.fn();
      const fallback = vi.fn();
      const terminate = vi.fn();
      const responses: Array<() => void> = [];
      const errors: Array<() => void> = [];
      vi.stubGlobal('Worker', class {
        onmessage?: (event: { data: unknown[] }) => void;
        onerror?: (error: Error) => void;
        terminate = terminate;
        postMessage() {
          posts();
          const respond = this.onmessage!;
          const fail = this.onerror!;
          responses.push(() => respond({ data: [] }));
          errors.push(() => fail(new Error('worker failed')));
        }
      });
      host.params.showFactionNamesRef.current = true;
      try {
        await act(() => host.read().openTimelapse());
        await flushPlayback();
        expect(posts).toHaveBeenCalledTimes(1);
        host.params.logicWorkerRef.current = { postMessage: fallback };
        await nextPlayback();
        expect(host.read().timelapseIndex).toBe(1);
        expect(host.read().timelapseDisplayedIndex).toBe(0);
        expect(fallback).not.toHaveBeenCalled();
        if (mode === 'success') {
          responses[0]();
          await flushPlayback();
          expect(host.read().timelapseDisplayedIndex).toBe(1);
          expect(host.read().timelapseCacheRef.current.get(2)?.labels).toEqual([]);
          expect(fallback).not.toHaveBeenCalled();
          expect(posts).toHaveBeenCalledTimes(2);
          await nextPlayback();
          responses[1]();
          await flushPlayback();
          expect(host.read().timelapseDisplayedIndex).toBe(2);
          expect(fallback).not.toHaveBeenCalled();
          return;
        }
        if (mode === 'timeout' || mode === 'failure') {
          await act(async () => { await vi.advanceTimersByTimeAsync(1199); });
          expect(fallback).not.toHaveBeenCalled();
          if (mode === 'failure') errors[0]();
          await flushPlayback();
          expect(fallback).toHaveBeenCalledTimes(mode === 'failure' ? 1 : 0);
          await act(async () => { await vi.advanceTimersByTimeAsync(1); });
          expect(fallback).toHaveBeenCalledTimes(1);
          expect(host.read().timelapseDisplayedIndex).toBe(1);
        } else {
          host.params.logicWorkerRef.current = null;
          if (mode === 'stop') act(() => host.read().timelapseControls.bar.onTogglePlay());
          if (mode === 'seek') act(() => host.read().timelapseControls.bar.onSeekIndex(2));
          if (mode === 'switch') await act(() => host.read().openTimelapse(2));
          if (mode === 'gl') {
            host.params.glPlaybackReady = false;
            host.rerender();
          }
          await flushPlayback();
          expect(host.read().lastTimelapseFrameIdRef.current).toBe(
            mode === 'seek' ? 3 : mode === 'switch' ? 4 : 1
          );
        }
        expect(terminate).toHaveBeenCalled();
        responses[0]();
        await flushPlayback();
        expect(host.read().timelapseCacheRef.current.get(2)?.labels).toBeUndefined();
        if (mode === 'gl') {
          host.params.glPlaybackReady = true;
          host.rerender();
          await flushPlayback();
          expect(host.read().timelapseDisplayedIndex).toBe(1);
        }
      } finally { host.unmount(); }
    }
  );

  it.each([80, 180])('8倍速で通信に%dmsかかる次のコマを重複取得せず表示する', async delay => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const season = {
      season_id: 1, season_number: 1, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10,
    };
    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons: [season] });
    vi.spyOn(api, 'listTimelapseFrames').mockResolvedValue({
      season, factions: [], frames: [1, 2, 3, 4, 5].map(id => ({
        id, board_width: 4, board_height: 4, tick_number: id, created_at: '',
      })),
    });
    const fetchFrame = vi.fn(async (url: string) => {
      if (!url.includes('/1?')) await new Promise(resolve => setTimeout(resolve, delay));
      return new Response(new Uint8Array(128));
    });
    vi.stubGlobal('fetch', fetchFrame);
    const host = mountTimelapseController(doc);
    try {
      act(() => host.read().setTimelapseSpeed(8));
      await act(() => host.read().openTimelapse());
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      for (let i = 0; i < 1500 && host.read().timelapseDisplayedIndex !== 4; i++) {
        await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      }
      expect(host.read().timelapseDisplayedIndex).toBe(4);
      expect(fetchFrame).toHaveBeenCalledTimes(5);
      // 112.5ms × 4回。タイマーの端数とテストの1ms刻みを許容する。
      expect(performance.now()).toBeGreaterThanOrEqual(448);
      expect(performance.now()).toBeLessThanOrEqual(454);
    } finally { host.unmount(); }
  });

  it.each(['success', 'missing', 'repeat', 'other'])('入室と切替の先頭版を一度だけ更新する %s', async mode => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const seasons = [1, 2].map(season_id => ({
      season_id, season_number: season_id, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10,
    }));
    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons });
    const attempts = [0, 0, 0];
    vi.spyOn(api, 'listTimelapseFrames').mockImplementation(async id => {
      const version = ++attempts[id];
      return { season: seasons[id - 1], factions: [],
        frames: id === 2 && version === 2 && mode === 'missing' ? [] : [
          { id, board_width: 4, board_height: 4, tick_number: 0, created_at: '', content_hash: 'h' + version },
        ] };
    });
    const fetchFrame = vi.fn(async (url: string) => {
      const second = url.includes('season_id=2');
      if (url.endsWith('v=h1') || (second && mode === 'repeat')) {
        return new Response(null, { status: 409, headers: second && mode === 'other'
          ? {} : { 'x-timelapse-version-mismatch': '1' } });
      }
      return new Response(new Uint8Array(128));
    });
    vi.stubGlobal('fetch', fetchFrame);
    const host = mountTimelapseController(doc);
    try {
      await act(() => host.read().openTimelapse());
      expect(host.read().lastTimelapseFrameIdRef.current).toBe(1);
      await act(() => host.read().openTimelapse(2));
      expect(attempts).toEqual([0, 2, mode === 'other' ? 1 : 2]);
      expect(host.read().lastTimelapseFrameIdRef.current).toBe(mode === 'success' ? 2 : 1);
      expect(fetchFrame).toHaveBeenCalledTimes(mode === 'other' || mode === 'missing' ? 3 : 4);
    } finally { host.unmount(); }
  });

  it.each([false, true, 'broken'] as const)('初回タイムアウト=%s では先頭フレーム確認後に切替し、切替先の404では元のシーズンを維持する', async timeout => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const container = doc.body as unknown as Element;
    const seasons = [2, 1].map(season_id => ({
      season_id, season_number: 1, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10,
    }));
    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValueOnce({ seasons: [] }).mockResolvedValue({ seasons });
    vi.spyOn(api, 'listTimelapseFrames').mockImplementation(async id => ({
      season: seasons.find(s => s.season_id === id)!,
      frames: [{ id, board_width: 100, board_height: 100, tick_number: 0, created_at: '' }],
      factions: [{ id: 1, name: String(id), color_id: id }],
    }));
    const frame = () => new Response(new Uint8Array(80000));
    const fetch = vi.fn();
    if (timeout === 'broken') {
      fetch.mockResolvedValueOnce(new Response(null, { status: 500 })).mockResolvedValueOnce(new Response(null, { status: 500 }));
    } else if (timeout) fetch.mockResolvedValueOnce({ ok: true, arrayBuffer: () => new Promise(() => {}) });
    fetch.mockResolvedValueOnce(frame()).mockResolvedValueOnce(new Response(null, { status: 404 }))
      .mockResolvedValueOnce(frame());
    vi.stubGlobal('fetch', fetch);
    const params = {
      rendererRef: { current: { invalidateRestoreUpload: vi.fn(), requestRender: vi.fn(), uploadFullBoard: vi.fn(), updateFactionMetadata: vi.fn() } },
      labelGenRef: { current: 0 }, labelDirtyRef: {}, labelFailRetryCountRef: {}, factionLabelsRef: {},
      labelRecomputeInFlightRef: {}, pendingFocusFactionRef: {}, showFactionNamesRef: { current: false },
      clearScheduledLabelRecomputeRef: { current: vi.fn() }, clearLabelFailRetryRef: { current: vi.fn() },
      onBeforeEnterTimelapseRef: { current: vi.fn() }, setMobileMenuOpen: vi.fn(),
      setHighlightedLogArea: vi.fn(), addToast: vi.fn(),
    };
    let controller!: ReturnType<typeof useTimelapseController>;
    function Host() {
      controller = useTimelapseController(params as unknown as UseTimelapseControllerParams);
      return null;
    }
    try {
      act(() => render(h(Host, {}), container));
      await act(() => controller.openTimelapse());
      expect(params.addToast).toHaveBeenCalledWith('まだタイムラプス履歴がありません', 'info');
      expect(api.listTimelapseFrames).not.toHaveBeenCalled();
      if (timeout === 'broken') {
        await act(() => controller.openTimelapse());
        expect(controller.timelapseSeasonControls.seasons).toEqual(seasons);
        expect(controller.timelapseOpenError?.seasonId).toBe(2);
        await act(() => controller.openTimelapse(2));
        expect(controller.timelapseMode).toBe(false);
        expect(params.onBeforeEnterTimelapseRef.current).not.toHaveBeenCalled();
        expect(params.rendererRef.current.uploadFullBoard).not.toHaveBeenCalled();
        // 中断を無視する旧一覧応答が別のシーズンの再生開始後に到着する。
        let release!: () => void;
        const started = new Promise<void>(ready => {
          vi.mocked(api.listTimelapseFrames).mockImplementationOnce(() => new Promise(resolve => {
            release = () => resolve({ season: seasons[0], frames: [], factions: [] });
            ready();
          }));
        });
        const late = controller.openTimelapse(2);
        await started;
        await act(() => controller.openTimelapse(1));
        await act(async () => { release(); await late; });
        await vi.waitFor(() => expect(controller.lastTimelapseFrameIdRef.current).toBe(1));
        expect(controller.timelapseFactions[0].color_id).toBe(1);
        expect(controller.timelapseOpenError).toBeNull();
        return;
      }
      if (timeout) {
        vi.useFakeTimers();
        const openPromise = controller.openTimelapse();
        await act(async () => {
          await vi.advanceTimersByTimeAsync(15_000);
          await openPromise;
        });
        // 先頭フレームがタイムアウトした場合はタイムラプスモードへ切り替わらない
        expect(controller.timelapseMode).toBe(false);
        expect(controller.timelapseLoading).toBe(false);
        expect(controller.timelapseCacheRef.current.size).toBe(0);
        vi.useRealTimers();
      }
      await act(() => controller.openTimelapse());
      await vi.waitFor(() => expect(controller.lastTimelapseFrameIdRef.current).toBe(2));
      expect(controller.timelapseMode).toBe(true);
      expect(controller.timelapseDisplayedIndex).toBe(0);
      await act(() => controller.openTimelapse(1));
      expect(controller.timelapseSeasonControls.selectedSeasonId).toBe(2);
      expect(controller.timelapseFactions[0].color_id).toBe(2);
      expect(controller.lastTimelapseFrameIdRef.current).toBe(2);
      await act(() => controller.openTimelapse(1));
      await vi.waitFor(() => expect(controller.lastTimelapseFrameIdRef.current).toBe(1));
      expect(controller.timelapseSeasonControls.selectedSeasonId).toBe(1);
      expect(fetch).toHaveBeenCalledTimes(timeout ? 4 : 3);
    } finally {
      render(null, container);
    }
  });

  it.each(['404', 'timeout', 'version', 'conflict', 'repeat', 'missing', 'switched'] as const)('先頭フレームの %s で切替せず、末尾フレームの %s でも確定表示の盤面・配色・バーが乖離しない', async mode => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const container = doc.body as unknown as Element;
    const season = {
      season_id: 1, season_number: 1, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10,
    };
    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons: [season] });
    vi.spyOn(api, 'listTimelapseFrames').mockResolvedValue({
      season,
      frames: [
        { id: 10, board_width: 4, board_height: 4, tick_number: 0, created_at: 't0' },
        { id: 20, board_width: 4, board_height: 4, tick_number: 5, created_at: 't5', content_hash: 'h1' },
      ],
      factions: [
        {
          id: 1,
          name: '勢力A',
          color_id: 9,
          color_history: [
            { from_frame_id: 10, color_id: 2 },
            { from_frame_id: 20, color_id: 9 },
          ],
        },
      ],
    });
    const makeFrame = () => new Response(new Uint8Array(4 * 4 * 8));
    const failResp = () =>
      mode !== '404' && mode !== 'timeout'
        ? new Response(null, { status: 409, headers: mode === 'conflict' ? {} : { 'x-timelapse-version-mismatch': '1' } })
        : mode === '404'
        ? new Response(null, { status: 404 })
        : ({ ok: true, arrayBuffer: () => new Promise(() => {}) } as unknown as Response);

    const fetchMock = vi.fn()
      .mockResolvedValueOnce(mode === 'timeout' ? failResp() : new Response(null, { status: 404 })) // 1回目: 先頭フレーム失敗
      .mockResolvedValueOnce(makeFrame()) // 2回目: 先頭フレーム成功
      .mockResolvedValueOnce(failResp()); // 3回目: 末尾フレーム失敗
    vi.stubGlobal('fetch', fetchMock);

    const updateFactionMetadata = vi.fn();
    const uploadFullBoard = vi.fn();
    const params = {
      rendererRef: { current: { invalidateRestoreUpload: vi.fn(), requestRender: vi.fn(), uploadFullBoard, updateFactionMetadata } },
      labelGenRef: { current: 0 }, labelDirtyRef: {}, labelFailRetryCountRef: {}, factionLabelsRef: {},
      labelRecomputeInFlightRef: {}, pendingFocusFactionRef: {}, showFactionNamesRef: { current: false },
      clearScheduledLabelRecomputeRef: { current: vi.fn() }, clearLabelFailRetryRef: { current: vi.fn() },
      onBeforeEnterTimelapseRef: { current: vi.fn() }, setMobileMenuOpen: vi.fn(),
      setHighlightedLogArea: vi.fn(), addToast: vi.fn(),
    };
    let controller!: ReturnType<typeof useTimelapseController>;
    function Host() {
      controller = useTimelapseController(params as unknown as UseTimelapseControllerParams);
      return null;
    }

    try {
      act(() => render(h(Host, {}), container));
      // 先頭フレーム失敗時はタイムラプスへ切り替わらない
      if (mode === 'timeout') {
        vi.useFakeTimers();
        const p = controller.openTimelapse();
        await act(async () => {
          await vi.advanceTimersByTimeAsync(15_000);
          await p;
        });
        vi.useRealTimers();
      } else {
        await act(() => controller.openTimelapse());
      }
      expect(controller.timelapseMode).toBe(false);
      expect(uploadFullBoard).not.toHaveBeenCalled();

      // 先頭フレーム成功で入室し、インデックス0の盤面・配色・バーが同期される
      if (mode === 'timeout') vi.useFakeTimers();
      await act(() => controller.openTimelapse());
      await vi.waitFor(() => expect(controller.lastTimelapseFrameIdRef.current).toBe(10));
      expect(controller.timelapseMode).toBe(true);
      expect(controller.timelapseDisplayedIndex).toBe(0);
      expect(updateFactionMetadata).toHaveBeenLastCalledWith(
        [{ id: 1, color_id: 2 }],
        0,
        new Set(),
        [],
        undefined,
        [],
        new Map([[1, '勢力A']])
      );

      // 末尾フレーム (index 1) へシークして失敗しても、確定表示 (displayedIndex)・盤面・配色は index 0 のまま維持される
      act(() => {
        controller.timelapseControls.bar.onSeekIndex(1);
      });
      if (mode === 'timeout') {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(15_000);
        });
        vi.useRealTimers();
      }
      await vi.waitFor(() => expect(controller.timelapseLoadFailed).toBe(true));
      expect(controller.timelapseIndex).toBe(1);
      expect(controller.timelapseDisplayedIndex).toBe(0);
      expect(controller.lastTimelapseFrameIdRef.current).toBe(10);
      expect(updateFactionMetadata).toHaveBeenLastCalledWith(
        [{ id: 1, color_id: 2 }],
        0,
        new Set(),
        [],
        undefined,
        [],
        new Map([[1, '勢力A']])
      );
      if (mode !== 'timeout' && mode !== '404') {
        vi.mocked(api.listTimelapseFrames).mockResolvedValueOnce({
          season: mode === 'switched' ? { ...season, season_id: 2 } : season,
          frames: mode === 'missing' ? [] : [
            { id: 20, board_width: 4, board_height: 4, tick_number: 5, created_at: 'new', content_hash: 'h2' },
          ], factions: [],
        });
        fetchMock.mockResolvedValueOnce(mode === 'repeat' ? failResp() : makeFrame());
        await act(async () => { controller.timelapseControls.bar.onRetryFrame(); });
        await vi.waitFor(() => expect(controller.timelapseLoading).toBe(false));
        expect(api.listTimelapseFrames).toHaveBeenCalledTimes(mode === 'conflict' ? 2 : 3);
        const unavailable = mode === 'missing' || mode === 'switched';
        expect(fetchMock).toHaveBeenCalledTimes(unavailable ? 3 : 4);
        if (!unavailable) expect(fetchMock.mock.calls[3][0]).toContain(mode === 'conflict' ? 'v=h1' : 'v=h2');
        expect(controller.lastTimelapseFrameIdRef.current).toBe(mode === 'repeat' || unavailable ? 10 : 20);
      }
    } finally {
      render(null, container);
    }
  });

  it.each([[503, 200, 2], [503, 503, 3], [404, 404, 1]])(
    '初回 %i、最終 %i のときリクエストは %i 回',
    async (first, last, count) => {
      vi.useFakeTimers();
      const fetch = vi.fn().mockResolvedValueOnce({ status: first }).mockResolvedValue({ status: last });
      vi.stubGlobal('fetch', fetch);
      const result = fetchTimelapseFrame(7, new AbortController().signal, 42);
      await vi.runAllTimersAsync();
      expect((await result).status).toBe(last);
      expect(fetch).toHaveBeenCalledTimes(count);
      expect(fetch.mock.calls.every(([url]) => url === '/api/timelapse/frames/7?season_id=42')).toBe(true);
    }
  );

  it.each([[404, 1], [503, 3]])('HTTP %i の未使用本文は最終応答まで破棄しステータスを保つ', async (status, count) => {
    vi.useFakeTimers();
    const cancel = vi.fn().mockRejectedValueOnce(new Error('cancel failed'))
      .mockReturnValue(new Promise(() => {}));
    const fetch = vi.fn(async () => new Response(new ReadableStream({ cancel }), { status }));
    vi.stubGlobal('fetch', fetch);
    const result = fetchTimelapseFrame(7, new AbortController().signal, 42);
    await vi.advanceTimersByTimeAsync(1500);
    expect(await result).toMatchObject({ status, raw: null });
    expect(cancel).toHaveBeenCalledTimes(count);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('ラベルの送信失敗と無応答で後続の計算を止めず、終了時に待機を解放する', async () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.body as unknown as Element;
    const postMessage = vi.fn().mockImplementationOnce(() => { throw new Error('送信失敗'); });
    let controller!: ReturnType<typeof useTimelapseController>;
    function Host() {
      controller = useTimelapseController({
        logicWorkerRef: { current: { postMessage } },
        labelGenRef: { current: 0 }, showFactionNamesRef: { current: true },
      } as unknown as UseTimelapseControllerParams);
      return null;
    }
    try {
      act(() => render(h(Host, {}), root));
      const data = { boardWidth: 1, boardHeight: 1, raw: new Uint8Array(8) };
      await controller.requestTimelapseLabels(1, data, 1200, true);
      expect(controller.inFlightTimelapseLabelsRef.current.size).toBe(0);
      await controller.requestTimelapseLabels(2, data);
      const third = controller.requestTimelapseLabels(3, data, 1200, true);
      expect(postMessage).toHaveBeenCalledTimes(2);
      vi.advanceTimersByTime(10_000);
      await third;
      expect(postMessage).toHaveBeenCalledTimes(3);
      expect([...controller.inFlightTimelapseLabelsRef.current.keys()]).toEqual([3]);
      controller.cleanupTimelapseOnUnmount();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      act(() => render(null, root));
    }
  });

  it('シーク先を変更した直後に旧フレームが到着しても盤面へ転送しない', async () => {
    const doc = new FakeDocument();
    doc.hidden = true;
    vi.stubGlobal('document', doc);
    const season = { season_id: 1, season_number: 1, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10 };
    const frames = [1, 2].map(id => ({
      id, board_width: id, board_height: 1, tick_number: id, created_at: 't',
    }));
    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons: [season] });
    vi.spyOn(api, 'listTimelapseFrames').mockResolvedValue({ season, frames, factions: [] });
    let finish!: (value: Response) => void;
    const slow = new Promise<Response>(resolve => { finish = resolve; });
    const fetch = vi.fn().mockResolvedValueOnce(new Response(new Uint8Array(8))).mockReturnValueOnce(slow);
    vi.stubGlobal('fetch', fetch);
    const { read, params, unmount } = mountTimelapseController(doc);
    const raf = options.requestAnimationFrame;
    const effects: Array<() => void> = [];
    try {
      await act(() => read().openTimelapse());
      act(() => read().timelapseControls.bar.onSeekIndex(1));
      expect(fetch).toHaveBeenCalledTimes(2);
      options.requestAnimationFrame = cb => { effects.push(cb); };
      read().timelapseControls.bar.onSeekIndex(0);
      finish(new Response(new Uint8Array(16)));
      await new Promise(resolve => setTimeout(resolve, 0));
      expect(read().timelapseIndex).toBe(0);
      expect(fetch.mock.calls[1][1].signal.aborted).toBe(true);
      expect(params.rendererRef.current.uploadFullBoard.mock.calls.map(args => args[1])).not.toContain(2);
      expect(read().lastTimelapseFrameIdRef.current).toBe(1);
    } finally {
      options.requestAnimationFrame = raf;
      for (const flush of effects) flush();
      unmount();
    }
  });

  it.each([413, 429, 503, 'viewer', 'cut'])('トーストなしでも保存失敗を表示しシーズン切替で解消 %s', async failure => {
    const host = setupPlayback();
    host.params.addToast.mockImplementation(() => {});
    vi.stubGlobal('fetch', async (url: string) => {
      if (url.includes('/frames/')) return frameResponse();
      if (url.includes('viewer')) return failure === 'viewer' ? new Response(null, { status: 502 })
        : new Response('document.getElementById("seiryokuzu-timelapse-frames")');
      if (failure === 'cut') return new Response(new ReadableStream({ start(c) { c.error(new TypeError('cut')); } }));
      return new Response(null, { status: Number(failure) });
    });
    try {
      await act(() => host.read().openTimelapse(1));
      await act(() => host.read().downloadTimelapseHtml({ overlayMode: 0, showFactionNames: false }));
      expect(host.read().timelapseDownloadError).toContain(failure === 'viewer' ? 'ビューア'
        : failure === 'cut' ? '300秒' : failure === 413 ? '容量上限' : '再試行');
      await act(() => host.read().openTimelapse(2));
      expect(host.read().timelapseDownloadError).toBeNull();
    } finally { host.unmount(); }
  });

  it('空のビューアと別シーズンの応答では保存せず、旧ビューアでも正しいシーズンなら保存する', async () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const link = doc.createElement('a');
    const click = vi.spyOn(link, 'click');
    Object.assign(link, { remove: () => doc.body.removeChild(link) });
    vi.spyOn(doc, 'createElement').mockReturnValue(link);
    const save = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:test');
    const revoke = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    const season = { season_id: 1, season_number: 10, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10 };
    const frame = { id: 1, board_width: 1, board_height: 1, tick_number: 0, created_at: 't' };
    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons: [season] });
    vi.spyOn(api, 'listTimelapseFrames').mockResolvedValue({ season, frames: [frame], factions: [] });
    const bundle = (season_id: number) => {
      const header = new TextEncoder().encode(JSON.stringify({
        ...season, season_id, version: 2, factions: [], frames: [{ ...frame, encoding: 0, gz_len: 1 }],
      }));
      const prefix = new Uint8Array(8);
      prefix.set([84, 76, 66, 49]);
      new DataView(prefix.buffer).setUint32(4, header.length, true);
      return new Response(new Blob([prefix, header, new Uint8Array([1])]));
    };
    const viewer = () => new Response('document.getElementById("seiryokuzu-timelapse-frames")');
    const fetch = vi.fn()
      .mockResolvedValueOnce(new Response(new Uint8Array(8)))
      .mockResolvedValueOnce(new Response(' '))
      .mockResolvedValueOnce(viewer()).mockResolvedValueOnce(bundle(2))
      .mockResolvedValueOnce(viewer()).mockResolvedValueOnce(new Response(null, { status: 413 }))
      .mockResolvedValueOnce(viewer()).mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockResolvedValueOnce(viewer()).mockResolvedValueOnce(bundle(1));
    vi.stubGlobal('fetch', fetch);
    const { read, params, unmount } = mountTimelapseController(doc);
    const download = () => read().downloadTimelapseHtml({ overlayMode: 0, showFactionNames: false });
    try {
      await act(() => read().openTimelapse(1));
      await act(download);
      expect(params.addToast).toHaveBeenLastCalledWith(expect.stringContaining('スクリプト形式'), 'error');
      expect(fetch).toHaveBeenCalledTimes(2);
      await act(download);
      expect(params.addToast).toHaveBeenLastCalledWith(expect.stringContaining('シーズン'), 'error');
      expect(save).not.toHaveBeenCalled();
      await act(download);
      expect(read().timelapseDownloadError).toContain('容量上限');
      await act(download);
      expect(read().timelapseDownloadError).toContain('再試行');
      await act(download);
      expect(read().timelapseDownloadError).toBeNull();
      expect(click).toHaveBeenCalledOnce();
      fetch.mockImplementationOnce((_url, { signal }) => new Promise((_resolve, reject) => {
        signal.addEventListener('abort', () => reject(signal.reason));
      }));
      await act(async () => {
        const pending = download();
        read().cancelTimelapseDownload();
        await pending;
      });
      expect(read().timelapseDownloadError).toBeNull();
      expect(read().timelapseDownloading).toBe(false);
      expect(await (save.mock.calls[0][0] as Blob).text()).toContain('id="seiryokuzu-timelapse-frames"');
      vi.advanceTimersByTime(10_000);
      expect(revoke).toHaveBeenCalledWith('blob:test');
    } finally {
      unmount();
    }
  });

  it('503後の待機と成功応答の本文を最初のリクエストから15秒で打ち切る', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0);
    const read = vi.fn(() => new Promise(() => {}));
    const fetch = vi.fn().mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockResolvedValueOnce({ ok: true, arrayBuffer: read });
    vi.stubGlobal('fetch', fetch);
    const controller = new AbortController();
    const result = fetchTimelapseFrame(7, controller.signal, 42);
    const failed = expect(result).rejects.toMatchObject({ name: 'TimeoutError' });
    await vi.advanceTimersByTimeAsync(249);
    expect(fetch).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(read).toHaveBeenCalledOnce();
    const signal = fetch.mock.calls[1][1].signal;
    await vi.advanceTimersByTimeAsync(14_749);
    expect(signal.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    await failed;
    expect(signal.aborted).toBe(true);
    expect(controller.signal.aborted).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each(['headers', 'body', 'cancel'])('%s 待ちで期限と手動中断を区別し再試行できる', async stage => {
    vi.useFakeTimers();
    const stalled = new Promise<never>(() => {});
    const fetch = vi.fn().mockReturnValueOnce(stage === 'headers'
      ? stalled : Promise.resolve({ ok: true, arrayBuffer: () => stalled }))
      .mockResolvedValue(new Response(new Uint8Array([1])));
    vi.stubGlobal('fetch', fetch);
    const controller = new AbortController();
    const result = fetchTimelapseFrame(7, controller.signal, 42);
    const failure = expect(result).rejects.toMatchObject({ name: stage === 'cancel' ? 'AbortError' : 'TimeoutError' });
    await vi.advanceTimersByTimeAsync(1);
    if (stage === 'cancel') controller.abort();
    else await vi.advanceTimersByTimeAsync(15_000);
    await failure;
    expect(fetch.mock.calls[0][1].signal.aborted).toBe(true);
    expect(controller.signal.aborted).toBe(stage === 'cancel');
    expect(vi.getTimerCount()).toBe(0);
    const retry = await fetchTimelapseFrame(7, new AbortController().signal, 42);
    expect(retry.raw?.byteLength).toBe(1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('再試行待ちの中断でタイマーを解除する', async () => {
    vi.useFakeTimers();
    const fetch = vi.fn().mockResolvedValue({ status: 503 });
    vi.stubGlobal('fetch', fetch);
    const controller = new AbortController();
    const result = fetchTimelapseFrame(7, controller.signal, 42);
    await vi.advanceTimersByTimeAsync(1);
    expect(vi.getTimerCount()).toBe(2);
    controller.abort();
    await expect(result).rejects.toMatchObject({ name: 'AbortError' });
    expect(vi.getTimerCount()).toBe(0);
    expect(fetch).toHaveBeenCalledTimes(1);
  });
});

function makeEntry(boardSize: number): TimelapseCacheEntry {
  return { gpu: new Uint8Array(4), boardWidth: boardSize, boardHeight: boardSize };
}

describe('timelapse LRU cache helpers', () => {
  it('1000x1000 マップ時の上限を超えると最古の未使用フレームから退避し、参照済みフレームを保持する', () => {
    const boardSize = 1000;
    const limit = getTimelapseCacheLimit(boardSize);
    expect(limit).toBeGreaterThanOrEqual(2);

    const cache = new Map<number, TimelapseCacheEntry>();
    for (let id = 1; id <= limit; id++) {
      putTimelapseCacheEntry(cache, id, makeEntry(boardSize), limit);
    }
    expect(cache.size).toBe(limit);

    // フレーム 1 を参照して最新化すると、次に追加したときに退避されるのはフレーム 2 になる
    expect(touchTimelapseCacheEntry(cache, 1)).toBeDefined();
    putTimelapseCacheEntry(cache, limit + 1, makeEntry(boardSize), limit);

    expect(cache.size).toBe(limit);
    expect(cache.has(1)).toBe(true);
    expect(cache.has(2)).toBe(false);
    expect(cache.has(limit + 1)).toBe(true);
  });

  it('未登録フレームの touch は undefined を返しキャッシュを変更しない', () => {
    const cache = new Map<number, TimelapseCacheEntry>();
    expect(touchTimelapseCacheEntry(cache, 999)).toBeUndefined();
    expect(cache.size).toBe(0);
  });

  it('DB復元後に同じID・寸法で内容識別子が変わると別URLになり古いHTTPキャッシュをバイパスする', async () => {
    const urls: string[] = [];
    const cacheModes: Array<RequestCache | undefined> = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        urls.push(String(input));
        cacheModes.push(init?.cache);
        return new Response(new Uint8Array([1, 2, 3, 4]), { status: 200 });
      })
    );

    const ac = new AbortController();
    await fetchTimelapseFrame(1, ac.signal, 1, 'r1:' + 'a'.repeat(32));
    await fetchTimelapseFrame(1, ac.signal, 1, 'r1:' + 'b'.repeat(32));
    await fetchTimelapseFrame(1, ac.signal, 1);
    await fetchTimelapseFrame(1, ac.signal, 1, 'legacy-hash');

    expect(urls[0]).toBe('/api/timelapse/frames/1?season_id=1&v=r1%3A' + 'a'.repeat(32));
    expect(urls[1]).toBe('/api/timelapse/frames/1?season_id=1&v=r1%3A' + 'b'.repeat(32));
    expect(urls[0]).not.toBe(urls[1]);
    expect(cacheModes[0]).toBe('force-cache');
    expect(cacheModes[1]).toBe('force-cache');
    expect(urls[2]).toBe('/api/timelapse/frames/1?season_id=1');
    expect(cacheModes[2]).toBe('no-store');
    expect(urls[3]).toContain('&v=legacy-hash');
    expect(cacheModes[3]).toBe('no-store');
  });

  it('gzip の転送サイズと展開後のデータ長を区別し、展開後だけが超過した場合は拒否する', async () => {
    const headers = { 'content-encoding': 'gzip', 'content-length': '24', 'x-board-width': '1', 'x-board-height': '1' };
    vi.stubGlobal('fetch', vi.fn()
      .mockResolvedValueOnce(new Response(new Uint8Array(8), { headers }))
      .mockResolvedValueOnce(new Response(new Uint8Array(9), { headers }))
      .mockResolvedValueOnce(new Response(null, { headers: { 'content-length': '33554433' } })));
    const signal = new AbortController().signal;
    expect((await fetchTimelapseFrame(1, signal, 1)).raw?.byteLength).toBe(8);
    await expect(fetchTimelapseFrame(2, signal, 1)).rejects.toThrow(/上限/);
    await expect(fetchTimelapseFrame(3, signal, 1)).rejects.toThrow(/上限/);
  });

  it('通常版のフレーム取得で寸法不整合と展開上限超過を本文読み切り前に打ち切る', async () => {
    const cancelMismatch = vi.fn().mockResolvedValue(undefined);
    const cancelOversize = vi.fn().mockResolvedValue(undefined);
    let readCount = 0;

    vi.stubGlobal(
      'fetch',
      vi
        .fn()
        .mockResolvedValueOnce(
          new Response(new ReadableStream({ cancel: cancelMismatch }), {
            status: 200,
            headers: { 'x-board-width': '8', 'x-board-height': '8' },
          })
        )
        .mockResolvedValueOnce(
          new Response(
            new ReadableStream<Uint8Array>({
              pull(controller) {
                readCount++;
                // 4x4 * 8 = 128 bytes が上限。1チャンク目で 200 bytes 送出
                controller.enqueue(new Uint8Array(200));
              },
              cancel: cancelOversize,
            }),
            {
              status: 200,
              headers: { 'x-board-width': '4', 'x-board-height': '4' },
            }
          )
        )
    );

    const ac = new AbortController();
    // 寸法不一致（一覧は 4x4 だがヘッダが 8x8）
    await expect(
      fetchTimelapseFrame(1, ac.signal, 1, 'v1', { boardWidth: 4, boardHeight: 4 })
    ).rejects.toThrow('盤面寸法');
    expect(cancelMismatch).toHaveBeenCalledTimes(1);

    // 盤面寸法から算出した上限 (128B) を超えた時点でストリーム読み取りを打ち切る
    await expect(
      fetchTimelapseFrame(2, ac.signal, 1, 'v2', { boardWidth: 4, boardHeight: 4 })
    ).rejects.toThrow('上限');
    expect(readCount).toBeLessThanOrEqual(2);
    expect(cancelOversize).toHaveBeenCalledTimes(1);
  });

  it('通常版のフレーム取得で総バイト数が合っていても片辺が MAX_BOARD_SIZE (2048) を超える場合は本文取得・GPU転送前に拒否する', async () => {
    const cancelOverside = vi.fn().mockResolvedValue(undefined);
    const fetchMock = vi.fn().mockResolvedValueOnce(
      new Response(new ReadableStream({ cancel: cancelOverside }), {
        status: 200,
        headers: { 'x-board-width': '1', 'x-board-height': '2049' },
      })
    );
    vi.stubGlobal('fetch', fetchMock);

    const ac = new AbortController();
    // 一覧メタの時点で片辺超過なら fetch すら実行しない
    await expect(
      fetchTimelapseFrame(1, ac.signal, 1, 'v1', { boardWidth: 1, boardHeight: 2049 })
    ).rejects.toThrow('上限外');
    expect(fetchMock).not.toHaveBeenCalled();

    // レスポンスヘッダで片辺超過 (1 x 2049) が返った場合は本文読み取り前にキャンセル・拒否する
    await expect(fetchTimelapseFrame(2, ac.signal, 1, 'v2')).rejects.toThrow('上限外');
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(cancelOverside).toHaveBeenCalledTimes(1);
  });

  it('シーク直後にシーズン切替しても旧フレーム読込が新シーズン取得を中断せず切替中表示が解除される', async () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const container = doc.body as unknown as Element;
    const seasons = [2, 1].map((season_id) => ({
      season_id,
      season_number: season_id,
      start_unix: 0,
      end_unix: 1,
      max_layers: 10,
      assimilation_required_ticks: 10,
    }));

    let resolveSwitchSeasons: ((v: { seasons: typeof seasons }) => void) | null = null;
    vi.spyOn(api, 'listTimelapseSeasons')
      .mockResolvedValueOnce({ seasons })
      .mockImplementationOnce(
        (signal?: AbortSignal) =>
          new Promise((resolve, reject) => {
            signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')));
            resolveSwitchSeasons = resolve;
          })
      );

    vi.spyOn(api, 'listTimelapseFrames').mockImplementation(async (id) => ({
      season: seasons.find((s) => s.season_id === id)!,
      frames:
        id === 2
          ? [
              { id: 201, board_width: 4, board_height: 4, tick_number: 0, created_at: '' },
              { id: 202, board_width: 4, board_height: 4, tick_number: 1, created_at: '' },
            ]
          : [{ id: 101, board_width: 4, board_height: 4, tick_number: 0, created_at: '' }],
      factions: [{ id: 1, name: `S${id}`, color_id: id }],
    }));

    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(new Uint8Array(4 * 4 * 8), { status: 200 }))
    );

    const params = {
      rendererRef: { current: { invalidateRestoreUpload: vi.fn(), requestRender: vi.fn(), uploadFullBoard: vi.fn(), updateFactionMetadata: vi.fn() } },
      labelGenRef: { current: 0 },
      labelDirtyRef: { current: false },
      labelFailRetryCountRef: { current: 0 },
      factionLabelsRef: { current: [] },
      labelRecomputeInFlightRef: { current: false },
      pendingFocusFactionRef: { current: null },
      showFactionNamesRef: { current: false },
      clearScheduledLabelRecomputeRef: { current: vi.fn() },
      clearLabelFailRetryRef: { current: vi.fn() },
      onBeforeEnterTimelapseRef: { current: vi.fn() },
      setMobileMenuOpen: vi.fn(),
      setHighlightedLogArea: vi.fn(),
      addToast: vi.fn(),
    };

    let controller!: ReturnType<typeof useTimelapseController>;
    function Host() {
      controller = useTimelapseController(params as unknown as UseTimelapseControllerParams);
      return null;
    }

    try {
      act(() => render(h(Host, {}), container));
      await act(() => controller.openTimelapse(2));
      expect(controller.timelapseSeasonControls.selectedSeasonId).toBe(2);
      expect(controller.timelapseSeasonControls.switching).toBe(false);

      // シークして旧effectをスケジュールしつつ、直後にシーズン 1 へ切替を開始する
      let switchPromise!: Promise<void>;
      act(() => {
        controller.timelapseControls.bar.onSeekIndex(1);
        switchPromise = controller.openTimelapse(1);
      });
      expect(controller.timelapseSeasonControls.switching).toBe(true);

      // シーズン切替の応答を完了させる（旧effectに中断されていなければ正常完了し switching が false になる）
      await act(async () => {
        resolveSwitchSeasons?.({ seasons });
        await switchPromise;
      });
      expect(controller.timelapseSeasonControls.switching).toBe(false);
      expect(controller.timelapseSeasonControls.selectedSeasonId).toBe(1);
      expect(params.addToast).not.toHaveBeenCalled();
    } finally {
      render(null, container);
    }
  });

  it('先頭フレーム取得保留中に一括操作が開始された場合、取得成功しても再生へ切り替えず処理・選択を中断しない', async () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const container = doc.createElement('div') as unknown as Element;

    const seasons = [{ season_id: 2, season_number: 2, is_current: true, frame_count: 1 }];
    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons } as never);
    vi.spyOn(api, 'listTimelapseFrames').mockResolvedValue({
      season: seasons[0],
      frames: [{ id: 201, board_width: 4, board_height: 4, tick_number: 0, created_at: '' }],
      factions: [{ id: 1, name: 'S2', color_id: 1 }],
    } as never);

    let resolveFrame!: (res: Response) => void;
    vi.stubGlobal(
      'fetch',
      vi.fn(() => new Promise<Response>((resolve) => { resolveFrame = resolve; }))
    );

    let batchRunning = false;
    const onBeforeEnter = vi.fn();
    const addToast = vi.fn();
    const params = {
      rendererRef: { current: { invalidateRestoreUpload: vi.fn(), requestRender: vi.fn(), uploadFullBoard: vi.fn(), updateFactionMetadata: vi.fn() } },
      labelGenRef: { current: 0 },
      labelDirtyRef: { current: false },
      labelFailRetryCountRef: { current: 0 },
      factionLabelsRef: { current: [] },
      labelRecomputeInFlightRef: { current: false },
      pendingFocusFactionRef: { current: null },
      showFactionNamesRef: { current: false },
      clearScheduledLabelRecomputeRef: { current: vi.fn() },
      clearLabelFailRetryRef: { current: vi.fn() },
      onBeforeEnterTimelapseRef: { current: onBeforeEnter },
      isMultiSelectRunningRef: { current: () => batchRunning },
      setMobileMenuOpen: vi.fn(),
      setHighlightedLogArea: vi.fn(),
      addToast,
    };

    let controller!: ReturnType<typeof useTimelapseController>;
    function Host() {
      controller = useTimelapseController(params as unknown as UseTimelapseControllerParams);
      return null;
    }

    try {
      act(() => render(h(Host, {}), container));

      // 1) 再生開始を押下し先頭フレーム取得が保留中になる
      let openPromise!: Promise<void>;
      act(() => {
        openPromise = controller.openTimelapse(2);
      });
      await vi.waitFor(() => expect(resolveFrame).toBeTypeOf('function'));

      // 2) 先頭フレーム到着前に一括処理を開始する
      batchRunning = true;

      // 3) 先頭フレーム取得が成功しても、一括実行中のため再生へ切り替わらず中断も起きない
      await act(async () => {
        resolveFrame(new Response(new Uint8Array(4 * 4 * 8), { status: 200 }));
        await openPromise;
      });
      expect(controller.timelapseMode).toBe(false);
      expect(controller.timelapseModeRef.current).toBe(false);
      expect(onBeforeEnter).not.toHaveBeenCalled();
      expect(addToast).toHaveBeenCalledWith(
        '一括操作の実行中はタイムラプス再生へ切り替えできません',
        'info'
      );
    } finally {
      render(null, container);
    }
  });

  it('初回取得・切替失敗時に旧盤面を温存して timelapseOpenError を保持し、再試行成功後に解消する', async () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const seasons = [1, 2].map((season_id) => ({
      season_id,
      season_number: season_id,
      start_unix: 0,
      end_unix: 1,
      max_layers: 10,
      assimilation_required_ticks: 10,
    }));
    const frameMeta = (season_id: number) => ({
      id: season_id * 10,
      tick_number: 1,
      created_at: '2026-01-01T00:00:00Z',
      board_width: 4,
      board_height: 4,
      faction_count: 0,
      cell_bytes: 8,
    });
    const listSeasons = vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons });
    const listFrames = vi.spyOn(api, 'listTimelapseFrames').mockRejectedValueOnce(new Error('取得失敗'));
    vi.stubGlobal('fetch', vi.fn(async () => new Response(new Uint8Array(4 * 4 * 8), { status: 200 })));

    const m = mountTimelapseController(doc);
    try {
      // 1) 初回入室失敗 -> timelapseOpenError が保持される
      await act(async () => {
        await m.read().openTimelapse(1);
      });
      expect(m.read().timelapseMode).toBe(false);
      expect(m.read().timelapseOpenError).toEqual({ message: '取得失敗', seasonId: 1 });

      // 2) 再試行成功 -> エラーが解消されタイムラプスへ入室する
      listFrames.mockResolvedValueOnce({
        season: {
          season_id: 1,
          season_number: 1,
          status: 'active',
          board_width: 4,
          board_height: 4,
          start_unix: 0,
          end_unix: 1,
          max_layers: 10,
          assimilation_required_ticks: 10,
        },
        frames: [frameMeta(1)],
        factions: [],
        alliance_history: [],
        diplomacy_snapshots: [],
        events: [],
      } as never);
      await act(async () => {
        await m.read().openTimelapse(m.read().timelapseOpenError?.seasonId);
      });
      expect(m.read().timelapseMode).toBe(true);
      expect(m.read().timelapseOpenError).toBeNull();

      // 3) 別シーズン切替失敗 -> 旧盤面 (season 1) を温存したままエラーを保持する
      listFrames.mockRejectedValueOnce(new Error('切替失敗'));
      await act(async () => {
        await m.read().openTimelapse(2);
      });
      expect(m.read().timelapseMode).toBe(true);
      expect(m.read().timelapseSeasonControls.selectedSeasonId).toBe(1);
      expect(m.read().timelapseOpenError).toEqual({ message: '切替失敗', seasonId: 2 });

      // 4) 閉じるボタン相当で解消できる
      act(() => m.read().clearTimelapseOpenError());
      expect(m.read().timelapseOpenError).toBeNull();
    } finally {
      listSeasons.mockRestore();
      listFrames.mockRestore();
      m.unmount();
    }
  });
});
