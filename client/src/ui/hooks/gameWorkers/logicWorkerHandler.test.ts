import { mapAnchorsReady } from '../../liveMapImage';
import { inspectContexts } from './inspectSync';
import { expect, it, vi } from 'vitest';
import {
  createLogicWorkerMessageHandler,
  retryMapLabels,
  createScheduleLabelRecompute,
  type LogicWorkerHandlerDeps,
} from './logicWorkerHandler';

it('最新の開戦確認で対象勢力が変化したときだけ確認を取り消す', () => {
  const setPendingWar = vi.fn();
  const handle = createLogicWorkerMessageHandler({
    hoverInspectReqIdRef: { current: 1 },
    selectInspectReqIdRef: { current: 2 },
    pendingWarInspectReqIdRef: { current: 4 },
    pendingWarRef: { current: { x: 2, y: 3, targetFactionId: 7, costAp: 5 } },
    setPendingWar,
    addToast: vi.fn(),
  } as unknown as LogicWorkerHandlerDeps);
  const inspect = (requestId: number, factionId: number) => handle({ data: {
    type: 'inspectResult', requestId,
    info: { x: 2, y: 3, factionId, costAp: 5, canExecute: true, needsWarConfirm: true },
  } } as MessageEvent);
  inspect(3, 8);
  inspect(4, 7);
  expect(setPendingWar).not.toHaveBeenCalled();
  inspect(4, 8);
  expect(setPendingWar).toHaveBeenCalledExactlyOnceWith(null);
});

it('inspectFailed は最新スロット・requestId のときだけ無効化し、旧失敗を無視し、有限回数で自動回復する', () => {
  vi.useFakeTimers();
  const prevWindow = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = globalThis;
  try {
    const hoverInfoRef = { current: { x: 1, y: 1 } as unknown };
    const selectedInfoRef = { current: { x: 2, y: 2 } as unknown };
    const hoverInspectReqIdRef = { current: 10 };
    const hoverInspectFailedRef = { current: false };
    const selectInspectReqIdRef = { current: 20 };
    const pendingWarInspectReqIdRef = { current: 30 };
    const pendingWarRef = { current: { x: 3, y: 3, targetFactionId: 7, costAp: 5 } };
    const setPendingWar = vi.fn();
    const addToast = vi.fn();
    const notifyInspectListeners = vi.fn();
    const refreshActiveInspect = vi.fn((slot?: 'hover' | 'selected' | 'pendingWar') => {
      if (slot === 'hover') hoverInspectReqIdRef.current += 1;
      if (slot === 'selected') selectInspectReqIdRef.current += 1;
    });

    const handle = createLogicWorkerMessageHandler({
      stateRef: { current: { boardWidth: 16, boardHeight: 16, selectedCell: { x: 2, y: 2 } } },
      unmountedRef: { current: false },
      timelapseModeRef: { current: false },
      hoverInspectReqIdRef,
      hoverInspectFailedRef,
      selectInspectReqIdRef,
      pendingWarInspectReqIdRef,
      pendingWarRef,
      hoverInfoRef,
      selectedInfoRef,
      refreshActiveInspectRef: { current: refreshActiveInspect },
      notifyInspectListeners,
      setPendingWar,
      addToast,
    } as unknown as LogicWorkerHandlerDeps);

    // 1. 旧 requestId の inspectFailed は遅着しても現在の hover / selected / pendingWar を壊さない
    handle({ data: { type: 'inspectFailed', requestId: 9, slot: 'hover' } } as MessageEvent);
    handle({ data: { type: 'inspectFailed', requestId: 19, slot: 'selected' } } as MessageEvent);
    handle({ data: { type: 'inspectFailed', requestId: 29, slot: 'pendingWar' } } as MessageEvent);
    expect(hoverInfoRef.current).not.toBeNull();
    expect(selectedInfoRef.current).not.toBeNull();
    expect(hoverInspectFailedRef.current).toBe(false);
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(refreshActiveInspect).not.toHaveBeenCalled();

    // 2. 最新の pendingWar 失敗は開戦確認を取り消す
    handle({ data: { type: 'inspectFailed', requestId: 30, slot: 'pendingWar' } } as MessageEvent);
    expect(setPendingWar).toHaveBeenCalledExactlyOnceWith(null);
    expect(addToast).toHaveBeenCalledTimes(1);

    // 3. 最新の hover 失敗は古い情報を無効化し、マウス未移動でも有限回数（最大3回）だけ再照会する
    handle({ data: { type: 'inspectFailed', requestId: 10, slot: 'hover' } } as MessageEvent);
    expect(hoverInfoRef.current).toBeNull();
    expect(hoverInspectFailedRef.current).toBe(true);
    expect(notifyInspectListeners).toHaveBeenCalledTimes(1);

    // 1回目・2回目・3回目の自動再照会がすべて失敗すると4回目は無限再試行しない
    vi.advanceTimersByTime(200);
    expect(refreshActiveInspect).toHaveBeenCalledTimes(1);
    expect(refreshActiveInspect).toHaveBeenLastCalledWith('hover');
    handle({ data: { type: 'inspectFailed', requestId: hoverInspectReqIdRef.current, slot: 'hover' } } as MessageEvent);

    vi.advanceTimersByTime(400);
    expect(refreshActiveInspect).toHaveBeenCalledTimes(2);
    handle({ data: { type: 'inspectFailed', requestId: hoverInspectReqIdRef.current, slot: 'hover' } } as MessageEvent);

    vi.advanceTimersByTime(800);
    expect(refreshActiveInspect).toHaveBeenCalledTimes(3);
    handle({ data: { type: 'inspectFailed', requestId: hoverInspectReqIdRef.current, slot: 'hover' } } as MessageEvent);

    vi.advanceTimersByTime(5000);
    expect(refreshActiveInspect).toHaveBeenCalledTimes(3);

    // 4. 成功応答で回復し、失敗フラグと再試行回数がリセットされる
    handle({
      data: {
        type: 'inspectResult',
        requestId: hoverInspectReqIdRef.current,
        info: { x: 1, y: 1, factionId: 1, costAp: 1, canExecute: true, needsWarConfirm: false },
      },
    } as MessageEvent);
    expect(hoverInfoRef.current).toEqual(expect.objectContaining({ x: 1, y: 1 }));
    expect(hoverInspectFailedRef.current).toBe(false);

    // 5. 最新の selected 失敗も無効化後に自動回復できる
    handle({ data: { type: 'inspectFailed', requestId: 20, slot: 'selected' } } as MessageEvent);
    expect(selectedInfoRef.current).toBeNull();
    vi.advanceTimersByTime(200);
    expect(refreshActiveInspect).toHaveBeenLastCalledWith('selected');
  } finally {
    (globalThis as { window?: unknown }).window = prevWindow;
    vi.useRealTimers();
  }
});

