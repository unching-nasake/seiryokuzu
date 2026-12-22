import { vi } from 'vitest';
import { CELL_BYTES } from '../../../shared/protocol';
import type { SharedBoardBuffers } from '../../../shared/sab';
import type { BatchActionOutcome } from '../../appHelpers';
import type { NetWorkerHandlerDeps } from './netWorkerHandler';

export type SentActionItem = NetWorkerHandlerDeps['params']['sentActionQueueRef']['current'][number];

export function makeDeps(overrides?: Partial<NetWorkerHandlerDeps['params']>) {
  const bw = 4;
  const bh = 4;
  const rawCells = new Uint8Array(bw * bh * CELL_BYTES);
  const gpuTex = new Uint8Array(bw * bh * 4);
  const buffers: SharedBoardBuffers = {
    sabEnabled: false,
    boardWidth: bw,
    boardHeight: bh,
    rawCellsBuffer: rawCells.buffer,
    gpuTexBuffer: gpuTex.buffer,
    rawCells,
    gpuTex,
    fallbackRev: 0,
    terrainRev: 0,
  };
  const rejectAllBatchWaiters = vi.fn();
  const setWsConnected = vi.fn();
  const syncUserAp = vi.fn();
  const logicPostMessage = vi.fn();
  const uploadDirtyRect = vi.fn();
  const requestRender = vi.fn();

  const params = {
    buffersRef: { current: buffers },
    bufferGenRef: { current: 1 },
    wsGenRef: { current: 3 },
    timelapseModeRef: { current: false },
    encirclementTicksMapRef: { current: new Map([[0, { ownerFactionId: 2, ticks: 1 }]]) },
    sentActionQueueRef: { current: [] as SentActionItem[] },
    batchActionWaitersRef: { current: new Map<number, (o: BatchActionOutcome) => void>() },
    rejectAllBatchWaitersRef: { current: rejectAllBatchWaiters },
    onlineCountFromWsRef: { current: true },
    hasWsConnectedOnceRef: { current: false },
    wsDisconnectToastShownRef: { current: false },
    wsDisconnectTimerRef: { current: null },
    setWsConnected,
    addToast: vi.fn(),
    scheduleNotifReconnectFetch: vi.fn(),
    stateRef: {
      current: {
        user: { id: 1, faction_id: 1, ap: 50 },
        factions: [{ id: 1, color_id: 1, initial_core_used: 0 }],
        season: { game_rules: { initial_core_quota: 500 } },
        actionMode: 0,
        selectedColorId: 1,
      },
    },
    seasonInitializedRef: { current: true },
    logicWorkerRef: { current: { postMessage: logicPostMessage } },
    notifyMinimapListeners: vi.fn(),
    cessionEditActiveRef: { current: false },
    cessionPreviewRef: { current: null },
    labelDirtyRef: { current: false },
    scheduleListFactions: vi.fn(),
    removeMultiSelectCellsRef: { current: vi.fn() },
    scheduleMultiSelectPlanRef: { current: vi.fn() },
    autoPaintEditActiveRef: { current: false },
    modalRef: { current: null },
    scheduleAutoPaintSummaryRefreshRef: { current: vi.fn() },
    setLogsLiveSignal: vi.fn(),
    hoverInfoRef: { current: null },
    setPendingWar: vi.fn(),
    fxListRef: { current: [] },
    recordRecentColor: vi.fn(),
    syncUserAp,
    onActionApplied: vi.fn(),
    ...overrides,
  } as unknown as NetWorkerHandlerDeps['params'];

  const deps = {
    params,
    renderer: {
      overlayMode: 0,
      uploadDirtyRect,
      requestRender,
    },
    logicWorker: { postMessage: logicPostMessage },
    scheduleLabelRecompute: vi.fn(),
    scheduleActiveInspectRefresh: vi.fn(),
    scheduleJitteredEncirclementTicksRefresh: vi.fn(),
  } as unknown as NetWorkerHandlerDeps;

  return {
    deps,
    buffers,
    rejectAllBatchWaiters,
    setWsConnected,
    syncUserAp,
    logicPostMessage,
    uploadDirtyRect,
  };
}
