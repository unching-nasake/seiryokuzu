import { computeFactionLabelAnchors } from '../../shared/factionLabels';
import { FramePreparation } from './framePreparation';
import { prepareFrame } from '../../shared/timelapse/prepare';
import { MAX_TIMELAPSE_LEADERBOARD_CACHE } from '../../shared/timelapse/types';
import { TimelapsePrefetch, TransientFrameError } from './timelapsePrefetch';
import {
  clearSnapshotLabels, enqueueSnapshotLabels, finishSnapshotLabels, labelOwners,
  LABEL_WORKER_TIMEOUT_MS, type SnapshotLabelJob,
} from '../../timelapse-standalone/playback';
import { useTimelapseTimer } from './useTimelapseTimer';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { BoardGLRenderer } from '../../renderer/glRenderer';
import { api } from '../../shared/api';
import { MAX_BOARD_SIZE } from '../../shared/sab';
import {
  CELL_BYTES,
  FactionClusterAnchor,
  TimelapseSeason,
  OverlayMode,
  SeasonStatus,
  TimelapseAllianceHistoryEntry,
  TimelapseDiplomacySnapshotEntry,
  TimelapseEvent,
  TimelapseFactionMeta,
  TimelapseFrameMeta,
} from '../../shared/protocol';
import {
  buildStandaloneTimelapseHtml,
  buildStandaloneTimelapseHtmlFromStream,
  createTimelapseControls,
  formatTimelapseExportFilename,
  getTimelapseCacheLimit,
  parseTimelapseBundle,
  putTimelapseCacheEntry,
  touchTimelapseCacheEntry,
  resolveTimelapseAlliancesForFrame,
  resolveTimelapseDiplomacyState,
  resolveTimelapseFactionsForFrame,
  resolveTimelapseFrameRenderRules,
  resolveTimelapseLeaderboardState,
  resolveStandaloneOverlayMode,
  StandaloneTimelapseInitialSettings,
  STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID,
  TimelapseLeaderboardSnapshot,
  TimelapseLeaderboardState,
  viewerSupportsSplitTimelapseFormat,
} from '../../shared/timelapse';
import {
  buildFactionNamesMap,
  syncRendererFactionMetadata,
} from './gameWorkers/useRendererDisplaySync';

const FRAME_TIMEOUT_MS = 15_000;

/** レスポンス本文を上限バイト数以内で逐次読み取り、上限超過時は即座にストリームを打ち切る */
async function readResponseBytesBounded(
  res: Response,
  maxBytes: number,
  stopped: Promise<never>
): Promise<ArrayBuffer> {
  const contentLengthHeader = res.headers?.get?.('content-length');
  // Content-Length は転送時の長さ。gzip では展開後の盤面より大きい場合もある。
  const encoding = res.headers?.get?.('content-encoding')?.toLowerCase();
  if (contentLengthHeader && (!encoding || encoding === 'identity')) {
    const cl = Number(contentLengthHeader);
    if (Number.isFinite(cl) && cl > maxBytes) {
      void res.body?.cancel().catch(() => {});
      throw new Error('タイムラプスフレームのデータサイズが上限を超えています');
    }
  }
  if (!res.body || typeof res.body.getReader !== 'function') {
    const buf = await Promise.race([res.arrayBuffer(), stopped]);
    if (buf.byteLength > maxBytes) {
      throw new Error('タイムラプスフレームのデータサイズが上限を超えています');
    }
    return buf;
  }
  const reader = res.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await Promise.race([reader.read(), stopped]);
      if (done) break;
      if (value && value.byteLength > 0) {
        total += value.byteLength;
        if (total > maxBytes) {
          void reader.cancel().catch(() => {});
          throw new Error('タイムラプスフレームのデータサイズが上限を超えています');
        }
        chunks.push(value);
      }
    }
  } catch (err) {
    void reader.cancel().catch(() => {});
    throw err;
  } finally {
    reader.releaseLock();
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out.buffer;
}

function isValidTimelapseBoardDim(value: number): boolean {
  return Number.isInteger(value) && value >= 1 && value <= MAX_BOARD_SIZE;
}

// 503 の待機と本文の読み取りも含めて、1 フレームの取得全体に期限を設ける。
export async function fetchTimelapseFrame(
  id: number,
  signal: AbortSignal,
  seasonId: number,
  cacheKey?: string,
  expectedDimensions?: { boardWidth: number; boardHeight: number }
) {
  signal.throwIfAborted();
  if (
    expectedDimensions &&
    (!isValidTimelapseBoardDim(expectedDimensions.boardWidth) ||
      !isValidTimelapseBoardDim(expectedDimensions.boardHeight))
  ) {
    throw new Error('タイムラプスフレームの盤面寸法が上限外または不正です');
  }
  const controller = new AbortController();
  const abort = () => controller.abort(signal.reason);
  signal.addEventListener('abort', abort, { once: true });
  const timer = setTimeout(() => controller.abort(
    new DOMException('フレームの取得がタイムアウトしました。再試行してください', 'TimeoutError')
  ), FRAME_TIMEOUT_MS);
  const stopped = new Promise<never>((_, reject) => {
    controller.signal.addEventListener('abort', () => reject(controller.signal.reason), { once: true });
  });
  try {
    const res = await Promise.race([requestFrame(id, controller.signal, seasonId, cacheKey), stopped]);
    if (!res.ok) {
      controller.signal.throwIfAborted();
      return { status: res.status, headers: res.headers, raw: null };
    }
    const rawHeaderW = res.headers?.get?.('x-board-width');
    const rawHeaderH = res.headers?.get?.('x-board-height');
    const hasHeaderW = rawHeaderW !== null && rawHeaderW !== undefined && rawHeaderW !== '';
    const hasHeaderH = rawHeaderH !== null && rawHeaderH !== undefined && rawHeaderH !== '';
    const headerW = hasHeaderW ? Number(rawHeaderW) : 0;
    const headerH = hasHeaderH ? Number(rawHeaderH) : 0;
    if ((hasHeaderW && !isValidTimelapseBoardDim(headerW)) || (hasHeaderH && !isValidTimelapseBoardDim(headerH))) {
      void res.body?.cancel().catch(() => {});
      throw new Error('タイムラプスフレームの盤面寸法が上限外または不正です');
    }
    if (expectedDimensions) {
      if (
        (hasHeaderW && headerW !== expectedDimensions.boardWidth) ||
        (hasHeaderH && headerH !== expectedDimensions.boardHeight)
      ) {
        void res.body?.cancel().catch(() => {});
        throw new Error('タイムラプスフレームの盤面寸法が一覧と一致しません');
      }
    }
    const effectiveW = hasHeaderW ? headerW : (expectedDimensions?.boardWidth ?? 0);
    const effectiveH = hasHeaderH ? headerH : (expectedDimensions?.boardHeight ?? 0);
    const expectedBytes =
      isValidTimelapseBoardDim(effectiveW) && isValidTimelapseBoardDim(effectiveH)
        ? effectiveW * effectiveH * CELL_BYTES
        : null;
    const raw = await readResponseBytesBounded(
      res, expectedBytes ?? MAX_BOARD_SIZE * MAX_BOARD_SIZE * CELL_BYTES, stopped
    );
    controller.signal.throwIfAborted();
    return { status: res.status, headers: res.headers, raw };
  } catch (error) {
    if (!signal.aborted && (error instanceof TypeError ||
        (error instanceof DOMException && error.name === 'NetworkError'))) {
      throw new TransientFrameError(error.message, { cause: error });
    }
    throw error;
  } finally {
    clearTimeout(timer);
    signal.removeEventListener('abort', abort);
  }
}