it('古い hover 応答はより新しい選択照会の結果を上書きしない', () => {
  const hoverInfoRef = { current: null as unknown };
  const selectedInfoRef = { current: { x: 10, y: 3, canExecute: false } as unknown };
  const notifyInspectListeners = vi.fn();
  const handle = createLogicWorkerMessageHandler({
    stateRef: { current: { boardWidth: 16, boardHeight: 16, selectedCell: { x: 10, y: 3 } } },
    hoverInspectReqIdRef: { current: 10 },
    selectInspectReqIdRef: { current: 11 },
    pendingWarInspectReqIdRef: { current: 0 },
    hoverInfoRef,
    selectedInfoRef,
    notifyInspectListeners,
  } as unknown as LogicWorkerHandlerDeps);

  // requestId=10 (< selectInspectReqIdRef=11) の古い hover 応答が遅れて届いても selectedInfoRef を上書きしない
  handle({
    data: {
      type: 'inspectResult',
      requestId: 10,
      info: { x: 10, y: 3, canExecute: true, isEnclave: true },
    },
  } as MessageEvent);
  expect(hoverInfoRef.current).toEqual({ x: 10, y: 3, canExecute: true, isEnclave: true });
  expect(selectedInfoRef.current).toEqual({ x: 10, y: 3, canExecute: false });
});

