import { afterEach, describe, expect, it, vi } from 'vitest';
import type { EncirclementActiveMap, EncirclementTicksMap } from '../../../shared/encirclement';
import { createEncirclementSyncController } from './encirclementSync';

function makeJsonResponse(body: unknown) {
  return {
    ok: true,
    json: async () => body,
  } as Response;
}

describe('createEncirclementSyncController', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it.each(['http', 'ws', 'reset', 'relieved', 'disconnect'])('包囲演出は対応版到達後に一度だけ開始する %s', async order => {
    const effect = vi.fn();
    const map = { current: new Map() as EncirclementTicksMap };
    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef: map, encirclementActiveMapRef: { current: new Map() },
      logicWorkerRef: { current: null }, refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() }, unmountedRef: { current: false },
      onEncirclementUpdated: (_, next, transition) => { if (transition && next.size) effect(); },
    });
    ctrl.noteSnapshotBoardVersion(1, 1, true, 1);
    vi.stubGlobal('fetch', vi.fn()
      .mockResolvedValueOnce(makeJsonResponse({ board_version: 1, cells: [] }))
      .mockResolvedValueOnce(makeJsonResponse({ board_version: 2, cells: [[5, 2, 1]] }))
      .mockResolvedValueOnce(makeJsonResponse({ board_version: 3, cells: [] })));
    await ctrl.refreshEncirclementTicks();
    if (order === 'ws') ctrl.noteDiffBoardVersion(2);
    await ctrl.refreshEncirclementTicks();
    expect(map.current.has(5)).toBe(true);
    expect(effect).toHaveBeenCalledTimes(order === 'ws' ? 1 : 0);
    if (order === 'reset') ctrl.noteSnapshotBoardVersion(2, 1, true, 1);
    if (order === 'disconnect') ctrl.resetAdoptedBoardVersion();
    if (order === 'relieved') await ctrl.refreshEncirclementTicks();
    ctrl.noteDiffBoardVersion(2);
    ctrl.noteDiffBoardVersion(3);
    expect(effect).toHaveBeenCalledTimes(order === 'ws' || order === 'http' ? 1 : 0);
  });

  it('補給復旧は部分・最終の空配列だけを扱い包囲移行と旧形式を除く', async () => {
    const restored = vi.fn();
    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef: { current: new Map() }, supplyCutTicksMapRef: { current: new Map() },
      supplyCutAbandonTicksRef: { current: 10 }, onSupplyRestored: restored,
      logicWorkerRef: { current: null }, refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() }, unmountedRef: { current: false },
    });
    const receive = async (ids?: number[], cells: number[][] = [], threshold = 10) => {
      vi.stubGlobal('fetch', async () => makeJsonResponse({ cells, supply_cut_abandon_ticks: threshold,
        supply_cut_cells: ids?.map(i => [i, 1, 2]) }));
      await ctrl.refreshEncirclementTicks();
    };
    await receive([1,2,3]);
    await receive([3], [[2,1,3]]);
    await receive([]);
    await receive([4]);
    await receive();
    await receive([5]);
    await receive([], [], 0);
    expect(restored.mock.calls.map(([map]) => [...map.keys()])).toEqual([[1], [3]]);
  });

  it('補給路の復旧通知で次Tick前に遠隔地の表示を消し、復旧演出を一度だけ出す', async () => {
    vi.useFakeTimers();
    const supply = { current: new Map() };
    const restored = vi.fn();
    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef: { current: new Map() }, supplyCutTicksMapRef: supply,
      supplyCutAbandonTicksRef: { current: 10 }, onSupplyRestored: restored,
      logicWorkerRef: { current: null }, refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() }, unmountedRef: { current: false },
    });
    vi.stubGlobal('fetch', vi.fn()
      .mockResolvedValueOnce(makeJsonResponse({ board_version: 1, supply_cut_cells: [[90, 2, 3]] }))
      .mockResolvedValue(makeJsonResponse({ board_version: 2, supply_cut_cells: [] })));
    await ctrl.refreshEncirclementTicks();
    ctrl.noteDiffBoardVersion(2, [1]);
    ctrl.scheduleJitteredEncirclementTicksRefresh(false, true);
    await vi.advanceTimersByTimeAsync(150);
    expect(supply.current.size).toBe(0);
    expect(restored).toHaveBeenCalledWith(new Map([[90, { ownerFactionId: 2, ticks: 3 }]]), new Map(), true);
    await ctrl.refreshEncirclementTicks();
    expect(restored).toHaveBeenCalledTimes(1);
  });

  it('解囲通知は定期予約を前倒しし、連続通知を集約してTick前に表示を更新する', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const map = { current: new Map([[2, { ownerFactionId: 1, ticks: 3 }]]) };
    const updated = vi.fn();
    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef: map, onEncirclementUpdated: updated,
      logicWorkerRef: { current: null }, refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() }, unmountedRef: { current: false },
    });
    const fetcher = vi.fn(async () => makeJsonResponse({ board_version: 11, cells: [] }));
    vi.stubGlobal('fetch', fetcher);
    ctrl.scheduleJitteredEncirclementTicksRefresh();
    ctrl.scheduleJitteredEncirclementTicksRefresh(false, true);
    await vi.advanceTimersByTimeAsync(50);
    ctrl.scheduleJitteredEncirclementTicksRefresh(false, true);
    await vi.advanceTimersByTimeAsync(50);
    expect(map.current.size).toBe(0);
    expect(updated).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(2000);
    expect(fetcher).toHaveBeenCalledTimes(1);
  });

  it('解囲通知は停止中の定期取得を中断し、優先取得中の追加通知は次の一回にまとめる', async () => {
    const { ctrl, postMessage } = timedController();
    const fetcher = vi.fn()
      .mockImplementationOnce(() => new Promise(() => {}))
      .mockResolvedValue(makeJsonResponse({ board_version: 2, cells: [] }));
    vi.stubGlobal('fetch', fetcher);
    const old = ctrl.refreshEncirclementTicks();
    ctrl.scheduleJitteredEncirclementTicksRefresh(false, true);
    await old;
    vi.advanceTimersByTime(100);
    ctrl.scheduleJitteredEncirclementTicksRefresh(false, true);
    ctrl.scheduleJitteredEncirclementTicksRefresh(false, true);
    await vi.advanceTimersByTimeAsync(100);
    expect(fetcher).toHaveBeenCalledTimes(3);
    expect(postMessage).toHaveBeenCalledTimes(2);
  });

  it('橋V11の通知後に到着したV10本文から包囲表示・音の処理を開始しない', async () => {
    vi.useFakeTimers();
    const updated = vi.fn();
    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef: { current: new Map() }, supplyCutTicksMapRef: { current: new Map() },
      onEncirclementUpdated: updated, logicWorkerRef: { current: null },
      refreshActiveInspectRef: { current: vi.fn() }, scheduleMultiSelectPlanRef: { current: vi.fn() },
      unmountedRef: { current: false },
    });
    let release!: () => void;
    let started!: () => void;
    const reading = new Promise<void>(resolve => { started = resolve; });
    const gate = new Promise<void>(resolve => { release = resolve; });
    const get = vi.fn().mockResolvedValueOnce(makeJsonResponse({ board_version: 9, supply_cut_cells: [[90, 2, 2]] }))
      .mockResolvedValueOnce({ ok: true, json: async () => {
        started(); await gate; return { board_version: 10, cells: [[90, 2, 2]], supply_cut_cells: [] };
      } }).mockResolvedValue(makeJsonResponse({ board_version: 11, cells: [], supply_cut_cells: [] }));
    vi.stubGlobal('fetch', get);
    await ctrl.refreshEncirclementTicks();
    updated.mockClear();
    const old = ctrl.refreshEncirclementTicks(true);
    await reading;
    ctrl.scheduleJitteredEncirclementTicksRefresh(false, true, 11);
    release();
    await old;
    expect(updated).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(150);
    expect(updated).toHaveBeenCalledTimes(1);
    expect(updated.mock.calls[0][1].size).toBe(0);
    expect(ctrl.shouldSkipEncirclementPruning(11)).toBe(true);
  });

  it.each([429, 503])('外交変更を集約し%sのRetry-Afterを尊重する', async status => {
    const { ctrl } = timedController();
    let release!: (r: unknown) => void;
    const get = vi.fn().mockImplementationOnce(() => new Promise(resolve => { release = resolve; }))
      .mockResolvedValue(makeJsonResponse({ board_version: 2, cells: [] }));
    vi.stubGlobal('fetch', get);
    const old = ctrl.refreshEncirclementTicks(true);
    for (let i = 0; i < 20; i++) ctrl.scheduleJitteredEncirclementTicksRefresh(true, true);
    expect(get.mock.calls[0][1].signal.aborted).toBe(false);
    release({ ok: false, status, headers: { get: () => '3' } });
    await old;
    ctrl.scheduleJitteredEncirclementTicksRefresh(true, true);
    await vi.advanceTimersByTimeAsync(2999);
    expect(get).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(5000);
    expect(get).toHaveBeenCalledTimes(2);
  });

  it.each([true, false])('放棄・奪取・遠隔復旧の所有者を確定版で照合する HTTP先着=%s', async httpFirst => {
    for (const owner of [0, 3, 2]) {
      for (const swap of [false, true]) {
        const restored = vi.fn();
        let current = 2;
        const supply = { current: new Map() };
        const ctrl = createEncirclementSyncController({
          encirclementTicksMapRef: { current: new Map() }, supplyCutTicksMapRef: supply,
          ownsSupplyCell: (_, fid) => current === fid, onSupplyRestored: restored,
          logicWorkerRef: { current: null }, refreshActiveInspectRef: { current: vi.fn() },
          scheduleMultiSelectPlanRef: { current: vi.fn() }, unmountedRef: { current: false },
        });
        ctrl.noteSnapshotBoardVersion(1, 1, true, 1);
        vi.stubGlobal('fetch', vi.fn()
          .mockResolvedValueOnce(makeJsonResponse({ board_version: 1, supply_cut_cells: [[90, 2, 3]] }))
          .mockResolvedValue(makeJsonResponse({ board_version: 2, supply_cut_cells: [] })));
        await ctrl.refreshEncirclementTicks();
        const apply = () => {
          current = owner;
          ctrl.noteDiffBoardVersion(2, [owner === 2 ? 1 : 90]);
        };
        if (!httpFirst) apply();
        await ctrl.refreshEncirclementTicks();
        expect(supply.current.size).toBe(0);
        if (httpFirst) {
          expect(restored).not.toHaveBeenCalled();
          if (swap) ctrl.resetForBoardSwap(2);
          apply();
        }
        expect(restored).toHaveBeenCalledTimes(owner === 2 && !(httpFirst && swap) ? 1 : 0);
      }
    }
  });

  function timedController() {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const postMessage = vi.fn();
    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef: { current: new Map() },
      logicWorkerRef: { current: { postMessage } as unknown as Worker },
      refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() },
      unmountedRef: { current: false },
    });
    return { ctrl, postMessage };
  }

  it('本文停止中の4097座標とTickを集約し、期限後は基準版を満たす後続だけ採用する', async () => {
    let setPeak = 0;
    let mapPeak = 0;
    // コントローラの生成時だけ履歴の最大件数を計測する集合に差し替える。
    vi.stubGlobal('Set', class extends Set<number> {
      override add(value: number) {
        super.add(value);
        setPeak = Math.max(setPeak, this.size);
        return this;
      }
    });
    vi.stubGlobal('Map', class extends Map<number, number> {
      override set(key: number, value: number) {
        super.set(key, value);
        mapPeak = Math.max(mapPeak, this.size);
        return this;
      }
    });
    const { ctrl, postMessage } = timedController();
    vi.unstubAllGlobals();
    let release!: (body: unknown) => void;
    const body = new Promise(resolve => { release = resolve; });
    const fetchMock = vi.fn()
      .mockResolvedValueOnce(makeJsonResponse(body))
      .mockResolvedValueOnce(makeJsonResponse({ board_version: 30 }))
      .mockResolvedValueOnce(makeJsonResponse({ board_version: 31, cells: [[499999, 2, 3]] }));
    vi.stubGlobal('fetch', fetchMock);
    const first = ctrl.refreshEncirclementTicks();
    await vi.advanceTimersByTimeAsync(0);
    for (let i = 0; i < 30; i++) {
      ctrl.noteDiffBoardVersion(i + 2, Array.from({ length: i === 29 ? 153 : 136 }, (_, j) => i * 136 + j));
      ctrl.scheduleJitteredEncirclementTicksRefresh();
      await vi.advanceTimersByTimeAsync(490);
    }
    await vi.advanceTimersByTimeAsync(299);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const signal = fetchMock.mock.calls[0][1].signal;
    expect(signal.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1001);
    expect({ setPeak, mapPeak, aborted: signal.aborted, requests: fetchMock.mock.calls.length })
      .toEqual({ setPeak: 4096, mapPeak: 4096, aborted: true, requests: 2 });
    await first;
    expect(postMessage).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(2000);
    release({ board_version: 99, cells: [[1, 1, 1]] });
    await vi.advanceTimersByTimeAsync(0);
    expect(postMessage.mock.calls.map(([msg]) => msg.boardVersion)).toEqual([31]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('ヘッダ待ちの期限と連続503にバックオフを適用し、切断で予約を取り消す', async () => {
    const { ctrl } = timedController();
    const fetchMock = vi.fn().mockReturnValueOnce(new Promise(() => {}))
      .mockResolvedValue({ ok: false, status: 503 });
    vi.stubGlobal('fetch', fetchMock);
    void ctrl.refreshEncirclementTicks();
    await vi.advanceTimersByTimeAsync(16000);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    ctrl.scheduleJitteredEncirclementTicksRefresh();
    await vi.advanceTimersByTimeAsync(1999);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(fetchMock).toHaveBeenCalledTimes(3);
    ctrl.resetAdoptedBoardVersion();
    await vi.advanceTimersByTimeAsync(60000);
    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('切断前の期限が再接続後の要求を解放せず、再切断後は追従しない', async () => {
    const { ctrl, postMessage } = timedController();
    const fetchMock = vi.fn().mockResolvedValue(makeJsonResponse(new Promise(() => {})));
    vi.stubGlobal('fetch', fetchMock);
    const first = ctrl.refreshEncirclementTicks();
    await vi.advanceTimersByTimeAsync(5000);
    ctrl.resetAdoptedBoardVersion();
    const second = ctrl.refreshEncirclementTicks();
    await vi.advanceTimersByTimeAsync(11000);
    await first;
    expect(fetchMock.mock.calls[0][1].signal.aborted).toBe(true);
    expect(fetchMock.mock.calls[1][1].signal.aborted).toBe(false);
    ctrl.scheduleJitteredEncirclementTicksRefresh();
    await vi.advanceTimersByTimeAsync(1000);
    ctrl.resetAdoptedBoardVersion();
    await second;
    await vi.advanceTimersByTimeAsync(60000);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(postMessage).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('領有変更の連続受信では実行中の一件を枝刈りし一回だけ追従する', async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal('window', globalThis);
      let release!: (r: Response) => void;
      const fetchMock = vi.fn()
        .mockReturnValueOnce(new Promise<Response>(resolve => { release = resolve; }))
        .mockResolvedValueOnce(makeJsonResponse({ board_version: 31, active_cells: [[9,3]] }));
      vi.stubGlobal('fetch', fetchMock);
      const active = { current: new Map<number,number>() };
      const ctrl = createEncirclementSyncController({
        encirclementTicksMapRef: { current: new Map() },
        encirclementActiveMapRef: active,
        logicWorkerRef: { current: null },
        refreshActiveInspectRef: { current: vi.fn() },
        scheduleMultiSelectPlanRef: { current: vi.fn() },
        unmountedRef: { current: false },
      });
      const first = ctrl.refreshEncirclementTicks();
      for (let v=2; v<=31; v++) {
        ctrl.noteDiffBoardVersion(v,[v]);
        ctrl.scheduleJitteredEncirclementTicksRefresh();
        await vi.advanceTimersByTimeAsync(300);
      }
      expect(fetchMock).toHaveBeenCalledTimes(1);
      release(makeJsonResponse({ board_version: 1, active_cells: [[2,1],[99,2]] }));
      await first;
      expect([...active.current]).toEqual([[99,2]]);
      await vi.runAllTimersAsync();
      expect(fetchMock).toHaveBeenCalledTimes(2);
      expect([...active.current]).toEqual([[9,3]]);
    } finally { vi.useRealTimers(); }
  });

  it.each([429, 502, 503, 504])('一時障害%sではRetry-After経過後にだけ反映する', async status => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal('window', globalThis);
      vi.stubGlobal('fetch', vi.fn()
        .mockResolvedValueOnce({ ok: false, status, headers: new Headers({ 'Retry-After': '5' }) })
        .mockResolvedValueOnce(makeJsonResponse({ board_version: 8, cells: [[5, 2, 4]] })));
      const postMessage = vi.fn();
      const ctrl = createEncirclementSyncController({
        encirclementTicksMapRef: { current: new Map() },
        logicWorkerRef: { current: { postMessage } as unknown as Worker },
        refreshActiveInspectRef: { current: vi.fn() },
        scheduleMultiSelectPlanRef: { current: vi.fn() },
        unmountedRef: { current: false },
      });
      await ctrl.refreshEncirclementTicks();
      await vi.advanceTimersByTimeAsync(4999);
      expect(fetch).toHaveBeenCalledTimes(1);
      expect(postMessage).not.toHaveBeenCalled();
      await vi.runAllTimersAsync();
      expect(postMessage).toHaveBeenCalledTimes(1);
      expect(postMessage).toHaveBeenCalledWith({
        type: 'setEncirclementTicks', boardVersion: 8, contentId: expect.any(Number), cells: [[5, 2, 4]],
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it('保持確認後は補給のみの更新でも版だけ送り、失効・交換・欠落時は全量を戻す', async () => {
    const postMessage = vi.fn();
    const worker = Object.assign(new EventTarget(), { postMessage }) as unknown as Worker;
    const logicWorkerRef = { current: worker };
    const map = { current: new Map() as EncirclementTicksMap };
    const supply = { current: new Map() as EncirclementTicksMap };
    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef: map, supplyCutTicksMapRef: supply, logicWorkerRef,
      refreshActiveInspectRef: { current: vi.fn() }, scheduleMultiSelectPlanRef: { current: vi.fn() },
      unmountedRef: { current: false },
    });
    let version = 0;
    const cells = Array.from({ length: 40000 }, (_, i) => [i, 2, 3]);
    vi.stubGlobal('fetch', async () => makeJsonResponse({
      board_version: ++version, cells, supply_cut_cells: [[40001, 3, Math.max(3, version)]],
    }));
    const last = () => postMessage.mock.calls.at(-1)![0];
    const reply = (type: string, contentId = last().contentId) =>
      worker.dispatchEvent(new MessageEvent('message', { data: { type, contentId } }));
    await ctrl.refreshEncirclementTicks();
    const first = last().contentId;
    await ctrl.refreshEncirclementTicks();
    expect(last().cells).toHaveLength(40000);
    reply('encirclementTicksReady', first);
    reply('encirclementTicksReady');
    await ctrl.refreshEncirclementTicks();
    await ctrl.refreshEncirclementTicks();
    expect(postMessage.mock.calls.map(([msg]) => msg.cells?.length ?? 0)).toEqual([40000, 40000, 0, 0]);
    expect(last()).toEqual({ type: 'advanceEncirclementTicks', boardVersion: 4, contentId: expect.any(Number) });
    expect(supply.current.get(40001)?.ticks).toBe(4);
    reply('encirclementTicksMissing');
    expect(last().cells).toEqual(cells);
    reply('encirclementTicksReady');
    ctrl.noteDiffBoardVersion(5, [], true);
    await ctrl.refreshEncirclementTicks();
    expect(last().cells).toHaveLength(40000);
    reply('encirclementTicksReady');
    ctrl.noteSnapshotBoardVersion(6, 2, 3);
    await ctrl.refreshEncirclementTicks();
    expect(last().cells).toHaveLength(40000);
    reply('encirclementTicksReady');
    logicWorkerRef.current = { postMessage } as unknown as Worker;
    await ctrl.refreshEncirclementTicks();
    expect(last().cells).toHaveLength(40000);
    expect(map.current.size).toBe(40000);
  });

  it('初回同期・再接続・同一接続の再同期の基準応答では isTransition=false、その後の進行だけ isTransition=true になる', async () => {
    const responses: Array<Record<string, unknown>> = [
      { board_version: 10, cells: [[5, 2, 1]] }, // 初回基準
      { board_version: 11, cells: [[5, 2, 2]] }, // 通常進行
      { board_version: 12, cells: [[5, 2, 2]] }, // 同一接続 resync 後の基準
      { board_version: 13, cells: [[5, 2, 3]] }, // resync 後の進行
      { board_version: 14, cells: [[5, 2, 3]] }, // 再接続後の基準
    ];
    let respIdx = 0;
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => makeJsonResponse(responses[respIdx++]))
    );

    const transitions: boolean[] = [];
    const encirclementTicksMapRef = { current: new Map() as EncirclementTicksMap };
    const encirclementActiveMapRef = { current: new Map() as EncirclementActiveMap };
    const encirclementVersionRef = { current: 0 };

    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef,
      encirclementActiveMapRef,
      encirclementVersionRef,
      logicWorkerRef: { current: { postMessage: vi.fn() } as unknown as Worker },
      refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() },
      onEncirclementUpdated: (_prev, _next, isTransition) => {
        transitions.push(isTransition);
      },
      unmountedRef: { current: false },
    });

    // 1. 初回基準（無音）
    await ctrl.refreshEncirclementTicks();
    expect(transitions).toEqual([false]);
    expect(encirclementTicksMapRef.current.get(5)).toEqual({ ownerFactionId: 2, ticks: 1 });

    // 2. 実際の進行（通知あり）
    ctrl.noteDiffBoardVersion(11);
    await ctrl.refreshEncirclementTicks();
    expect(transitions).toEqual([false, true]);
    expect(encirclementTicksMapRef.current.get(5)).toEqual({ ownerFactionId: 2, ticks: 2 });

    // 3. 同一接続の全量再同期: 一時的に空にしても基準応答は無音
    encirclementTicksMapRef.current = new Map();
    ctrl.noteSnapshotBoardVersion(12, 1, true, 1);
    await ctrl.refreshEncirclementTicks();
    expect(transitions).toEqual([false, true, false]);
    expect(encirclementTicksMapRef.current.get(5)).toEqual({ ownerFactionId: 2, ticks: 2 });

    // 4. 再同期後の実進行（通知あり）
    ctrl.noteDiffBoardVersion(13);
    await ctrl.refreshEncirclementTicks();
    expect(transitions).toEqual([false, true, false, true]);
    expect(encirclementTicksMapRef.current.get(5)).toEqual({ ownerFactionId: 2, ticks: 3 });

    // 5. 再接続（別物理接続 wsConnSeq=2）後の基準応答（無音）
    encirclementTicksMapRef.current = new Map();
    ctrl.noteSnapshotBoardVersion(14, 2, true, 1);
    await ctrl.refreshEncirclementTicks();
    expect(transitions).toEqual([false, true, false, true, false]);
    expect(encirclementTicksMapRef.current.get(5)).toEqual({ ownerFactionId: 2, ticks: 3 });
  });

  it('active_cells を encirclementActiveMapRef へ分離して取り込み encirclementTicksMapRef を汚染しない', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () =>
        makeJsonResponse({
          board_version: 20,
          cells: [],
          active_cells: [
            [7, 3],
            [8, 3],
          ],
        })
      )
    );

    const encirclementTicksMapRef = { current: new Map() as EncirclementTicksMap };
    const encirclementActiveMapRef = { current: new Map() as EncirclementActiveMap };
    const encirclementVersionRef = { current: 0 };
    const receivedActive: Array<EncirclementActiveMap | undefined> = [];

    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef,
      encirclementActiveMapRef,
      encirclementVersionRef,
      logicWorkerRef: { current: { postMessage: vi.fn() } as unknown as Worker },
      refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() },
      onEncirclementUpdated: (_p, _n, _t, _pa, nextActive) => {
        receivedActive.push(nextActive);
      },
      unmountedRef: { current: false },
    });

    await ctrl.refreshEncirclementTicks();
    expect(encirclementTicksMapRef.current.size).toBe(0);
    expect(encirclementActiveMapRef.current.get(7)).toBe(3);
    expect(encirclementActiveMapRef.current.get(8)).toBe(3);
    expect(receivedActive).toHaveLength(1);
    expect(receivedActive[0]?.size).toBe(2);
  });

  it('既に採用した board_version より古い遅着応答は新状態を上書きしない', async () => {
    let callCount = 0;
    let resolveOld!: (res: Response) => void;
    const oldPromise = new Promise<Response>((resolve) => {
      resolveOld = resolve;
    });
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => {
        callCount++;
        if (callCount === 1) {
          return makeJsonResponse({
            board_version: 30,
            cells: [],
            active_cells: [[10, 2]],
          });
        }
        if (callCount === 2) {
          return oldPromise;
        }
        return makeJsonResponse({
          board_version: 31,
          cells: [],
          active_cells: [[10, 2]],
        });
      })
    );

    const encirclementTicksMapRef = { current: new Map() as EncirclementTicksMap };
    const encirclementActiveMapRef = { current: new Map() as EncirclementActiveMap };
    const encirclementVersionRef = { current: 0 };

    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef,
      encirclementActiveMapRef,
      encirclementVersionRef,
      logicWorkerRef: { current: { postMessage: vi.fn() } as unknown as Worker },
      refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() },
      unmountedRef: { current: false },
    });

    await ctrl.refreshEncirclementTicks();
    expect(encirclementActiveMapRef.current.get(10)).toBe(2);

    const staleReq = ctrl.refreshEncirclementTicks();
    resolveOld(
      makeJsonResponse({
        board_version: 29,
        cells: [],
        active_cells: [[99, 5]],
      })
    );
    await staleReq;
    expect(encirclementActiveMapRef.current.get(10)).toBe(2);
    expect(encirclementActiveMapRef.current.has(99)).toBe(false);
    ctrl.clearScheduledEncirclementRefresh();
  });

  it('supply_cut_cells を supplyCutTicksMapRef に分離し包囲割引側を汚染しない', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () =>
        makeJsonResponse({
          board_version: 40,
          cells: [[1, 2, 2]],
          supply_cut_cells: [[9, 1, 2]],
          supply_cut_abandon_ticks: 10,
          active_cells: [[10, 2]],
        })
      )
    );

    const encirclementTicksMapRef = { current: new Map() as EncirclementTicksMap };
    const supplyCutTicksMapRef = { current: new Map() as EncirclementTicksMap };
    const supplyCutAbandonTicksRef = { current: 0 };
    const encirclementActiveMapRef = { current: new Map() as EncirclementActiveMap };
    const postMessage = vi.fn();

    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef,
      supplyCutTicksMapRef,
      supplyCutAbandonTicksRef,
      encirclementActiveMapRef,
      logicWorkerRef: { current: { postMessage } as unknown as Worker },
      refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() },
      unmountedRef: { current: false },
    });

    await ctrl.refreshEncirclementTicks();
    expect(encirclementTicksMapRef.current.has(1)).toBe(true);
    expect(encirclementTicksMapRef.current.has(9)).toBe(false);
    expect(supplyCutTicksMapRef.current.get(9)).toEqual({ ownerFactionId: 1, ticks: 2 });
    expect(supplyCutAbandonTicksRef.current).toBe(10);
    expect(encirclementActiveMapRef.current.get(10)).toBe(2);
    expect(postMessage).toHaveBeenCalledWith(
      expect.objectContaining({
        type: 'setEncirclementTicks',
        cells: [[1, 2, 2]],
      })
    );
    ctrl.clearScheduledEncirclementRefresh();
  });

  it('棄却した古い HTTP 応答で supplyCutAbandonTicksRef を上書きせず、盤面交換後は旧補給切れ表示を消す', async () => {
    let resolveStale!: (res: Response) => void;
    let call = 0;
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => {
        call += 1;
        if (call === 1) {
          return makeJsonResponse({
            board_version: 50,
            cells: [],
            supply_cut_cells: [[4, 1, 3]],
            supply_cut_abandon_ticks: 10,
            active_cells: [],
          });
        }
        if (call === 2) {
          return new Promise<Response>((r) => {
            resolveStale = r;
          });
        }
        return new Response('err', { status: 500 });
      })
    );

    const encirclementTicksMapRef = { current: new Map() as EncirclementTicksMap };
    const supplyCutTicksMapRef = { current: new Map() as EncirclementTicksMap };
    const supplyCutAbandonTicksRef = { current: 5 };
    const encirclementVersionRef = { current: 0 };

    const ctrl = createEncirclementSyncController({
      encirclementTicksMapRef,
      supplyCutTicksMapRef,
      supplyCutAbandonTicksRef,
      encirclementVersionRef,
      logicWorkerRef: { current: { postMessage: vi.fn() } as unknown as Worker },
      refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: { current: vi.fn() },
      unmountedRef: { current: false },
    });

    await ctrl.refreshEncirclementTicks();
    expect(supplyCutAbandonTicksRef.current).toBe(10);
    expect(supplyCutTicksMapRef.current.has(4)).toBe(true);

    // 古い応答（board_version=40, threshold=3）を後着させても閾値・マップとも上書きされないこと
    const stalePromise = ctrl.refreshEncirclementTicks();
    resolveStale(
      makeJsonResponse({
        board_version: 40,
        cells: [],
        supply_cut_cells: [[77, 2, 1]],
        supply_cut_abandon_ticks: 3,
        active_cells: [],
      })
    );
    await stalePromise;
    expect(supplyCutAbandonTicksRef.current).toBe(10);
    expect(supplyCutTicksMapRef.current.has(77)).toBe(false);

    // 同サイズの別盤面へ交換後、再取得 GET が失敗しても旧盤面の補給切れ表示は消えたまま
    ctrl.resetForBoardSwap(2);
    expect(supplyCutTicksMapRef.current.size).toBe(0);
    await ctrl.refreshEncirclementTicks();
    expect(supplyCutTicksMapRef.current.size).toBe(0);
    ctrl.clearScheduledEncirclementRefresh();
  });

  it('盤面版が同じでも外交変更(reset=true)前に開始した応答を破棄し、複数通知は1回にまとめて再取得する', async () => {
    vi.useFakeTimers();
    try {
      let resolveOld!: (res: Response) => void;
      const fetchMock = vi
        .fn()
        // 1回目: 外交変更前の in-flight 応答（board_version=50, セル10を包囲）
        .mockImplementationOnce(
          () =>
            new Promise<Response>((resolve) => {
              resolveOld = resolve;
            })
        )
        // 2回目: 脱退後の最新応答（同じ board_version=50, セル10は補給切れへ切替）
        .mockResolvedValueOnce(
          makeJsonResponse({
            board_version: 50,
            cells: [],
            supply_cut_cells: [[10, 2, 3]],
            supply_cut_abandon_ticks: 10,
            active_cells: [],
          })
        )
        // 3回目: 補給切れ消滅OFF時は旧包囲表示が消える
        .mockResolvedValueOnce(
          makeJsonResponse({
            board_version: 50,
            cells: [],
            supply_cut_cells: [],
            supply_cut_abandon_ticks: 0,
            active_cells: [],
          })
        );
      vi.stubGlobal('fetch', fetchMock);
      vi.stubGlobal('window', globalThis);

      const encirclementTicksMapRef = { current: new Map() as EncirclementTicksMap };
      const supplyCutTicksMapRef = { current: new Map() as EncirclementTicksMap };
      const supplyCutAbandonTicksRef = { current: 10 };
      const encirclementVersionRef = { current: 0 };

      const ctrl = createEncirclementSyncController({
        encirclementTicksMapRef,
        supplyCutTicksMapRef,
        supplyCutAbandonTicksRef,
        encirclementVersionRef,
        logicWorkerRef: { current: { postMessage: vi.fn() } as unknown as Worker },
        refreshActiveInspectRef: { current: vi.fn() },
        scheduleMultiSelectPlanRef: { current: vi.fn() },
        unmountedRef: { current: false },
      });

      const oldPromise = ctrl.refreshEncirclementTicks();
      // 複数通知を連続受信してもタイマー統合で再取得は1回のみ
      ctrl.scheduleJitteredEncirclementTicksRefresh(true);
      ctrl.scheduleJitteredEncirclementTicksRefresh(true);

      // 古い応答（同じ board_version=50）が後着しても破棄され包囲表示は復活しない
      resolveOld(
        makeJsonResponse({
          board_version: 50,
          cells: [[10, 2, 3]],
          supply_cut_cells: [],
          supply_cut_abandon_ticks: 10,
          active_cells: [],
        })
      );
      await oldPromise;
      expect(encirclementTicksMapRef.current.size).toBe(0);
      expect(supplyCutTicksMapRef.current.size).toBe(0);

      await vi.runAllTimersAsync();
      expect(fetchMock).toHaveBeenCalledTimes(2);
      expect(encirclementTicksMapRef.current.size).toBe(0);
      expect(supplyCutTicksMapRef.current.get(10)?.ticks).toBe(3);

      // 補給切れ消滅OFFでは旧包囲・補給切れ表示の両方が消える
      await ctrl.refreshEncirclementTicks();
      expect(encirclementTicksMapRef.current.size).toBe(0);
      expect(supplyCutTicksMapRef.current.size).toBe(0);
      expect(supplyCutAbandonTicksRef.current).toBe(0);
      ctrl.clearScheduledEncirclementRefresh();
    } finally {
      vi.useRealTimers();
    }
  });
});