async function requestFrame(
  id: number,
  signal: AbortSignal,
  seasonId: number,
  cacheKey?: string
): Promise<Response> {
  const versionParam = cacheKey ? `&v=${encodeURIComponent(cacheKey)}` : '';
  const url = `/api/timelapse/frames/${id}?season_id=${seasonId}${versionParam}`;
  // 旧録画の簡易識別子は復元後に同じ値を取り得るため、HTTP キャッシュを再利用しない。
  const cacheMode: RequestCache = cacheKey && /^r1:[0-9a-f]{32}$/.test(cacheKey) ? 'force-cache' : 'no-store';
  for (let attempt = 0; ; attempt++) {
    signal.throwIfAborted();
    const res = await fetch(url, { cache: cacheMode, signal });
    // 最終エラーも本文を使わない。破棄の遅延や失敗で HTTP ステータスを失わないようにする。
    if (!res.ok) void res.body?.cancel().catch(() => {});
    if (res.status !== 503 || attempt >= 2) return res;
    signal.throwIfAborted();
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => {
        signal.removeEventListener('abort', abort);
        resolve();
      }, 250 * (attempt + 1) + Math.random() * 150);
      function abort() {
        clearTimeout(timer);
        reject(signal.reason);
      }
      signal.addEventListener('abort', abort, { once: true });
    });
  }
}

export interface TimelapseCacheEntry {
  gpu: Uint8Array;
  raw?: Uint8Array;
  owners?: Uint16Array<ArrayBuffer>;
  leaderboard?: TimelapseLeaderboardSnapshot;
  boardWidth: number;
  boardHeight: number;
  hasOldCore?: boolean;
  labels?: FactionClusterAnchor[];
}

class FrameVersionMismatch extends Error {}

async function readFrame(meta: TimelapseFrameMeta, season: TimelapseSeason, signal: AbortSignal,
  prepare: FramePreparation, foreground: boolean, labels: boolean, ranking: boolean
): Promise<TimelapseCacheEntry> {
  if (!isValidTimelapseBoardDim(meta.board_width) || !isValidTimelapseBoardDim(meta.board_height)) {
    throw new Error('タイムラプスフレームの盤面寸法が上限外または不正です');
  }
  const res = await fetchTimelapseFrame(meta.id, signal, season.season_id, meta.content_hash, {
    boardWidth: meta.board_width,
    boardHeight: meta.board_height,
  });
  if (res.status === 409 && res.headers?.get?.('x-timelapse-version-mismatch') === '1') {
    throw new FrameVersionMismatch('フレームの版が変わりました。再読込で一覧を更新してください');
  }
  if (!res.raw) {
    const message = `タイムラプスフレームの取得に失敗しました (HTTP ${res.status})`;
    if ([408, 429, 500, 502, 503, 504].includes(res.status)) throw new TransientFrameError(message);
    throw new Error(message);
  }
  const raw = new Uint8Array(res.raw);
  signal.throwIfAborted();
  const width = Number(res.headers.get('x-board-width'));
  const height = Number(res.headers.get('x-board-height'));
  const boardWidth = isValidTimelapseBoardDim(width) ? width : meta.board_width;
  const boardHeight = isValidTimelapseBoardDim(height) ? height : meta.board_height;
  if (
    !isValidTimelapseBoardDim(boardWidth) ||
    !isValidTimelapseBoardDim(boardHeight) ||
    raw.byteLength === 0 ||
    boardWidth * boardHeight * CELL_BYTES !== raw.byteLength
  ) {
    throw new Error('タイムラプスフレームのデータサイズが不正です');
  }
  const rules = resolveTimelapseFrameRenderRules(meta, season);
  const args = [raw, rules.assimilationRequiredTicks, rules.maxLayers, labels, ranking] as const;
  try {
    return { ...await prepare.run(signal, foreground, ...args), boardWidth, boardHeight };
  } catch (err) {
    signal.throwIfAborted();
    if (err instanceof DOMException && err.name === 'AbortError') throw err;
    // 転送済みの正本は Worker 障害時のみ再取得し、同じ内容版を照合する。
    if (!raw.byteLength) return readFrame(meta, season, signal, prepare, foreground, labels, ranking);
    return { raw, ...prepareFrame(...args), boardWidth, boardHeight };
  }
}

export interface UseTimelapseControllerParams {
  rendererRef: { current: BoardGLRenderer | null };
  logicWorkerRef: { current: Worker | null };
  stateRef: {
    current: { boardWidth: number; boardHeight: number; season: SeasonStatus };
  };
  showFactionNamesRef: { current: boolean };
  showTimelapseWarLinesRef?: { current: boolean };
  showTimelapseLeaderboard: boolean;
  factionLabelsRef: { current: FactionClusterAnchor[] };
  labelDirtyRef: { current: boolean };
  labelGenRef: { current: number };
  labelRecomputeInFlightRef: { current: boolean };
  labelFailRetryCountRef: { current: number };
  pendingFocusFactionRef: { current: number | null };
  clearScheduledLabelRecomputeRef: { current: () => void };
  clearLabelFailRetryRef: { current: () => void };
  reallocateForBoardSizeRef: { current: (nextWidth: number, nextHeight?: number) => void };
  onBeforeEnterTimelapseRef: { current: () => void };
  isMultiSelectRunningRef?: { current: () => boolean };
  setMobileMenuOpen: (open: boolean) => void;
  setHighlightedLogArea: (area: null) => void;
  addToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
  glPlaybackReady?: boolean;
}