it('外交の旧版を破棄し、同座標の新版ホバーを選択結果と区別する', () => {
  const worker = {} as Worker;
  const hoverInfoRef = { current: null };
  const selectedInfoRef = { current: null };
  const handle = createLogicWorkerMessageHandler({
    logicWorkerRef: { current: worker },
    stateRef: { current: { selectedCell: { x: 1, y: 2 } } },
    hoverInspectReqIdRef: { current: 12 },
    selectInspectReqIdRef: { current: 11 },
    hoverInfoRef, selectedInfoRef, notifyInspectListeners: vi.fn(),
  } as unknown as LogicWorkerHandlerDeps);
  inspectContexts.set(worker, {
    revision: 11, width: 16, height: 16, factions: [],
    diplomacy: { wars: [], truces: [], ceasefire_proposals: [] },
  });
  const reply = (requestId: number, revision: number, canExecute: boolean) =>
    handle({ data: { type: 'inspectResult', requestId, revision, info: { x: 1, y: 2, canExecute } } } as MessageEvent);
  reply(12, 10, true);
  expect(hoverInfoRef.current).toBeNull();
  reply(11, 11, false);
  reply(12, 11, true);
  expect(hoverInfoRef.current).toMatchObject({ canExecute: true });
  expect(selectedInfoRef.current).toMatchObject({ canExecute: false });
  inspectContexts.delete(worker);
  reply(11, 11, true);
  expect(selectedInfoRef.current).toMatchObject({ canExecute: false });
});

it('PNG手動再要求は上限後の連打を合流し現行ラベルだけを受理する', () => {
  const postMessage = vi.fn();
  const deps = {
    logicWorkerRef: { current: { postMessage } }, timelapseModeRef: { current: false },
    labelRecomputeInFlightRef: { current: false }, labelFailRetryCountRef: { current: 5 },
    boardLabelVersionRef: { current: 8 }, acceptedLabelVersionRef: { current: 7 },
    inFlightLabelBoardVersionRef: { current: 7 }, labelGenRef: { current: 11 },
    labelsStaleRef: { current: true }, clearScheduledLabelRecompute: vi.fn(), clearLabelFailRetry: vi.fn(),
    inFlightTimelapseLabelsRef: { current: new Map() }, resolveTimelapseLabelWaiter: vi.fn(),
    factionLabelsRef: { current: [] }, labelDirtyRef: { current: false }, renderer: { requestRender: vi.fn() },
    pendingFocusFactionRef: { current: null },
  } as unknown as LogicWorkerHandlerDeps;
  const handle = createLogicWorkerMessageHandler(deps);
  retryMapLabels(deps);
  retryMapLabels(deps);
  expect(postMessage).toHaveBeenCalledExactlyOnceWith({ type: 'recomputeLabels', labelGen: 12 });
  const reply = (labelGen: number) => handle({ data: { type: 'factionLabels', labelGen, labels: [] } } as MessageEvent);
  reply(11);
  expect(deps.acceptedLabelVersionRef.current).toBe(7);
  reply(12);
  expect(deps.acceptedLabelVersionRef.current).toBe(8);
  retryMapLabels(deps);
  expect(postMessage).toHaveBeenCalledTimes(1);
});

it('旧世代のラベル応答は現在の待機と表示を更新しない', () => {
  const resolve = vi.fn();
  const labels = { current: [] };
  const handle = createLogicWorkerMessageHandler({
    labelGenRef: { current: 6 },
    factionLabelsRef: labels,
    inFlightTimelapseLabelsRef: { current: new Map() },
    timelapseModeRef: { current: false },
    resolveTimelapseLabelWaiter: resolve,
  } as unknown as LogicWorkerHandlerDeps);
  handle({ data: { type: 'factionLabels', labelGen: 5, labels: [{ id: 1 }] } } as MessageEvent);
  expect(labels.current).toEqual([]);
  expect(resolve).not.toHaveBeenCalled();
});

it('タイムラプス再生中は期限切れと世代なしのラベル応答で待機や表示を変更しない', () => {
  const resolve = vi.fn();
  const labels = { current: [] };
  const handle = createLogicWorkerMessageHandler({
    labelGenRef: { current: 6 },
    factionLabelsRef: labels,
    inFlightTimelapseLabelsRef: { current: new Map() },
    timelapseModeRef: { current: true },
    resolveTimelapseLabelWaiter: resolve,
  } as unknown as LogicWorkerHandlerDeps);
  for (const labelGen of [undefined, 6]) {
    handle({ data: { type: 'factionLabels', labelGen, labels: [{ id: 1 }] } } as MessageEvent);
    handle({ data: { type: 'factionLabelsFailed', labelGen } } as MessageEvent);
  }
  expect(labels.current).toEqual([]);
  expect(resolve).not.toHaveBeenCalled();
});

it('タイムラプスのラベル応答は前後どちらの応答順でも表示中フレームIDと一致するものだけ画面に反映する', () => {
  const makeHarness = (displayedFrameId: number) => {
    const cache = new Map<number, { labels?: unknown[] }>([
      [10, {}],
      [20, {}],
    ]);
    const inFlight = new Map<number, { frameId: number; deferApply: boolean }>([
      [1, { frameId: 10, deferApply: false }],
      [2, { frameId: 20, deferApply: false }],
    ]);
    const factionLabelsRef = { current: [] as unknown[] };
    const labelDirtyRef = { current: false };
    const requestRender = vi.fn();
    const resolveWaiter = vi.fn();
    const labelGenRef = { current: 2 };
    const handle = createLogicWorkerMessageHandler({
      renderer: { requestRender },
      labelGenRef,
      factionLabelsRef,
      labelDirtyRef,
      labelFailRetryCountRef: { current: 0 },
      labelRecomputeInFlightRef: { current: true },
      inFlightTimelapseLabelsRef: { current: inFlight },
      timelapseCacheRef: { current: cache },
      timelapseModeRef: { current: true },
      lastTimelapseFrameIdRef: { current: displayedFrameId },
      pendingFocusFactionRef: { current: null },
      inFlightLabelBoardVersionRef: { current: 0 },
      boardLabelVersionRef: { current: 0 },
      labelsStaleRef: { current: false },
      clearLabelFailRetry: vi.fn(),
      resolveTimelapseLabelWaiter: resolveWaiter,
    } as unknown as LogicWorkerHandlerDeps);
    return { handle, cache, factionLabelsRef, requestRender, labelGenRef };
  };

  // 応答順 1: 前フレーム (10, gen=1) が先、表示中の後フレーム (20, gen=2) が後
  {
    const h = makeHarness(20);
    h.handle({ data: { type: 'factionLabels', labelGen: 1, labels: [{ factionId: 10 }] } } as MessageEvent);
    expect(h.factionLabelsRef.current).toEqual([]);
    expect(h.cache.get(10)?.labels).toEqual([{ factionId: 10 }]);

    h.handle({ data: { type: 'factionLabels', labelGen: 2, labels: [{ factionId: 20 }] } } as MessageEvent);
    expect(h.factionLabelsRef.current).toEqual([{ factionId: 20 }]);
    expect(h.requestRender).toHaveBeenCalledTimes(1);
  }

  // 応答順 2: 表示中の後フレーム (20, gen=2) が先、前フレーム (10) が同じ最新世代で後から到着してもフレームID不一致で上書きしない
  {
    const h = makeHarness(20);
    h.handle({ data: { type: 'factionLabels', labelGen: 2, labels: [{ factionId: 20 }] } } as MessageEvent);
    expect(h.factionLabelsRef.current).toEqual([{ factionId: 20 }]);

    // 仮に別フレーム (10) の応答が最新世代扱いで到着しても lastTimelapseFrameIdRef (20) と不一致なら表示を上書きしない
    h.labelGenRef.current = 1;
    h.handle({ data: { type: 'factionLabels', labelGen: 1, labels: [{ factionId: 10 }] } } as MessageEvent);
    expect(h.factionLabelsRef.current).toEqual([{ factionId: 20 }]);
    expect(h.cache.get(10)?.labels).toEqual([{ factionId: 10 }]);
  }
});