export function useTimelapseController({
  rendererRef,
  logicWorkerRef,
  stateRef,
  showFactionNamesRef,
  showTimelapseWarLinesRef,
  showTimelapseLeaderboard,
  factionLabelsRef,
  labelDirtyRef,
  labelGenRef,
  labelRecomputeInFlightRef,
  labelFailRetryCountRef,
  pendingFocusFactionRef,
  clearScheduledLabelRecomputeRef,
  clearLabelFailRetryRef,
  reallocateForBoardSizeRef,
  onBeforeEnterTimelapseRef,
  isMultiSelectRunningRef,
  setMobileMenuOpen,
  setHighlightedLogArea,
  addToast,
  glPlaybackReady = true,
}: UseTimelapseControllerParams) {
  const [seasons, setSeasons] = useState<TimelapseSeason[]>([]);
  const [selected, setSelected] = useState<TimelapseSeason | null>(null);
  const [switching, setSwitching] = useState(false);
  const [timelapseMode, setTimelapseMode] = useState<boolean>(false);
  const [timelapseFrames, setTimelapseFrames] = useState<TimelapseFrameMeta[]>([]);
  const [timelapseFactions, setTimelapseFactions] = useState<TimelapseFactionMeta[]>([]);
  const [timelapseDiplomacySnapshots, setTimelapseDiplomacySnapshots] = useState<
    TimelapseDiplomacySnapshotEntry[]
  >([]);
  const timelapseDiplomacySnapshotsRef = useRef<TimelapseDiplomacySnapshotEntry[]>([]);
  timelapseDiplomacySnapshotsRef.current = timelapseDiplomacySnapshots;
  const [timelapseEvents, setTimelapseEvents] = useState<TimelapseEvent[]>([]);
  const hasTimelapseDiplomacyRef = useRef(false);
  const timelapseFactionsRef = useRef<TimelapseFactionMeta[]>([]);
  timelapseFactionsRef.current = timelapseFactions;
  const [timelapseAllianceHistory, setTimelapseAllianceHistory] = useState<TimelapseAllianceHistoryEntry[]>([]);
  const timelapseAllianceHistoryRef = useRef<TimelapseAllianceHistoryEntry[]>([]);
  timelapseAllianceHistoryRef.current = timelapseAllianceHistory;
  const [timelapseIndex, setTimelapseIndex] = useState<number>(0);
  const [timelapseDisplayedIndex, setTimelapseDisplayedIndex] = useState<number>(0);
  const [timelapsePlaying, setTimelapsePlaying] = useState<boolean>(false);
  const [timelapseSpeed, setTimelapseSpeed] = useState<number>(1);
  const [timelapseLoading, setTimelapseLoading] = useState<boolean>(false);
  const [timelapseLoadFailed, setTimelapseLoadFailed] = useState<boolean>(false);
  const [timelapseOpenError, setTimelapseOpenError] = useState<{
    message: string;
    seasonId?: number;
  } | null>(null);
  const clearTimelapseOpenError = useCallback(() => setTimelapseOpenError(null), []);
  const [timelapseRetrySeq, setTimelapseRetrySeq] = useState<number>(0);
  const [timelapseLoadedState, setTimelapseLoadedState] = useState<{
    key: string;
    startedAt: number;
  } | null>(null);
  const [timelapseDownloading, setTimelapseDownloading] = useState<boolean>(false);
  const [timelapseDownloadError, setDownloadError] = useState<string | null>(null);
  const [timelapseDownloadProgress, setTimelapseDownloadProgress] = useState<number | null>(null);
  const [timelapseLeaderboard, setTimelapseLeaderboard] =
    useState<TimelapseLeaderboardState | null>(null);

  const timelapseCacheRef = useRef<Map<number, TimelapseCacheEntry>>(new Map());
  const timelapseLeaderboardCacheRef = useRef<Map<number, TimelapseLeaderboardSnapshot>>(new Map());
  const showTimelapseLeaderboardRef = useRef<boolean>(showTimelapseLeaderboard);
  showTimelapseLeaderboardRef.current = showTimelapseLeaderboard;
  const lastTimelapseFrameIdRef = useRef<number | null>(null);
  const inFlightTimelapseLabelsRef = useRef<
    Map<number, SnapshotLabelJob>
  >(new Map());
  const timelapseLabelWaiterRef = useRef<{
    labelGen: number;
    frameId: number;
    resolve: () => void;
    timerId: number;
  } | null>(null);
  const timelapseModeRef = useRef<boolean>(false);
  timelapseModeRef.current = timelapseMode;
  // 個別フレーム読込とシーズン切替の中断・世代を分離し、旧effectが新シーズン取得を中断しないようにする
  const needsLabels = useCallback((id: number) => {
    if (showFactionNamesRef.current) return true;
    const diplomacy = resolveTimelapseDiplomacyState(timelapseDiplomacySnapshotsRef.current, id);
    return (Boolean(showTimelapseWarLinesRef?.current) && (diplomacy?.wars?.length ?? 0) > 0) ||
      (rendererRef.current?.overlayMode === 6 && (diplomacy?.protectorates?.length ?? 0) > 0);
  }, [showFactionNamesRef, showTimelapseWarLinesRef, rendererRef]);
  const prepare = useMemo(() => new FramePreparation(), []);
  const loadTimelapseFrame = useCallback((meta: TimelapseFrameMeta, season: TimelapseSeason,
    signal: AbortSignal, foreground = true) =>
    readFrame(meta, season, signal, prepare, foreground, needsLabels(meta.id), showTimelapseLeaderboardRef.current),
    [prepare, needsLabels]);
  const prefetch = useMemo(() => new TimelapsePrefetch(
    (meta, season, signal) => loadTimelapseFrame(meta, season, signal, false), needsLabels
  ), [loadTimelapseFrame, needsLabels]);
  useLayoutEffect(() => () => prepare.dispose(), [prepare]);
  const timelapseAbortRef = useRef<AbortController | null>(null);
  const timelapseSwitchAbortRef = useRef<AbortController | null>(null);
  const timelapseDownloadAbortRef = useRef<AbortController | null>(null);
  const timelapseDownloadingRef = useRef<boolean>(false);
  const timelapseGenRef = useRef(0);
  const timelapsePlaybackGenRef = useRef(0);
  const timelapseSwitchGenRef = useRef(0);
  const switchingRef = useRef<boolean>(false);
  const timelapsePendingBoardSizeRef = useRef<{ width: number; height: number } | null>(null);
  const lastTimelapseGpuRef = useRef<{
    gpu: Uint8Array;
    raw?: Uint8Array;
    boardWidth: number;
    boardHeight: number;
  } | null>(null);

  const resolveTimelapseLabelWaiter = useCallback((onlyForGen?: number) => {
    const cur = timelapseLabelWaiterRef.current;
    if (!cur) return;
    if (onlyForGen !== undefined && cur.labelGen !== onlyForGen) return;
    window.clearTimeout(cur.timerId);
    timelapseLabelWaiterRef.current = null;
    cur.resolve();
  }, []);

  const requestTimelapseLabels = useCallback(
    (
      frameId: number,
      cached: {
        raw?: Uint8Array;
        owners?: Uint16Array<ArrayBuffer>;
        boardWidth: number;
        boardHeight: number;
        labels?: FactionClusterAnchor[];
      },
      waitMaxMs = 0,
      deferApply = false
    ): Promise<void> => {
      // 新しいシーク先フレームのラベル計算を待機中の場合、勢力名再表示などからの別フレーム要求で待機を解除・上書きしない
      const activeWaiter = timelapseLabelWaiterRef.current;
      if (activeWaiter && !deferApply && waitMaxMs <= 0 && activeWaiter.frameId !== frameId) {
        return Promise.resolve();
      }
      if (cached.labels) {
        resolveTimelapseLabelWaiter();
        labelGenRef.current++;
        if (!deferApply) {
          factionLabelsRef.current = cached.labels;
          labelDirtyRef.current = true;
          rendererRef.current?.requestRender();
        }
        return Promise.resolve();
      }
      if (!needsLabels(frameId)) {
        resolveTimelapseLabelWaiter();
        labelGenRef.current++;
        if (!deferApply) {
          factionLabelsRef.current = [];
          labelDirtyRef.current = true;
          rendererRef.current?.requestRender();
        }
        return Promise.resolve();
      }
      if (!logicWorkerRef.current || !cached.raw) {
        if (cached.raw && typeof Worker === 'undefined') {
          cached.labels = computeFactionLabelAnchors(cached.owners ?? cached.raw,
            cached.boardWidth, undefined, undefined, cached.boardHeight);
          cached.owners = undefined;
          if (!deferApply) {
            factionLabelsRef.current = cached.labels;
            labelDirtyRef.current = true;
            rendererRef.current?.requestRender();
          }
        }
        resolveTimelapseLabelWaiter();
        return Promise.resolve();
      }
      resolveTimelapseLabelWaiter();
      const jobs = inFlightTimelapseLabelsRef.current;
      const existing = jobs.get(labelGenRef.current);
      const raw = cached.raw;
      let labelGen = labelGenRef.current;
      if (existing && existing.frameId === frameId && existing.raw === raw) {
        existing.deferApply = deferApply;
      } else {
        labelGen = ++labelGenRef.current;
        const worker = logicWorkerRef.current;
        const job: SnapshotLabelJob = {
          frameId, deferApply, raw,
          start: () => {
            // 表示待ちの期限より長く待ち、応答が途絶えたときだけ次の計算へ進む。
            const fail = () => {
              if (jobs.get(labelGen) !== job) return;
              finishSnapshotLabels(jobs, labelGen, labelGenRef.current);
              resolveTimelapseLabelWaiter(labelGen);
            };
            job.timer = setTimeout(fail, LABEL_WORKER_TIMEOUT_MS);
            try {
              const owners = cached.owners ?? labelOwners(raw);
              cached.owners = undefined;
              worker.postMessage({
                type: 'computeLabelsFromSnapshot', boardWidth: cached.boardWidth,
                boardHeight: cached.boardHeight, owners, labelGen,
              }, [owners.buffer]);
            } catch {
              fail();
            }
          },
        };
        enqueueSnapshotLabels(jobs, labelGen, job);
      }
      if (waitMaxMs <= 0 || !jobs.has(labelGen)) {
        return Promise.resolve();
      }
      return new Promise<void>((resolve) => {
        const timerId = window.setTimeout(() => {
          resolveTimelapseLabelWaiter(labelGen);
        }, waitMaxMs);
        timelapseLabelWaiterRef.current = { labelGen, frameId, resolve, timerId };
      });
    },
    [
      needsLabels,
      factionLabelsRef,
      labelDirtyRef,
      labelGenRef,
      logicWorkerRef,
      rendererRef,
      resolveTimelapseLabelWaiter,
      showFactionNamesRef,
      showTimelapseWarLinesRef,
    ]
  );

  const mismatchRef = useRef<TimelapseFrameMeta | null>(null);
  const retryMismatchRef = useRef<TimelapseFrameMeta | null>(null);
  const applyFrameList = useCallback((res: Awaited<ReturnType<typeof api.listTimelapseFrames>>) => {
    setSelected(res.season);
    setTimelapseFrames(res.frames);
    setTimelapseFactions(res.factions ?? []);
    const nextSnaps = res.diplomacy_snapshots ?? [];
    const nextEvents = res.events ?? [];
    hasTimelapseDiplomacyRef.current = nextSnaps.length > 0 || nextEvents.length > 0;
    timelapseDiplomacySnapshotsRef.current = nextSnaps;
    setTimelapseDiplomacySnapshots(nextSnaps);
    setTimelapseEvents(nextEvents);
    timelapseFactionsRef.current = res.factions ?? [];
    setTimelapseAllianceHistory(res.alliance_history ?? []);
    timelapseAllianceHistoryRef.current = res.alliance_history ?? [];
    timelapseLeaderboardCacheRef.current.clear();
    setTimelapseLeaderboard(null);
  }, []);

  const showTimelapseFrameAt = useCallback(
    async (frames: TimelapseFrameMeta[], idx: number, expectedSwitchGen?: number): Promise<boolean> => {
      // シーズン切替中または旧シーズン世代からの呼び出しは開始前に拒否する
      if (
        switchingRef.current ||
        (expectedSwitchGen !== undefined && expectedSwitchGen !== timelapseSwitchGenRef.current)
      ) {
        return false;
      }
      const meta = frames[idx];
      const renderer = rendererRef.current;
      if (!meta || !renderer || !selected) return false;

      timelapseAbortRef.current?.abort();
      const prefetched = prefetch.take(meta, selected);
      if (prefetched) prepare.prioritize(prefetched.controller.signal);
      const controller = prefetched?.controller ?? new AbortController();
      timelapseAbortRef.current = controller;
      const gen = ++timelapseGenRef.current;
      const isStale = () =>
        switchingRef.current ||
        gen !== timelapseGenRef.current ||
        !timelapseModeRef.current ||
        (expectedSwitchGen !== undefined && expectedSwitchGen !== timelapseSwitchGenRef.current);

      const refreshList = retryMismatchRef.current === meta;
      retryMismatchRef.current = null;
      mismatchRef.current = null;
      const cache = timelapseCacheRef.current;
      let cached = touchTimelapseCacheEntry(cache, meta.id);
      if (!cached) {
        try {
          if (refreshList) {
            const res = await api.listTimelapseFrames(selected.season_id, controller.signal);
            if (isStale()) return false;
            const nextIndex = res.frames.findIndex(frame => frame.id === meta.id);
            if (res.season.season_id !== selected.season_id || nextIndex < 0) {
              throw new FrameVersionMismatch('対象フレームが見つかりません。シーズンを選び直してください');
            }
            // 新版を取得できるまで旧表示の一覧・配色・盤面を一緒に維持する。
            const replacement = await loadTimelapseFrame(res.frames[nextIndex], res.season, controller.signal);
            if (isStale()) return false;
            cache.clear();
            cache.set(meta.id, replacement);
            clearSnapshotLabels(inFlightTimelapseLabelsRef.current);
            labelGenRef.current++;
            lastTimelapseFrameIdRef.current = null;
            applyFrameList(res);
            setTimelapseIndex(nextIndex);
            // 一覧更新後の描画effectがキャッシュ済みの新版を表示する。
            return true;
          }
          cached = await (prefetched?.result ?? loadTimelapseFrame(meta, selected, controller.signal));
          if (isStale()) return false;
          // 盤面サイズに応じてキャッシュ上限を調整（1000x1000時のメモリ圧迫防止）
          putTimelapseCacheEntry(cache, meta.id, cached, getTimelapseCacheLimit(cached.boardWidth, cached.boardHeight));
        } catch (err) {
          if (err instanceof DOMException && err.name === 'AbortError') {
            return false;
          }
          if (!isStale()) {
            if (refreshList || err instanceof FrameVersionMismatch) mismatchRef.current = meta;
            addToast(err instanceof Error ? err.message : 'タイムラプスフレームの読込に失敗しました', 'error');
          }
          return false;
        }
      }

      if (isStale()) return false;
      clearScheduledLabelRecomputeRef.current();
      clearLabelFailRetryRef.current();
      labelFailRetryCountRef.current = 0;
      // 初回は旧シーズンの盤面を残さず、ラベルだけ後から反映する。
      const waitMs = lastTimelapseFrameIdRef.current === null ? 0 : 1200;
      const deadline = performance.now() + waitMs;
      if (prefetched?.labels && !cached.labels && prefetched.entry === cached) {
        const cancel = () => prefetch.cancelLabels(prefetched);
        if (waitMs && needsLabels(meta.id)) {
          const timer = setTimeout(cancel, waitMs);
          try {
            const labels = await prefetched.labels;
            if (isStale()) return false;
            if (labels) cached.labels = labels;
          } finally {
            clearTimeout(timer);
          }
        } else cancel();
      }
      // 先行計算が失敗した場合も、通常Workerには残り時間だけを割り当てる。
      await requestTimelapseLabels(meta.id, cached, Math.max(0, deadline - performance.now()), true);
      if (isStale()) return false;
      // タイムアウトで未完了の場合は、遅れて到着した計算結果をそのまま画面へ反映できるよう deferApply を解除する
      const pendingTl = inFlightTimelapseLabelsRef.current.get(labelGenRef.current);
      if (pendingTl && pendingTl.frameId === meta.id) {
        pendingTl.deferApply = false;
      }
      const cachedW = cached.boardWidth;
      const cachedH = cached.boardHeight;
      lastTimelapseFrameIdRef.current = meta.id;
      lastTimelapseGpuRef.current = {
        gpu: cached.gpu,
        raw: cached.raw,
        boardWidth: cachedW,
        boardHeight: cachedH,
      };
      const frameDiplomacy = resolveTimelapseDiplomacyState(
        timelapseDiplomacySnapshotsRef.current,
        meta.id
      );
      const frameHasWarLines =
        Boolean(showTimelapseWarLinesRef?.current) && (frameDiplomacy?.wars?.length ?? 0) > 0;
      const frameHasProtectorateLines =
        renderer.overlayMode === 6 && (frameDiplomacy?.protectorates?.length ?? 0) > 0;
      factionLabelsRef.current =
        showFactionNamesRef.current || frameHasWarLines || frameHasProtectorateLines
          ? (cached.labels ?? [])
          : [];
      labelDirtyRef.current = true;
      const rules = resolveTimelapseFrameRenderRules(meta, selected);
      renderer.maxLayers = rules.maxLayers;
      renderer.assimilationRequiredTicks = rules.assimilationRequiredTicks;
      const frameProtectorates = (frameDiplomacy?.protectorates ?? []).map((p) => ({
        suzerain_faction_id: p.suzerain,
        protectorate_faction_id: p.protectorate,
      }));
      syncRendererFactionMetadata(renderer, {
        factions: resolveTimelapseFactionsForFrame(timelapseFactionsRef.current, meta.id),
        myFactionId: 0,
        myWarSet: new Set(),
        alliances: resolveTimelapseAlliancesForFrame(
          timelapseAllianceHistoryRef.current,
          meta.id,
          timelapseDiplomacySnapshotsRef.current
        ),
        myTruceSet: undefined,
        protectorates: frameProtectorates,
        factionNames: buildFactionNamesMap(timelapseFactionsRef.current, meta.id),
      });
      renderer.uploadFullBoard(
        cached.gpu,
        cachedW,
        undefined,
        cachedH,
        cached.hasOldCore
      );
      setTimelapseDisplayedIndex(idx);

      // 勢力リーダーボード集計（表示中のみフレームID単位LRUキャッシュで集計）
      if (showTimelapseLeaderboardRef.current) {
        if (cached.leaderboard) {
          putTimelapseCacheEntry(timelapseLeaderboardCacheRef.current, meta.id,
            cached.leaderboard, MAX_TIMELAPSE_LEADERBOARD_CACHE);
          cached.leaderboard = undefined;
        }
        setTimelapseLeaderboard(
          resolveTimelapseLeaderboardState(
            timelapseLeaderboardCacheRef.current,
            frames,
            idx,
            cached.gpu,
            cachedW,
            cachedH
          )
        );
      }
      return true;
    },
    [
      addToast,
      applyFrameList,
      clearLabelFailRetryRef,
      clearScheduledLabelRecomputeRef,
      factionLabelsRef,
      labelDirtyRef,
      labelFailRetryCountRef,
      labelGenRef,
      rendererRef,
      prefetch,
      prepare,
      loadTimelapseFrame,
      needsLabels,
      requestTimelapseLabels,
      showFactionNamesRef,
      showTimelapseWarLinesRef,
      selected,
    ]
  );

  const openTimelapse = useCallback(async (seasonId?: number) => {
    if (!timelapseModeRef.current && isMultiSelectRunningRef?.current()) {
      addToast('一括操作の実行中はタイムラプス再生へ切り替えできません', 'info');
      return;
    }
    timelapsePlaybackGenRef.current++;
    timelapseSwitchAbortRef.current?.abort();
    timelapseAbortRef.current?.abort();
    timelapseDownloadAbortRef.current?.abort();
    setDownloadError(null);
    const controller = new AbortController();
    timelapseSwitchAbortRef.current = controller;
    const openGen = ++timelapseSwitchGenRef.current;
    timelapseGenRef.current++;
    switchingRef.current = true;
    setMobileMenuOpen(false);
    setSwitching(true);
    setTimelapsePlaying(false);
    setTimelapseLoading(true);
    setTimelapseOpenError(null);
    let keepLoadingForFirstFrame = false;
    let targetSeasonId: number | undefined = seasonId;
    try {
      const { seasons: choices } = await api.listTimelapseSeasons(controller.signal);
      if (openGen !== timelapseSwitchGenRef.current) return;
      // 先頭の読込失敗時にもライブ表示から別の記録を選べるようにする。
      setSeasons(choices);
      const selected = seasonId ?? choices[0]?.season_id;
      targetSeasonId = selected;
      if (selected === undefined) {
        addToast('まだタイムラプス履歴がありません', 'info');
        return;
      }
      let res = await api.listTimelapseFrames(selected, controller.signal);
      if (openGen !== timelapseSwitchGenRef.current) return;
      if (seasonId === undefined && !res.frames.length && choices.length > 1) {
        targetSeasonId = choices[1].season_id;
        res = await api.listTimelapseFrames(targetSeasonId, controller.signal);
        if (openGen !== timelapseSwitchGenRef.current) return;
        addToast('現在のシーズンは未撮影のため、直近のアーカイブを開きました', 'info');
      }
      if (!res.frames.length) {
        addToast('このシーズンにはまだタイムラプス履歴がありません', 'info');
        return;
      }
      // 初回入室・シーズン切替のいずれでも、先頭フレームの取得成功を確認してからタイムラプス表示へ切り替える
      const firstId = res.frames[0].id;
      let startIndex = 0;
      let first: TimelapseCacheEntry;
      try {
        first = await loadTimelapseFrame(res.frames[0], res.season, controller.signal);
      } catch (err) {
        if (!(err instanceof FrameVersionMismatch) || openGen !== timelapseSwitchGenRef.current) throw err;
        // 入室前は再読込ボタンがないため、同一シーズンの同一IDを一度だけ再取得する。
        const sid = res.season.season_id;
        res = await api.listTimelapseFrames(sid, controller.signal);
        if (openGen !== timelapseSwitchGenRef.current) return;
        startIndex = res.frames.findIndex(frame => frame.id === firstId);
        if (res.season.season_id !== sid || startIndex < 0) {
          throw new Error('対象フレームが見つかりません。タイムラプスを開き直してください');
        }
        first = await loadTimelapseFrame(res.frames[startIndex], res.season, controller.signal);
      }
      if (openGen !== timelapseSwitchGenRef.current) return;
      if (!timelapseModeRef.current && isMultiSelectRunningRef?.current()) {
        addToast('一括操作の実行中はタイムラプス再生へ切り替えできません', 'info');
        return;
      }
      timelapseCacheRef.current.clear();
      timelapseCacheRef.current.set(firstId, first);
      lastTimelapseGpuRef.current = null;
      setTimelapseLoadedState(null);
      setTimelapseLoadFailed(false);
      clearScheduledLabelRecomputeRef.current();
      clearLabelFailRetryRef.current();
      labelFailRetryCountRef.current = 0;
      resolveTimelapseLabelWaiter();
      clearSnapshotLabels(inFlightTimelapseLabelsRef.current);
      lastTimelapseFrameIdRef.current = null;
      labelGenRef.current++;
      factionLabelsRef.current = [];
      if (!timelapseModeRef.current) onBeforeEnterTimelapseRef.current();
      labelRecomputeInFlightRef.current = false;
      pendingFocusFactionRef.current = null;
      keepLoadingForFirstFrame = true;
      applyFrameList(res);
      setTimelapseDisplayedIndex(startIndex);
      setTimelapseIndex(startIndex);
      setTimelapseMode(true);
      setHighlightedLogArea(null);
      setTimelapsePlaying(startIndex + 1 < res.frames.length);
      timelapseModeRef.current = true;
      labelDirtyRef.current = true;
      rendererRef.current?.invalidateRestoreUpload();
      rendererRef.current?.requestRender();
    } catch (err) {
      if (openGen === timelapseSwitchGenRef.current) {
        const message =
          err instanceof FrameVersionMismatch
            ? 'フレームの版が変わりました。対象シーズンのタイムラプスを開き直してください'
            : (err as Error).message || 'タイムラプスの読み込みに失敗しました';
        setTimelapseOpenError({ message, seasonId: targetSeasonId });
        addToast(message, 'error');
      }
    } finally {
      if (openGen === timelapseSwitchGenRef.current) {
        switchingRef.current = false;
        setSwitching(false);
        if (!keepLoadingForFirstFrame) setTimelapseLoading(false);
      }
    }
  }, [
    addToast,
    loadTimelapseFrame,
    applyFrameList,
    clearLabelFailRetryRef,
    clearScheduledLabelRecomputeRef,
    factionLabelsRef,
    labelDirtyRef,
    labelFailRetryCountRef,
    labelGenRef,
    labelRecomputeInFlightRef,
    onBeforeEnterTimelapseRef,
  isMultiSelectRunningRef,
    pendingFocusFactionRef,
    rendererRef,
    resolveTimelapseLabelWaiter,
    setHighlightedLogArea,
    setMobileMenuOpen,
  ]);

  const closeTimelapse = useCallback(() => {
    timelapsePlaybackGenRef.current++;
    clearScheduledLabelRecomputeRef.current();
    clearLabelFailRetryRef.current();
    labelFailRetryCountRef.current = 0;
    resolveTimelapseLabelWaiter();
    clearSnapshotLabels(inFlightTimelapseLabelsRef.current);
    lastTimelapseFrameIdRef.current = null;
    labelRecomputeInFlightRef.current = false;
    pendingFocusFactionRef.current = null;
    timelapseSwitchAbortRef.current?.abort();
    timelapseAbortRef.current?.abort();
    timelapseDownloadAbortRef.current?.abort();
    timelapseSwitchGenRef.current++;
    timelapseGenRef.current++;
    switchingRef.current = false;
    labelGenRef.current++;
    setTimelapseLoading(false);
    setTimelapsePlaying(false);
    prepare.dispose();
    setTimelapseMode(false);
    setTimelapseOpenError(null);
    setSelected(null);
    setSwitching(false);
    setTimelapseFrames([]);
    setTimelapseFactions([]);
    setTimelapseAllianceHistory([]);
    timelapseAllianceHistoryRef.current = [];
    hasTimelapseDiplomacyRef.current = false;
    timelapseDiplomacySnapshotsRef.current = [];
    setTimelapseDiplomacySnapshots([]);
    setTimelapseEvents([]);
    setTimelapseLeaderboard(null);
    timelapseModeRef.current = false;
    labelDirtyRef.current = true;
    lastTimelapseGpuRef.current = null;
    timelapseCacheRef.current.clear();
    timelapseLeaderboardCacheRef.current.clear();
    const pending = timelapsePendingBoardSizeRef.current;
    const nextW = pending?.width ?? stateRef.current.boardWidth;
    const nextH = pending?.height ?? stateRef.current.boardHeight;
    timelapsePendingBoardSizeRef.current = null;
    reallocateForBoardSizeRef.current(nextW, nextH);
  }, [
    clearLabelFailRetryRef,
    clearScheduledLabelRecomputeRef,
    labelDirtyRef,
    labelFailRetryCountRef,
    labelGenRef,
    labelRecomputeInFlightRef,
    pendingFocusFactionRef,
    reallocateForBoardSizeRef,
    resolveTimelapseLabelWaiter,
    stateRef,
  ]);

  /** シーズンリセット・マップ再生成時にタイムラプス読込と再生状態を無条件リセットする */
  const resetTimelapseOnLifecycleReset = useCallback(() => {
    timelapsePlaybackGenRef.current++;
    timelapseSwitchGenRef.current++;
    timelapseGenRef.current++;
    switchingRef.current = false;
    setSelected(null);
    setSwitching(false);
    timelapseSwitchAbortRef.current?.abort();
    timelapseAbortRef.current?.abort();
    timelapseDownloadAbortRef.current?.abort();
    setTimelapseLoading(false);
    clearScheduledLabelRecomputeRef.current();
    clearLabelFailRetryRef.current();
    labelFailRetryCountRef.current = 0;
    resolveTimelapseLabelWaiter();
    clearSnapshotLabels(inFlightTimelapseLabelsRef.current);
    lastTimelapseFrameIdRef.current = null;
    setTimelapseFrames([]);
    setTimelapseFactions([]);
    setTimelapseAllianceHistory([]);
    timelapseAllianceHistoryRef.current = [];
    hasTimelapseDiplomacyRef.current = false;
    timelapseDiplomacySnapshotsRef.current = [];
    setTimelapseDiplomacySnapshots([]);
    setTimelapseEvents([]);
    setTimelapseLeaderboard(null);
    timelapseLeaderboardCacheRef.current.clear();
    if (timelapseModeRef.current) {
      setTimelapsePlaying(false);
      prepare.dispose();
      setTimelapseMode(false);
      timelapseModeRef.current = false;
      timelapsePendingBoardSizeRef.current = null;
      lastTimelapseGpuRef.current = null;
      labelGenRef.current++;
      timelapseCacheRef.current.clear();
    }
  }, [
    clearLabelFailRetryRef,
    clearScheduledLabelRecomputeRef,
    labelFailRetryCountRef,
    labelGenRef,
    resolveTimelapseLabelWaiter,
  ]);

  /** アンマウント時のタイムラプス関連リソース解放 */
  const cleanupTimelapseOnUnmount = useCallback(() => {
    timelapsePlaybackGenRef.current++;
    resolveTimelapseLabelWaiter();
    clearSnapshotLabels(inFlightTimelapseLabelsRef.current);
    timelapseSwitchGenRef.current++;
    timelapseGenRef.current++;
    switchingRef.current = false;
    timelapseSwitchAbortRef.current?.abort();
    timelapseAbortRef.current?.abort();
    timelapseDownloadAbortRef.current?.abort();
    timelapseDownloadAbortRef.current = null;
    timelapseCacheRef.current.clear();
    timelapseLeaderboardCacheRef.current.clear();
  }, [resolveTimelapseLabelWaiter]);

  // シークを反映した描画と同時に旧要求を失効させ、古い盤面の転送を防ぐ。
  useLayoutEffect(() => {
    // 復旧完了には実盤面が必要。入室時に取得済みの先頭コマだけは再生許可を待たず、
    // 喪失中なら復元用の参照を準備し、復元済みならここで転送する。
    const initial = timelapseFrames[timelapseIndex];
    const restoringFirst = !lastTimelapseGpuRef.current && initial &&
      timelapseCacheRef.current.has(initial.id);
    if (!timelapseMode || (!glPlaybackReady && !restoringFirst) ||
        switching || switchingRef.current || timelapseFrames.length === 0) {
      setTimelapseLoadedState(null);
      setTimelapseLoadFailed(false);
      return;
    }
    const switchGen = timelapseSwitchGenRef.current;
    const frameKey = `${timelapseFrames[timelapseIndex]?.id ?? 'none'}:${timelapseIndex}`;
    let cancelled = false;
    const startedAt = performance.now();
    setTimelapseLoading(true);
    setTimelapseLoadedState(null);
    setTimelapseLoadFailed(false);

    void (async () => {
      const ok = await showTimelapseFrameAt(timelapseFrames, timelapseIndex, switchGen);
      if (cancelled || switchingRef.current || switchGen !== timelapseSwitchGenRef.current) return;
      setTimelapseLoading(false);
      if (!ok) {
        setTimelapseLoadFailed(true);
        setTimelapsePlaying(false);
        return;
      }
      setTimelapseLoadFailed(false);
      setTimelapseLoadedState({ key: frameKey, startedAt });
    })();

    return () => {
      cancelled = true;
      timelapseGenRef.current++;
      timelapseAbortRef.current?.abort();
      resolveTimelapseLabelWaiter();
    };
  }, [timelapseMode, glPlaybackReady, switching, timelapseIndex, timelapseFrames, timelapseRetrySeq, showTimelapseFrameAt, resolveTimelapseLabelWaiter]);

  // 表示要求が先読み済みのコマを引き取った後で、先読み範囲を更新する。
  useLayoutEffect(() => {
    if (!timelapseMode || switching || !timelapsePlaying || !glPlaybackReady || !selected) {
      prefetch.reset();
      return;
    }
    prefetch.update(timelapseFrames, timelapseIndex, timelapseSpeed, selected, timelapseCacheRef.current);
  }, [prefetch, timelapseMode, switching, timelapsePlaying, glPlaybackReady, selected,
    timelapseFrames, timelapseIndex, timelapseSpeed]);

  useLayoutEffect(() => () => prefetch.reset(), [prefetch]);

  // リーダーボードを非表示→表示へ切り替えた際、現在表示中フレームの集計を遅延反映する
  useEffect(() => {
    if (!timelapseMode || !showTimelapseLeaderboard) return;
    const gpuEntry = lastTimelapseGpuRef.current;
    const frameId = lastTimelapseFrameIdRef.current;
    if (!gpuEntry || frameId === null) return;
    const idx = timelapseFrames.findIndex((f) => f.id === frameId);
    if (idx < 0) return;
    setTimelapseLeaderboard(
      resolveTimelapseLeaderboardState(
        timelapseLeaderboardCacheRef.current,
        timelapseFrames,
        idx,
        gpuEntry.gpu,
        gpuEntry.boardWidth,
        gpuEntry.boardHeight
      )
    );
  }, [timelapseMode, showTimelapseLeaderboard, timelapseFrames]);

  const invalidateTimelapsePlayback = useCallback(() => {
    timelapsePlaybackGenRef.current += 1;
    // 自動送り中の停止は確定表示に戻す。シーク時は続く移動先の指定が優先される。
    if (timelapsePlaying && timelapseDisplayedIndex !== null && timelapseIndex !== timelapseDisplayedIndex) {
      setTimelapseIndex(timelapseDisplayedIndex);
    }
  }, [timelapsePlaying, timelapseIndex, timelapseDisplayedIndex]);

  useEffect(() => {
    if (!glPlaybackReady) {
      timelapsePlaybackGenRef.current += 1;
    }
  }, [glPlaybackReady]);

  useTimelapseTimer(
    timelapseMode && !switching && timelapsePlaying && glPlaybackReady,
    timelapseSpeed,
    timelapseFrames,
    timelapseIndex,
    timelapseLoadedState,
    setTimelapsePlaying,
    setTimelapseIndex,
    timelapsePlaybackGenRef
  );

  const retryTimelapseFrame = useCallback(() => {
    retryMismatchRef.current = mismatchRef.current;
    setTimelapseRetrySeq((n) => n + 1);
  }, []);

  const cancelTimelapseDownload = useCallback(() => {
    timelapseDownloadAbortRef.current?.abort();
  }, []);

  const downloadTimelapseHtml = useCallback(
    async (initialSettings: {
      overlayMode: OverlayMode;
      showFactionNames: boolean;
      showBorders?: boolean;
      showLeaderboard?: boolean;
      showWarLines?: boolean;
    }) => {
      if (timelapseDownloadingRef.current || !selected || switching || switchingRef.current || !timelapseModeRef.current) return;
      timelapseDownloadingRef.current = true;
      setDownloadError(null);
      let receivingBundle = false;
      const reportFailure = (message: string) => {
        setDownloadError(message);
        addToast(message, 'error');
      };
      setTimelapseDownloading(true);
      setTimelapseDownloadProgress(null);

      const controller = new AbortController();
      timelapseDownloadAbortRef.current = controller;

      try {
        // 先に軽量なビューアスクリプトを取得・検証し、失敗時にバンドル送信とレート枠を消費しない
        const viewerRes = await fetch('/timelapse-viewer.iife.js?v=2', {
          cache: 'no-cache',
          signal: controller.signal,
        });
        controller.signal.throwIfAborted();
        if (!viewerRes.ok) {
          reportFailure(`ローカル再生ビューアの取得に失敗しました (HTTP ${viewerRes.status})。再試行してください。`);
          return;
        }

        const viewerContentType = viewerRes.headers.get('content-type') ?? '';
        const viewerScript = await viewerRes.text();
        controller.signal.throwIfAborted();
        const split = viewerSupportsSplitTimelapseFormat(viewerScript);
        if (
          viewerContentType.toLowerCase().includes('text/html') ||
          viewerScript.trimStart().startsWith('<') ||
          (!split && !viewerScript.includes(STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID))
        ) {
          reportFailure('ローカル再生ビューアのスクリプト形式が不正です');
          return;
        }
        // 更新混在やキャッシュ不整合で旧ビューアが返った場合は互換形式へ切り替え、開けないHTMLを保存しない
        const htmlFormat = split ? 'split' : 'legacy';

        receivingBundle = true;
        const bundleRes = await fetch(`/api/timelapse/bundle?season_id=${selected.season_id}`, {
          cache: 'no-store',
          signal: controller.signal,
        });

        controller.signal.throwIfAborted();
        if (!bundleRes.ok) {
          let errMsg = `タイムラプスの取得に失敗しました (HTTP ${bundleRes.status})`;
          try {
            const errJson = (await bundleRes.json()) as { error?: string };
            if (errJson?.error) errMsg = errJson.error;
          } catch {
            // JSON 以外はデフォルト文言を維持
          }
          controller.signal.throwIfAborted();
          reportFailure(bundleRes.status === 413
            ? '容量上限を超えたため、このシーズンはHTML保存できません。'
            : [429, 503].includes(bundleRes.status)
              ? `現在は保存できません (HTTP ${bundleRes.status})。時間をおいて再試行してください。`
              : errMsg);
          return;
        }

        const standaloneSettings: StandaloneTimelapseInitialSettings = {
          overlayMode: resolveStandaloneOverlayMode(initialSettings.overlayMode),
          showFactionNames: initialSettings.showFactionNames,
          showBorders: initialSettings.showBorders,
          showLeaderboard: initialSettings.showLeaderboard,
          showWarLines: initialSettings.showWarLines,
          gameTitle: stateRef.current.season.game_title,
        };

        let headerSeasonId: number;
        let headerFrames: TimelapseFrameMeta[];
        let blob: Blob;
        if (bundleRes.body) {
          const totalBytes = Number(bundleRes.headers.get('content-length') || 0);
          const streamed = await buildStandaloneTimelapseHtmlFromStream(
            bundleRes.body,
            viewerScript,
            standaloneSettings,
            {
              totalBytes,
              expectedSeasonId: selected.season_id,
              format: htmlFormat,
              onProgress: (progress) => {
                if (!controller.signal.aborted) setTimelapseDownloadProgress(progress);
              },
              signal: controller.signal,
            }
          );
          headerSeasonId = streamed.header.season_number ?? streamed.header.season_id;
          headerFrames = streamed.header.frames;
          blob = streamed.blob;
        } else {
          const bundleBuf = await bundleRes.arrayBuffer();
          if (controller.signal.aborted) return;
          const parsed = parseTimelapseBundle(bundleBuf, selected.season_id);
          headerSeasonId = parsed.header.season_number ?? parsed.header.season_id;
          headerFrames = parsed.header.frames;
          blob = buildStandaloneTimelapseHtml(parsed, viewerScript, standaloneSettings, {
            format: htmlFormat,
          });
        }
        if (controller.signal.aborted) return;

        const url = URL.createObjectURL(blob);
        const a = document.createElement('a');
        a.href = url;
        a.download = formatTimelapseExportFilename(headerSeasonId, headerFrames);
        a.style.display = 'none';
        document.body.appendChild(a);
        try {
          a.click();
        } finally {
          a.remove();
          window.setTimeout(() => URL.revokeObjectURL(url), 10_000);
        }
        addToast(
          'タイムラプスを保存しました（HTMLをブラウザで開くとオフラインで再生できます）',
          'success'
        );
      } catch (err) {
        if (timelapseDownloadAbortRef.current !== controller) return;
        if (controller.signal.aborted) {
          addToast('タイムラプスの保存をキャンセルしました', 'info');
          return;
        }
        const reason = err instanceof Error ? err.message : 'タイムラプスの保存に失敗しました';
        if (!receivingBundle) {
          reportFailure('ビューアを取得できませんでした。再試行してください。');
        } else if (err instanceof TypeError || err instanceof DOMException || /切断|途切れ|中断/.test(reason)) {
          reportFailure('受信が中断されました。容量内でも配信が300秒を超えると中断されます。再試行してください。');
        } else {
          reportFailure(reason);
        }
      } finally {
        if (timelapseDownloadAbortRef.current === controller) {
          timelapseDownloadAbortRef.current = null;
          timelapseDownloadingRef.current = false;
          setTimelapseDownloading(false);
          setTimelapseDownloadProgress(null);
        }
      }
    },
    [addToast, stateRef, selected, switching]
  );

  return {
    timelapseSeasonControls: {
      seasons, selectedSeasonId: selected?.season_id, switching, onSelectSeason: openTimelapse,
    },
    timelapseMode,
    timelapseFrames,
    timelapseFactions,
    timelapseAllianceHistory,
    timelapseDiplomacySnapshots,
    timelapseEvents,
    timelapseIndex,
    timelapseDisplayedIndex,
    timelapsePlaying,
    timelapseControls: useMemo(() => createTimelapseControls(
      timelapseFrames.length, timelapseDisplayedIndex, timelapsePlaying, timelapseLoadFailed,
      glPlaybackReady ? setTimelapseIndex : () => {},
      glPlaybackReady ? setTimelapsePlaying : () => {},
      glPlaybackReady ? retryTimelapseFrame : () => {},
      glPlaybackReady ? invalidateTimelapsePlayback : undefined
    ), [glPlaybackReady, timelapseFrames.length, timelapseDisplayedIndex, timelapsePlaying, timelapseLoadFailed, retryTimelapseFrame, invalidateTimelapsePlayback]),
    timelapseSpeed,
    setTimelapseSpeed,
    timelapseLoading,
    timelapseLoadFailed,
    timelapseOpenError,
    clearTimelapseOpenError,
    timelapseDownloading,
    timelapseDownloadError,
    timelapseDownloadProgress,
    timelapseLeaderboard,
    timelapseModeRef,
    timelapseCacheRef,
    lastTimelapseFrameIdRef,
    inFlightTimelapseLabelsRef,
    timelapsePendingBoardSizeRef,
    lastTimelapseGpuRef,
    resolveTimelapseLabelWaiter,
    requestTimelapseLabels,
    openTimelapse,
    closeTimelapse,
    resetTimelapseOnLifecycleReset,
    cleanupTimelapseOnUnmount,
    downloadTimelapseHtml,
    cancelTimelapseDownload,
  };
}