it('Aの再試行待ち中に別セルBを選択して失敗したら旧タイマーを置き換えてBのみ回復し、同一対象の上限は維持する', () => {
  vi.useFakeTimers();
  vi.stubGlobal('window', globalThis);
  try {
    const selectInspectReqIdRef = { current: 1 };
    const stateRef = { current: { selectedCell: { x: 1, y: 1 } as { x: number; y: number } | null } };
    const refreshedCells: Array<{ x: number; y: number }> = [];
    const refreshActiveInspectRef = {
      current: vi.fn((slot?: string) => {
        if (slot === 'selected' && stateRef.current.selectedCell) {
          refreshedCells.push({ ...stateRef.current.selectedCell });
          selectInspectReqIdRef.current += 1;
        }
      }),
    };
    const handle = createLogicWorkerMessageHandler({
      stateRef,
      renderer: { hoverX: -1, hoverY: -1 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef,
      pendingWarInspectReqIdRef: { current: 0 },
      hoverInfoRef: { current: null },
      selectedInfoRef: { current: null },
      notifyInspectListeners: vi.fn(),
      refreshActiveInspectRef,
      unmountedRef: { current: false },
      timelapseModeRef: { current: false },
    } as unknown as LogicWorkerHandlerDeps);

    // 1. セル A (1,1) の reqId=1 が失敗し、200ms 後の再試行タイマーが予約される
    handle({ data: { type: 'inspectFailed', requestId: 1, slot: 'selected' } } as MessageEvent);
    vi.advanceTimersByTime(100);
    expect(refreshedCells).toEqual([]);

    // 2. タイマー発火前に別セル B (2,2) を選択 (reqId=2) して失敗 → 旧タイマーを置き換えて B 用の再試行を予約する
    stateRef.current.selectedCell = { x: 2, y: 2 };
    selectInspectReqIdRef.current = 2;
    handle({ data: { type: 'inspectFailed', requestId: 2, slot: 'selected' } } as MessageEvent);

    // A の旧タイマー時刻 (残り100ms) では発火せず、B の 200ms 後に B のみ回復する
    vi.advanceTimersByTime(100);
    expect(refreshedCells).toEqual([]);
    vi.advanceTimersByTime(100);
    expect(refreshedCells).toEqual([{ x: 2, y: 2 }]);

    // 3. 同一セル B (2,2) でさらに失敗を繰り返しても上限 (3回) を超えない
    // すでに1回再試行済み (reqId=3) -> 2回目 (400ms) -> 3回目 (800ms) -> 4回目は予約されない
    handle({ data: { type: 'inspectFailed', requestId: selectInspectReqIdRef.current, slot: 'selected' } } as MessageEvent);
    vi.advanceTimersByTime(400);
    expect(refreshedCells).toHaveLength(2);

    handle({ data: { type: 'inspectFailed', requestId: selectInspectReqIdRef.current, slot: 'selected' } } as MessageEvent);
    vi.advanceTimersByTime(800);
    expect(refreshedCells).toHaveLength(3);

    handle({ data: { type: 'inspectFailed', requestId: selectInspectReqIdRef.current, slot: 'selected' } } as MessageEvent);
    vi.advanceTimersByTime(5000);
    expect(refreshedCells).toHaveLength(3);
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it('勢力名OFFでもライブ保護国モード(overlayMode=6)なら関係線アンカー再計算を実行し、通常モードでは抑止する', () => {
  vi.useFakeTimers();
  vi.stubGlobal('window', {
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
  });
  try {
    const postMessage = vi.fn();
    const logicWorker = { postMessage } as unknown as Worker;
    const rendererRef = { current: { overlayMode: 0 } };
    const labelsStaleRef = { current: false };
    const schedule = createScheduleLabelRecompute(logicWorker, {
      boardLabelVersionRef: { current: 0 },
      showFactionNamesRef: { current: false },
      rendererRef,
      labelsStaleRef,
      clearLabelFailRetry: vi.fn(),
      recomputeTimerRef: { current: null },
      recomputeFirstPendingAtRef: { current: null },
      stateRef: { current: { boardWidth: 16, boardHeight: 16 } } as unknown as LogicWorkerHandlerDeps['stateRef'],
      timelapseModeRef: { current: false },
      labelRecomputeInFlightRef: { current: false },
      inFlightLabelBoardVersionRef: { current: 0 },
      labelGenRef: { current: 0 },
    });

    // 通常モード + 勢力名OFF: 再計算せず stale のみ立てる
    schedule();
    vi.advanceTimersByTime(2000);
    expect(postMessage).not.toHaveBeenCalled();
    expect(labelsStaleRef.current).toBe(true);

    // ライブ保護国モード(6) + 勢力名OFF: アンカー更新のため再計算を実行する
    rendererRef.current.overlayMode = 6;
    schedule();
    vi.advanceTimersByTime(2000);
    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(postMessage).toHaveBeenCalledWith({ type: 'recomputeLabels', labelGen: 1 });
    expect(labelsStaleRef.current).toBe(false);
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it('後続カメラ操作で pendingFocusFactionRef がクリアされた場合、旧ラベル応答を反映しつつジャンプは行わない', () => {
  const factionLabelsRef = { current: [] as unknown[] };
  const pendingFocusFactionRef: { current: number | null } = { current: 5 };
  const focusFactionAnchorRef = { current: vi.fn() };
  const renderer = { requestRender: vi.fn() };
  const labelGenRef = { current: 3 };
  const labels = [{ factionId: 5, centerX: 10, centerY: 10, spanW: 2, spanH: 2, isPrimary: true }];

  const handle = createLogicWorkerMessageHandler({
    renderer,
    factionLabelsRef,
    pendingFocusFactionRef,
    focusFactionAnchorRef,
    labelGenRef,
    labelRecomputeInFlightRef: { current: true },
    inFlightLabelBoardVersionRef: { current: 1 },
    boardLabelVersionRef: { current: 1 },
    labelsStaleRef: { current: false },
    labelDirtyRef: { current: false },
    showFactionNamesRef: { current: true },
    recomputeTimerRef: { current: null },
    logicWorkerRef: { current: null },
    timelapseModeRef: { current: false },
    unmountedRef: { current: false },
    clearScheduledLabelRecompute: vi.fn(),
    clearLabelFailRetry: vi.fn(),
    labelFailRetryCountRef: { current: 0 },
    inFlightTimelapseLabelsRef: { current: new Map() },
    resolveTimelapseLabelWaiter: vi.fn(),
  } as unknown as LogicWorkerHandlerDeps);

  // 後続のカメラ操作（ミニマップ移動 / F全体表示等）で保留ジャンプを失効させる
  pendingFocusFactionRef.current = null;

  // 旧ラベル成功応答が届いてもラベル反映は維持し、ジャンプは呼ばない
  handle({ data: { type: 'factionLabels', labelGen: 3, labels } } as MessageEvent);
  expect(factionLabelsRef.current).toEqual(labels);
  expect(renderer.requestRender).toHaveBeenCalledTimes(1);
  expect(focusFactionAnchorRef.current).not.toHaveBeenCalled();

  // 対照: 後続操作がなければ従来どおりジャンプする
  pendingFocusFactionRef.current = 5;
  handle({ data: { type: 'factionLabels', labelGen: 3, labels } } as MessageEvent);
  expect(focusFactionAnchorRef.current).toHaveBeenCalledWith(5);
});

it('GPU更新後に旧応答が届いても新しい領有版のアンカーが届くまで保存しない', () => {
  const acceptedLabelVersionRef = { current: null as number | null };
  const boardLabelVersionRef = { current: 1 };
  const postMessage = vi.fn();
  const handle = createLogicWorkerMessageHandler({
    acceptedLabelVersionRef, boardLabelVersionRef, renderer: { requestRender: vi.fn() },
    factionLabelsRef: { current: [] }, labelGenRef: { current: 3 },
    inFlightLabelBoardVersionRef: { current: 1 }, labelRecomputeInFlightRef: { current: true },
    labelsStaleRef: { current: false }, labelDirtyRef: { current: false },
    showFactionNamesRef: { current: true }, recomputeTimerRef: { current: null },
    logicWorkerRef: { current: { postMessage } }, pendingFocusFactionRef: { current: null },
    timelapseModeRef: { current: false }, unmountedRef: { current: false },
    clearLabelFailRetry: vi.fn(), labelFailRetryCountRef: { current: 0 },
    inFlightTimelapseLabelsRef: { current: new Map() }, resolveTimelapseLabelWaiter: vi.fn(),
  } as unknown as LogicWorkerHandlerDeps);
  const ready = (names: boolean, lines: number) =>
    mapAnchorsReady(names, 6, lines, boardLabelVersionRef.current, acceptedLabelVersionRef.current);
  const deliver = (labelGen: number) => handle({
    data: { type: 'factionLabels', labelGen, labels: [{ factionId: labelGen }] },
  } as MessageEvent);
  expect(ready(true, 0)).toBe(false);
  expect(ready(false, 0)).toBe(true);
  boardLabelVersionRef.current++;
  deliver(3);
  expect(postMessage).toHaveBeenCalledWith({ type: 'recomputeLabels', labelGen: 4 });
  expect(ready(true, 0)).toBe(false);
  expect(ready(false, 1)).toBe(false);
  deliver(4);
  expect(ready(true, 0)).toBe(true);
  expect(ready(false, 1)).toBe(true);
});
