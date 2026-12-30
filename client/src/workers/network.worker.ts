import {
  ACTION_RESULT_HEADER_BYTES,
  CELL_BYTES,
  CELL_DIFF_HEADER_BYTES,
  DEFAULT_BOARD_SIZE,
  encodeClientAction,
  encodeClientBatchAction,
  encodeClientBatchEnd,
  FALLBACK_PATCH_STRIDE,
  MAX_ASSIMILATION_REQUIRED_TICKS,
  MAX_LAYERS,
  MAX_LAYERS_LIMIT,
  OP_CLIENT_PING,
  OP_SERVER_ACTION_RESULT,
  OP_SERVER_CELL_DIFF,
  OP_SERVER_DEV_DIFF,
  OP_SERVER_EVENT_JSON,
  OP_SERVER_PONG,
  OP_SERVER_TICK_SYNC,
  packAllCellsToRgba8ui,
  packCellToRgba8ui,
  phaseFromCode,
  WireActionMode,
} from '../shared/protocol';
import { bumpGeography, MAX_BOARD_SIZE, sabBeginWrite, sabEndWrite, sabLoadSeq } from '../shared/sab';
import { createDevelopmentSync } from './developmentSync';

interface InitMsg {
  type: 'init';
  boardWidth: number;
  boardHeight: number;
  sabEnabled: boolean;
  rawCellsBuffer?: SharedArrayBuffer;
  gpuTexBuffer?: SharedArrayBuffer;
  devCellsBuffer?: SharedArrayBuffer;
  ctrlBuffer?: SharedArrayBuffer;
  snapshotUrl: string;
  devSnapshotUrl?: string;
  wsUrl: string;
  bufferGen?: number;
  wsGen: number;
  assimilationRequiredTicks?: number;
  maxLayers?: number;
}

interface ResizeBuffersMsg {
  type: 'resizeBuffers';
  boardWidth: number;
  boardHeight: number;
  sabEnabled: boolean;
  rawCellsBuffer?: SharedArrayBuffer;
  gpuTexBuffer?: SharedArrayBuffer;
  devCellsBuffer?: SharedArrayBuffer;
  ctrlBuffer?: SharedArrayBuffer;
  snapshotUrl: string;
  devSnapshotUrl?: string;
  bufferGen?: number;
}

interface ReconnectMsg {
  type: 'reconnect';
  wsUrl: string;
  wsGen: number;
}

interface ResumeMsg {
  type: 'resume';
}

interface RetryDevSnapshotMsg {
  type: 'retryDevSnapshot';
}

interface ActionMsg {
  type: 'sendAction';
  actionId: number;
  x: number;
  y: number;
  mode: WireActionMode;
  colorId: number;
  confirmWar: boolean;
  warTargetFactionId?: number;
  warActorFactionId?: number;
  expectedFactionId?: number;
  warMaxCostAp?: number;
  warScopeVersion?: bigint;
  targetLayers?: number | null;
  reinforceOnly?: boolean;
  reinforceFrom?: number;
  disableAllianceSupport?: boolean;
  expectedOwner?: number;
  batchId?: number;
  wsGen?: number;
  wsConnSeq?: number;
  expectedUserId?: number;
  expectedLogoutId?: string;
}

interface SyncScreenIdentityMsg {
  type: 'syncScreenIdentity';
  initialized: boolean;
  userId: number | null;
  logoutId: string | null;
}

interface BatchEndMsg {
  type: 'sendBatchEnd';
  batchId: number;
  wsGen?: number;
  wsConnSeq?: number;
}

interface SetAssimilationReqMsg {
  type: 'setAssimilationReq';
  assimilationRequiredTicks: number;
  maxLayers?: number;
}

type WorkerInbound =
  | InitMsg
  | ResizeBuffersMsg
  | ReconnectMsg
  | ResumeMsg
  | RetryDevSnapshotMsg
  | ActionMsg
  | SyncScreenIdentityMsg
  | BatchEndMsg
  | SetAssimilationReqMsg;

let boardWidth = DEFAULT_BOARD_SIZE;
let boardHeight = DEFAULT_BOARD_SIZE;
let assimilationRequiredTicks = 10;
let maxLayers = MAX_LAYERS;

function normalizeAssimilationReq(v?: number): number {
  if (typeof v !== 'number' || !Number.isFinite(v)) return 10;
  return Math.max(1, Math.min(MAX_ASSIMILATION_REQUIRED_TICKS, Math.round(v)));
}

function normalizeMaxLayers(v?: number): number {
  if (typeof v !== 'number' || !Number.isFinite(v)) return MAX_LAYERS;
  return Math.max(1, Math.min(MAX_LAYERS_LIMIT, Math.round(v)));
}
let sabEnabled = false;
let rawCells: Uint8Array<ArrayBufferLike> = new Uint8Array(0);
let gpuTex: Uint8Array<ArrayBufferLike> = new Uint8Array(0);
let devCells: Uint8Array<ArrayBufferLike> = new Uint8Array(0);
let ctrl: Int32Array | undefined;
let ws: WebSocket | null = null;
let currentWsUrl = '';
let currentSnapshotUrl = '';
let currentDevSnapshotUrl = '';
let loadedBoardGeneration: string | null = null;
let loadedPersistentGeneration: string | null = null;
let waitingForMatchingBoard = false;
let appliedSnapshotGen = 0;
const devSync = createDevelopmentSync({
  onBoardMismatch: () => {
    waitingForMatchingBoard = true;
    loadedBoardSnapshotBufferGen = null;
    enterResyncState();
    if (!isFetchingSnapshot && currentSnapshotUrl) {
      scheduleSnapshotRetry(currentSnapshotUrl, currentBufferGen, snapshotGen, wsPhysicalConnSeq, !awaitingInitialTick);
    }
  },
  getContext: () => ({
    boardWidth,
    boardHeight,
    bufferGen: currentBufferGen,
    wsConnSeq: wsPhysicalConnSeq,
    boardGeneration: loadedBoardGeneration,
    persistentGeneration: loadedPersistentGeneration,
    sabEnabled,
    devCells,
  }),
  postMessage: (msg, transfer) => {
    const tagged = { ...(msg as object), snapshotGen: appliedSnapshotGen, wsGen: currentWsGen, wsConnSeq: wsPhysicalConnSeq };
    if (transfer) {
      self.postMessage(tagged, transfer);
    } else {
      self.postMessage(tagged);
    }
  },
});
let awaitingInitialTick = false;
let wsPhysicalConnSeq = 0;
let reconnectTimer: number | null = null;
let connectTimer: number | null = null;
let snapshotRetryTimer: number | null = null;
let snapshotRetryAttempt = 0;
let initialSnapshotFallbackDeadlineAt: number | null = null;
/** スナップショットを読み込み済みのバッファ世代（バッファ再確保ごとの取得済み状態を管理） */
let loadedBoardSnapshotBufferGen: number | null = null;
const INITIAL_SNAPSHOT_FALLBACK_DELAY_MS = 3_000;

function hasLoadedBoardSnapshotForBufferGen(generation: number): boolean {
  return loadedBoardSnapshotBufferGen === generation;
}
let pingTimer: number | null = null;
let pongTimer: number | null = null;
let reconnectAttempt = 0;
let wsConnectStartedAt = 0;
let wsOpenedAt: number | null = null;
let lastServerMessageAt = 0;
let lastPingSentAt = 0;
const WS_STABLE_CONNECTION_MS = 10_000;
const WS_CONNECT_TIMEOUT_MS = 10_000;
const WS_PING_INTERVAL_MS = 20_000;
const WS_PONG_TIMEOUT_MS = 10_000;
const WS_RESUME_CONNECTING_GRACE_MS = 2_000;
const WS_RESUME_RECENT_ACTIVITY_MS = 3_000;
const WS_MIN_PING_INTERVAL_MS = 2_500;
const WS_RESUME_PONG_TIMEOUT_MS = 5_000;
const WS_STATE_CONNECTING = 0;
const WS_STATE_OPEN = 1;
const MAX_PENDING_DIFF_COUNT = 8192;
const MAX_PENDING_DIFF_BYTES = 4 * 1024 * 1024;

interface StashedSnapshot {
  url: string;
  boardWidth: number;
  boardHeight: number;
  bytes: Uint8Array;
  snapshotVersion: bigint | null;
  boardGeneration: string | null;
  persistentGeneration: string | null;
  wsConnSeq: number;
  authoritative: boolean;
  snapshotGen: number;
}

let snapshotGen = 0;
let currentBufferGen = 0;
let currentWsGen = 0;
let bufferReady = false;
let isFetchingSnapshot = false;
let resyncPending = false;
let snapshotFloorVersion: bigint | null = null;
let lastDiffVersion: bigint | null = null;
let pendingDiffsDuringSnapshot: ArrayBuffer[] = [];
let pendingDiffBytes = 0;
let pendingDiffOverflow = false;
let stashedSnapshot: StashedSnapshot | null = null;
let snapshotAbort: AbortController | null = null;
const decoder = new TextDecoder();

export interface NetworkSyncState {
  bufferReady: boolean;
  isFetchingSnapshot: boolean;
  lastDiffVersion: bigint | null;
}

export interface WsIdentity {
  userId: number | null;
  logoutId: string | null;
}

export interface WsSessionIdentity extends WsIdentity {
  connSeq: number;
}

/** ws_session_ready イベントから秘密値を含まない本人・セッション照合情報を抽出する */
export function parseWsSessionReadyIdentity(event: Record<string, unknown>): WsIdentity | null {
  const rawUserId = event.user_id;
  const rawLogoutId = event.logout_id;
  if (rawUserId === null && rawLogoutId === null) {
    return { userId: null, logoutId: null };
  }
  if (
    typeof rawUserId === 'number' &&
    Number.isSafeInteger(rawUserId) &&
    rawUserId > 0 &&
    typeof rawLogoutId === 'string' &&
    rawLogoutId.length > 0
  ) {
    return { userId: rawUserId, logoutId: rawLogoutId };
  }
  return null;
}

/** 現在の物理接続の本人・セッション情報が画面の本人・セッション情報と一致するか判定する */
export function isWsIdentityMatched(
  wsIdentity: WsSessionIdentity | null,
  screen: WsIdentity | null,
  currentConnSeq: number
): boolean {
  if (!wsIdentity || !screen) return false;
  if (wsIdentity.connSeq !== currentConnSeq) return false;
  if (screen.userId === null) {
    return wsIdentity.userId === null && wsIdentity.logoutId === null;
  }
  return (
    wsIdentity.userId === screen.userId &&
    typeof screen.logoutId === 'string' &&
    screen.logoutId.length > 0 &&
    wsIdentity.logoutId === screen.logoutId
  );
}

let wsSessionIdentity: WsSessionIdentity | null = null;
let screenIdentity: WsIdentity | null = null;

export interface BoardOperableState {
  wsOpen: boolean;
  bufferReady: boolean;
  isFetchingSnapshot: boolean;
  awaitingInitialTick: boolean;
  resyncPending: boolean;
  wsIdentityVerified: boolean;
}

/** 盤面の初回同期・再同期および本人照合が完了し操作送信が可能な状態か判定する */
export function isBoardOperable(state: BoardOperableState): boolean {
  return (
    state.wsOpen &&
    state.bufferReady &&
    !state.isFetchingSnapshot &&
    !state.awaitingInitialTick &&
    !state.resyncPending &&
    state.wsIdentityVerified
  );
}

let lastPostedBoardSynced: boolean | null = null;
let lastPostedBoardSyncedWsGen = -1;
let lastPostedBoardSyncedWsConnSeq = -1;

function syncBoardOperableStatus(): void {
  const openState =
    typeof WebSocket !== 'undefined' ? (WebSocket.OPEN ?? WS_STATE_OPEN) : WS_STATE_OPEN;
  const synced = isBoardOperable({
    wsOpen: Boolean(ws && ws.readyState === openState),
    bufferReady,
    isFetchingSnapshot,
    awaitingInitialTick,
    resyncPending,
    wsIdentityVerified: isWsIdentityMatched(wsSessionIdentity, screenIdentity, wsPhysicalConnSeq),
  });
  if (
    synced !== lastPostedBoardSynced ||
    currentWsGen !== lastPostedBoardSyncedWsGen ||
    wsPhysicalConnSeq !== lastPostedBoardSyncedWsConnSeq
  ) {
    lastPostedBoardSynced = synced;
    lastPostedBoardSyncedWsGen = currentWsGen;
    lastPostedBoardSyncedWsConnSeq = wsPhysicalConnSeq;
    self.postMessage({
      type: 'boardSyncStatus',
      synced,
      wsGen: currentWsGen,
      wsConnSeq: wsPhysicalConnSeq,
    });
  }
}

/** resync_required / 差分バージョン欠落時に再同期完了まで差分適用を抑止する状態へ遷移する */
export function beginResyncState(state: NetworkSyncState): void {
  state.bufferReady = false;
  state.lastDiffVersion = null;
}

function enterResyncState(): void {
  const next: NetworkSyncState = { bufferReady, isFetchingSnapshot, lastDiffVersion };
  beginResyncState(next);
  bufferReady = next.bufferReady;
  lastDiffVersion = next.lastDiffVersion;
  syncBoardOperableStatus();
}

/** CELL_DIFF 到着時に即時適用せずスナップショット再同期完了待ちキューへ保留すべきか判定する */
export function shouldBufferIncomingDiff(
  state: Pick<NetworkSyncState, 'bufferReady' | 'isFetchingSnapshot'>
): boolean {
  return !state.bufferReady || state.isFetchingSnapshot;
}

type FetchSnapshotResult = 'ok' | 'refetch' | 'sizeMismatch' | 'aborted' | 'error';

/** X-Snapshot-Version ヘッダを u64 BigInt としてパースする（不正時は null） */
function parseSnapshotVersion(raw: string | null): bigint | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  try {
    return BigInt(trimmed);
  } catch {
    return null;
  }
}

function applySnapshotBytesAndFlushDiffs(
  bytes: Uint8Array,
  snapshotVersion: bigint | null,
  boardGeneration: string | null,
  persistentGeneration: string | null,
  myBufGen: number,
  expectedSnapshotGen: number,
  url: string,
  myConnSeq: number,
  authoritative: boolean
): boolean {
  // 取得開始時と物理接続が切り替わっていたら旧接続の盤面応答を破棄する
  if (myConnSeq !== wsPhysicalConnSeq) {
    return false;
  }
  // 取得中に差分キューが溢れていた場合は snapshotReady を出さず、バックオフ付きで再取得する
  clearSnapshotRetryTimer();
  const overflowed = pendingDiffOverflow;
  const queued = pendingDiffsDuringSnapshot;
  pendingDiffsDuringSnapshot = [];
  pendingDiffBytes = 0;
  pendingDiffOverflow = false;
  isFetchingSnapshot = false;

  if (overflowed) {
    bufferReady = false;
    scheduleSnapshotRetry(url, myBufGen, expectedSnapshotGen, myConnSeq, authoritative);
    return false;
  }

  sabBeginWrite(ctrl);
  try {
    rawCells.set(bytes);
    bumpGeography(ctrl, true);
    packAllCellsToRgba8ui(
      rawCells,
      gpuTex,
      boardWidth,
      assimilationRequiredTicks,
      maxLayers,
      boardHeight
    );
  } finally {
    sabEndWrite(ctrl);
  }

  appliedSnapshotGen = expectedSnapshotGen;
  const snapshotBoardVersion =
    snapshotVersion !== null ? Number(snapshotVersion) : undefined;
  const hasQueuedDiffs = queued.length > 0;
  const reconcileDeferred = !authoritative || hasQueuedDiffs;
  if (sabEnabled) {
    self.postMessage({
      type: 'snapshotReady',
      boardGeneration,
      boardWidth,
      boardHeight,
      bufferGen: myBufGen,
      boardVersion: snapshotBoardVersion,
      wsConnSeq: myConnSeq,
      authoritative,
      reconcileDeferred,
      snapshotGen: expectedSnapshotGen,
    });
  } else {
    // fetch または退避から引き取った専有バッファだけを転送し、差分適用用の rawCells は保持する。
    const rawTransfer = bytes.buffer instanceof ArrayBuffer && bytes.buffer !== rawCells.buffer &&
      bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
      ? bytes.buffer : rawCells.slice().buffer;
    const gpuCopy = gpuTex.slice();
    self.postMessage(
      {
        type: 'snapshotReady',
        boardGeneration,
        boardWidth,
        boardHeight,
        bufferGen: myBufGen,
        boardVersion: snapshotBoardVersion,
        wsConnSeq: myConnSeq,
        authoritative,
        reconcileDeferred,
        snapshotGen: expectedSnapshotGen,
        rawBytes: rawTransfer,
        gpuBytes: gpuCopy.buffer,
        assimilationRequiredTicks,
        maxLayers,
      },
      [rawTransfer, gpuCopy.buffer]
    );
  }

  // 新世代では開発度の版・保留差分・進行中の HTTP を引き継がない。
  if (loadedBoardGeneration !== boardGeneration || loadedPersistentGeneration !== persistentGeneration) {
    devSync.reset();
  }
  loadedPersistentGeneration = persistentGeneration;
  loadedBoardGeneration = boardGeneration;
  waitingForMatchingBoard = false;
  snapshotFloorVersion = snapshotVersion;
  lastDiffVersion = null;
  bufferReady = true;
  loadedBoardSnapshotBufferGen = myBufGen;
  initialSnapshotFallbackDeadlineAt = null;

  snapshotRetryAttempt = 0;
  let abortedQueuedReplay = false;
  if (hasQueuedDiffs) {
    for (const frame of queued) {
      if (
        myBufGen !== currentBufferGen ||
        myConnSeq !== wsPhysicalConnSeq ||
        isFetchingSnapshot ||
        !bufferReady
      ) {
        abortedQueuedReplay = true;
        break;
      }
      if (snapshotVersion !== null && frame.byteLength >= CELL_DIFF_HEADER_BYTES) {
        const diffVersion = new DataView(frame).getBigUint64(1, true);
        if (diffVersion <= snapshotVersion) continue;
      }
      handleBinaryMessage(frame, currentWsGen, myConnSeq);
    }
  }
  if (
    authoritative &&
    hasQueuedDiffs &&
    !abortedQueuedReplay &&
    myBufGen === currentBufferGen &&
    myConnSeq === wsPhysicalConnSeq &&
    !isFetchingSnapshot &&
    !resyncPending &&
    bufferReady
  ) {
    const finalBoardVersion =
      lastDiffVersion !== null ? Number(lastDiffVersion) : snapshotBoardVersion;
    self.postMessage({
      type: 'snapshotReconcileReady',
      bufferGen: myBufGen,
      boardVersion: finalBoardVersion,
      wsConnSeq: myConnSeq,
      snapshotGen: expectedSnapshotGen,
    });
  }
  syncBoardOperableStatus();
  return true;
}

async function fetchSnapshot(url: string, authoritative: boolean): Promise<FetchSnapshotResult> {
  const gen = ++snapshotGen;
  const myBufGen = currentBufferGen;
  const myConnSeq = wsPhysicalConnSeq;
  const isAuthoritative = authoritative && !awaitingInitialTick;
  isFetchingSnapshot = true;
  resyncPending = false;
  stashedSnapshot = null;
  syncBoardOperableStatus();
  // リクエスト開始前に蓄積されていた古い差分やオーバーフロー状態を破棄する
  pendingDiffsDuringSnapshot = [];
  pendingDiffBytes = 0;
  pendingDiffOverflow = false;

  if (snapshotAbort) {
    snapshotAbort.abort();
  }
  const controller = new AbortController();
  snapshotAbort = controller;
  let timedOut = false;
  const timeoutId = self.setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, 30_000);

  try {
    const res = await fetch(url, {
      cache: 'no-store',
      signal: controller.signal,
      headers: { 'X-Snapshot-Allow-Stale': '1' },
    });
    if (gen !== snapshotGen || myBufGen !== currentBufferGen || (isAuthoritative && myConnSeq !== wsPhysicalConnSeq)) {
      return 'aborted';
    }
    if (!res.ok) {
      self.postMessage({ type: 'error', message: `盤面取得失敗: HTTP ${res.status}` });
      return 'error';
    }
    const boardGeneration = res.headers.get('x-board-generation');
    const persistentGeneration = res.headers.get('x-board-persistent-generation');
    const snapshotVersion = parseSnapshotVersion(res.headers.get('x-snapshot-version'));
    const parseHeaderDim = (raw: string | null): number | null => {
      const parsed = Number(raw);
      if (!Number.isInteger(parsed) || parsed < 16 || parsed > MAX_BOARD_SIZE) {
        return null;
      }
      return parsed;
    };
    const rawHeaderWidth = res.headers.get('x-board-width');
    const rawHeaderHeight = res.headers.get('x-board-height');
    const headerWidth = parseHeaderDim(rawHeaderWidth);
    const headerHeight = parseHeaderDim(rawHeaderHeight);
    if (headerWidth === null || headerHeight === null) {
      self.postMessage({
        type: 'error',
        message: `盤面ヘッダサイズ異常: ${rawHeaderWidth}x${rawHeaderHeight}`,
      });
      return 'error';
    }

    const buf = await res.arrayBuffer();
    if (gen !== snapshotGen || myBufGen !== currentBufferGen || (isAuthoritative && myConnSeq !== wsPhysicalConnSeq)) {
      return 'aborted';
    }
    // 取得中に再同期が必要になった盤面は確定せず、通知をまとめて次の取得に引き継ぐ。
    if (resyncPending) return 'refetch';
    const bytes = new Uint8Array(buf);
    if (headerWidth * headerHeight * CELL_BYTES !== bytes.byteLength) {
      self.postMessage({
        type: 'error',
        message: `盤面データサイズ異常: ${bytes.byteLength}`,
      });
      return 'error';
    }

    if (headerWidth !== boardWidth || headerHeight !== boardHeight) {
      // バッファサイズがサーバーの実盤面サイズと異なるため、取得済みデータを一時退避して再確保後の二重取得を避ける
      clearSnapshotRetryTimer();
      bufferReady = false;
      isFetchingSnapshot = false;
      snapshotFloorVersion = null;
      lastDiffVersion = null;
      stashedSnapshot = {
        url,
        boardWidth: headerWidth,
        boardHeight: headerHeight,
        bytes,
        snapshotVersion,
        boardGeneration,
        persistentGeneration,
        wsConnSeq: wsPhysicalConnSeq,
        authoritative: isAuthoritative,
        snapshotGen: gen,
      };
      self.postMessage({
        type: 'sizeMismatch',
        boardWidth: headerWidth,
        boardHeight: headerHeight,
      });
      return 'sizeMismatch';
    }

    const applied = applySnapshotBytesAndFlushDiffs(
      bytes,
      snapshotVersion,
      boardGeneration,
      persistentGeneration,
      myBufGen,
      gen,
      url,
      wsPhysicalConnSeq,
      isAuthoritative
    );
    // 開発度スナップショットを版管理・差分保留付きで並行取得（devSnapshotUrl 明示時のみ）
    if (applied && gen === snapshotGen && currentDevSnapshotUrl) {
      devSync.fetchSnapshot(currentDevSnapshotUrl, myBufGen, wsPhysicalConnSeq, false, isAuthoritative);
    }
    return 'ok';
  } catch (err) {
    if (
      !timedOut &&
      (controller.signal.aborted || gen !== snapshotGen || (isAuthoritative && myConnSeq !== wsPhysicalConnSeq))
    ) {
      return 'aborted';
    }
    const message = timedOut
      ? '盤面取得がタイムアウトしました（30秒）'
      : `盤面取得エラー: ${String(err)}`;
    self.postMessage({ type: 'error', message });
    return 'error';
  } finally {
    self.clearTimeout(timeoutId);
    if (gen === snapshotGen) {
      isFetchingSnapshot = false;
    }
    if (snapshotAbort === controller) {
      snapshotAbort = null;
    }
    syncBoardOperableStatus();
  }
}

function waitForInitialSnapshot(
  url: string,
  generation: number
): void {
  clearSnapshotRetryTimer();
  if (!awaitingInitialTick || hasLoadedBoardSnapshotForBufferGen(generation)) {
    return;
  }
  const now = Date.now();
  if (initialSnapshotFallbackDeadlineAt === null) {
    initialSnapshotFallbackDeadlineAt = now + INITIAL_SNAPSHOT_FALLBACK_DELAY_MS;
  }
  const delay = Math.max(0, initialSnapshotFallbackDeadlineAt - now);
  snapshotRetryTimer = setTimeout(() => {
    snapshotRetryTimer = null;
    if (
      generation !== currentBufferGen ||
      isFetchingSnapshot ||
      !awaitingInitialTick ||
      hasLoadedBoardSnapshotForBufferGen(generation)
    ) {
      return;
    }
    fetchSnapshotWithRetry(url, generation, false);
  }, delay) as unknown as number;
}

function clearSnapshotRetryTimer(): void {
  if (snapshotRetryTimer !== null) {
    clearTimeout(snapshotRetryTimer);
    snapshotRetryTimer = null;
  }
}

function fetchSnapshotWithRetry(
  url: string,
  expectedBufGen: number,
  authoritative = true,
  expectedConnSeq: number = wsPhysicalConnSeq
): void {
  if (expectedBufGen !== currentBufferGen || (authoritative && expectedConnSeq !== wsPhysicalConnSeq)) return;
  const startedGen = snapshotGen + 1;
  void fetchSnapshot(url, authoritative).then((result) => {
    // 進行中の fetchSnapshot が後続の再同期・接続切替に置き換わっていた場合は古いエラーリトライを無視する
    if (
      expectedBufGen !== currentBufferGen ||
      startedGen !== snapshotGen ||
      (authoritative && expectedConnSeq !== wsPhysicalConnSeq)
    ) {
      return;
    }
    // 取得失敗時は古い盤面に差分を適用せず、次のスナップショットで同期する。
    if (result === 'refetch') {
      fetchSnapshotWithRetry(url, expectedBufGen, authoritative, expectedConnSeq);
    } else if (result === 'error') {
      scheduleSnapshotRetry(url, expectedBufGen, startedGen, expectedConnSeq, authoritative);
    }
  });
}

function scheduleSnapshotRetry(
  url: string,
  expectedBufGen: number,
  expectedSnapshotGen = snapshotGen,
  expectedConnSeq: number = wsPhysicalConnSeq,
  authoritative = true
): void {
  clearSnapshotRetryTimer();
  // 1s 〜 15s の指数バックオフ + Equal Jitter でスタンピードを防止する
  const baseDelay = Math.min(15000, 1000 * Math.pow(2, snapshotRetryAttempt));
  const delay = Math.round(baseDelay * (0.5 + Math.random() * 0.5));
  snapshotRetryAttempt++;
  snapshotRetryTimer = setTimeout(() => {
    snapshotRetryTimer = null;
    if (
      expectedBufGen !== currentBufferGen ||
      expectedSnapshotGen !== snapshotGen ||
      (authoritative && expectedConnSeq !== wsPhysicalConnSeq)
    ) {
      return;
    }
    fetchSnapshotWithRetry(url, expectedBufGen, authoritative, expectedConnSeq);
  }, delay) as unknown as number;
}

function clearConnectTimer(): void {
  if (connectTimer !== null) {
    clearTimeout(connectTimer);
    connectTimer = null;
  }
}

function clearWsTimers(): void {
  if (reconnectTimer !== null) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
  clearConnectTimer();
  if (pingTimer !== null) {
    clearInterval(pingTimer);
    pingTimer = null;
  }
  if (pongTimer !== null) {
    clearTimeout(pongTimer);
    pongTimer = null;
  }
}

function teardownSocketAndScheduleReconnect(
  socket: WebSocket,
  wsGen: number,
  resetBackoff: boolean
): void {
  if (socket !== ws || wsGen !== currentWsGen) return;
  socket.onopen = null;
  socket.onmessage = null;
  socket.onerror = null;
  socket.onclose = null;
  ws = null;
  invalidateSocketSync();
  clearWsTimers();
  try {
    socket.close();
  } catch {
    // 無視
  }
  self.postMessage({ type: 'wsStatus', connected: false, wsGen, wsConnSeq: wsPhysicalConnSeq });
  syncBoardOperableStatus();
  if (resetBackoff) {
    reconnectAttempt = 0;
  }
  scheduleReconnect();
}

function sendWsPing(
  socket: WebSocket,
  wsGen: number,
  pongTimeoutMs: number,
  resetBackoffOnTimeout: boolean
): void {
  if (socket !== ws || wsGen !== currentWsGen) return;
  const openState = WebSocket.OPEN ?? WS_STATE_OPEN;
  if (socket.readyState !== openState) {
    teardownSocketAndScheduleReconnect(socket, wsGen, resetBackoffOnTimeout);
    return;
  }
  // PONG 待機中の二重送信・タイマー上書き、およびサーバー側 2 秒 PING スロットリング衝突を防ぐ
  if (pongTimer !== null || Date.now() - lastPingSentAt < WS_MIN_PING_INTERVAL_MS) {
    return;
  }
  try {
    socket.send(new Uint8Array([OP_CLIENT_PING]));
    lastPingSentAt = Date.now();
    pongTimer = setTimeout(() => {
      pongTimer = null;
      teardownSocketAndScheduleReconnect(socket, wsGen, resetBackoffOnTimeout);
    }, pongTimeoutMs) as unknown as number;
  } catch {
    teardownSocketAndScheduleReconnect(socket, wsGen, resetBackoffOnTimeout);
  }
}

function scheduleReconnect(): void {
  if (reconnectTimer !== null || !currentWsUrl) return;
  // 接続直後の切断が続く間は試行回数を維持する。
  if (wsOpenedAt !== null && Date.now() - wsOpenedAt >= WS_STABLE_CONNECTION_MS) {
    reconnectAttempt = 0;
  }
  // 1.5s 〜 30s の指数バックオフ + Equal Jitter
  const baseDelay = Math.min(30000, 1500 * Math.pow(2, reconnectAttempt));
  const delay = Math.round(baseDelay * (0.5 + Math.random() * 0.5));
  reconnectAttempt++;
  const expectedWsGen = currentWsGen;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    if (currentWsUrl && expectedWsGen === currentWsGen) {
      connectWs(currentWsUrl, expectedWsGen);
    }
  }, delay) as unknown as number;
}

function invalidateSocketSync(force = false): void {
  // 初回Tick前の閲覧用HTTPはバッファ世代に属する。自動再接続では中断しない。
  if (!force && awaitingInitialTick) {
    wsSessionIdentity = null;
    return;
  }
  awaitingInitialTick = true;
  wsSessionIdentity = null;
  // 切断・接続切り替え時は旧接続に紐づくスナップショット取得・退避・再試行・未適用差分を即座に失効させる
  stashedSnapshot = null;
  snapshotGen++;
  if (snapshotAbort) {
    snapshotAbort.abort();
    snapshotAbort = null;
  }
  clearSnapshotRetryTimer();
  isFetchingSnapshot = false;
  resyncPending = false;
  bufferReady = false;
  pendingDiffsDuringSnapshot = [];
  pendingDiffBytes = 0;
  pendingDiffOverflow = false;
  snapshotFloorVersion = null;
  lastDiffVersion = null;
  // サーバー再起動で開発度版が 0 から再開しても追従できるよう旧接続の開発度同期を失効させる
  devSync.reset();
  if (currentSnapshotUrl) waitForInitialSnapshot(currentSnapshotUrl, currentBufferGen);
}

function connectWs(url: string, wsGen: number = currentWsGen, force = false): void {
  const connSeq = ++wsPhysicalConnSeq;
  currentWsUrl = url;
  invalidateSocketSync(force);
  clearWsTimers();

  if (ws) {
    const oldWs = ws;
    oldWs.onopen = null;
    oldWs.onmessage = null;
    oldWs.onerror = null;
    oldWs.onclose = null;
    ws = null;
    try {
      oldWs.close();
    } catch {
      // 既に閉じている場合の例外は無視
    }
  }
  // 既存ソケットの状態や世代切替に関わらず、新ソケットの接続確立前は必ず未接続状態を通知する
  self.postMessage({ type: 'wsStatus', connected: false, wsGen, wsConnSeq: connSeq });
  syncBoardOperableStatus();
  wsOpenedAt = null;
  wsConnectStartedAt = Date.now();
  let socket: WebSocket;
  try {
    socket = new WebSocket(url);
  } catch {
    scheduleReconnect();
    return;
  }
  socket.binaryType = 'arraybuffer';
  ws = socket;

  // モバイル環境等で CONNECTING のままハングするソケットを検出し自動再接続する
  connectTimer = setTimeout(() => {
    connectTimer = null;
    teardownSocketAndScheduleReconnect(socket, wsGen, false);
  }, WS_CONNECT_TIMEOUT_MS) as unknown as number;

  socket.onopen = () => {
    if (socket !== ws || wsGen !== currentWsGen) return;
    clearConnectTimer();
    wsOpenedAt = Date.now();
    lastServerMessageAt = wsOpenedAt;
    self.postMessage({ type: 'wsStatus', connected: true, wsGen, wsConnSeq: connSeq });
    syncBoardOperableStatus();
    pingTimer = setInterval(() => {
      sendWsPing(socket, wsGen, WS_PONG_TIMEOUT_MS, false);
    }, WS_PING_INTERVAL_MS) as unknown as number;
  };

  socket.onmessage = (ev: MessageEvent) => {
    if (socket !== ws || wsGen !== currentWsGen) return;
    lastServerMessageAt = Date.now();
    if (!(ev.data instanceof ArrayBuffer)) return;
    handleBinaryMessage(ev.data, wsGen, connSeq);
  };

  socket.onclose = () => {
    if (socket !== ws || wsGen !== currentWsGen) return;
    ws = null;
    invalidateSocketSync();
    self.postMessage({ type: 'wsStatus', connected: false, wsGen, wsConnSeq: connSeq });
    syncBoardOperableStatus();
    clearWsTimers();
    scheduleReconnect();
  };

  socket.onerror = () => {
    if (socket !== ws || wsGen !== currentWsGen) return;
    try {
      socket.close();
    } catch {
      // 無視
    }
  };
}

function handleResume(): void {
  if (!currentWsUrl) return;
  const now = Date.now();
  const connectingState = WebSocket.CONNECTING ?? WS_STATE_CONNECTING;
  const openState = WebSocket.OPEN ?? WS_STATE_OPEN;

  if (
    ws &&
    ws.readyState === connectingState &&
    now - wsConnectStartedAt < WS_RESUME_CONNECTING_GRACE_MS
  ) {
    return;
  }

  if (!ws || ws.readyState !== openState) {
    reconnectAttempt = 0;
    connectWs(currentWsUrl, currentWsGen);
    return;
  }

  // OPEN 状態のときは直近受信がなければ疎通確認する（PONG待機・サーバー側 2 秒 PING スロットリングは sendWsPing 側で抑止）
  if (now - lastServerMessageAt < WS_RESUME_RECENT_ACTIVITY_MS) {
    return;
  }
  sendWsPing(ws, currentWsGen, WS_RESUME_PONG_TIMEOUT_MS, true);
}

function handleBinaryMessage(
  buf: ArrayBuffer,
  wsGen: number = currentWsGen,
  connSeq: number = wsPhysicalConnSeq
): void {
  const bytes = new Uint8Array(buf);
  if (bytes.length === 0) return;
  const view = new DataView(buf);
  const op = bytes[0];

  switch (op) {
    case OP_SERVER_DEV_DIFF: {
      if (wsGen !== currentWsGen || connSeq !== wsPhysicalConnSeq) return;
      if (!waitingForMatchingBoard) devSync.handleDiff(bytes);
      return;
    }
    case OP_SERVER_CELL_DIFF: {
      if (shouldBufferIncomingDiff({ bufferReady, isFetchingSnapshot })) {
        // スナップショット取得中または未反映の間に届いた差分は保留し、完了後にバージョン検証して適用する
        if (!pendingDiffOverflow) {
          if (
            pendingDiffsDuringSnapshot.length < MAX_PENDING_DIFF_COUNT &&
            pendingDiffBytes + buf.byteLength <= MAX_PENDING_DIFF_BYTES
          ) {
            pendingDiffsDuringSnapshot.push(buf);
            pendingDiffBytes += buf.byteLength;
          } else {
            pendingDiffOverflow = true;
          }
        }
        return;
      }
      if (bytes.length < CELL_DIFF_HEADER_BYTES) return;
      const boardVersion = view.getBigUint64(1, true);
      const count = view.getUint32(9, true);
      if (bytes.length < CELL_DIFF_HEADER_BYTES + count * 12) return;
      if (
        (snapshotFloorVersion !== null && boardVersion <= snapshotFloorVersion) ||
        (lastDiffVersion !== null && boardVersion < lastDiffVersion)
      ) {
        // スナップショット以前、または適用済み最新差分より古いバージョンのみ破棄する（同一バージョンの後続チャンクは許可）
        return;
      }
      const baseVer = lastDiffVersion ?? snapshotFloorVersion;
      if (baseVer !== null && boardVersion > baseVer + 1n) {
        // 差分バージョンの欠落（ギャップ）を検知したため適用せずスナップショットを再同期する
        enterResyncState();
        clearSnapshotRetryTimer();
        if (currentSnapshotUrl) {
          fetchSnapshotWithRetry(currentSnapshotUrl, currentBufferGen);
        }
        return;
      }

      let minX = boardWidth;
      let minY = boardHeight;
      let maxX = -1;
      let maxY = -1;
      let appliedCount = 0;
      const DIRTY_TILE_SHIFT = 5;
      const dirtyTileRects = new Map<
        number,
        { minX: number; minY: number; maxX: number; maxY: number; numeric: number }
      >();
      const gpuTiles = new Map<number, { minX: number; minY: number; maxX: number; maxY: number }>();
      let hasTerritoryLogChange = false;
      let hasFactionChange = false;
      let hasTerrainChange = false;
      let hasMinimapChange = false;
      const MAX_TRACKED_CHANGED_FACTIONS = 32;
      const changedFactionSet = new Set<number>();
      let changedFactionsOverflow = false;
      const coreQuotaFactionSet = new Set<number>();
      let coreQuotaFactionsOverflow = false;
      const encirclementInvalidatedCells: number[] = [];
      let encirclementInvalidatedOverflow = false;
      const trackChangedFaction = (fid: number) => {
        if (fid <= 0 || changedFactionsOverflow) return;
        changedFactionSet.add(fid);
        if (changedFactionSet.size > MAX_TRACKED_CHANGED_FACTIONS) {
          changedFactionsOverflow = true;
        }
      };
      const trackCoreQuotaFaction = (fid: number) => {
        if (fid <= 0 || coreQuotaFactionsOverflow) return;
        coreQuotaFactionSet.add(fid);
        if (coreQuotaFactionSet.size > MAX_TRACKED_CHANGED_FACTIONS) {
          coreQuotaFactionsOverflow = true;
        }
      };

      // 上書き前に差分だけを採取。巨大な更新でも転送量を制限する。
      const changes: import('../shared/visualChange').VisualChange[] = [];
      let transfers = 0;
      const MAX_SAB_DIRTY_COORDS = 4096; // Tick の 4000 マス分割を収め、最大 48 KiB
      const dirtyCells =
        sabEnabled && count > 0 && count <= MAX_SAB_DIRTY_COORDS
          ? new ArrayBuffer(count * 12)
          : null;
      const dirtyCellsView = dirtyCells ? new DataView(dirtyCells) : null;
      const dirtyCellsU8 = dirtyCells ? new Uint8Array(dirtyCells) : null;
      const patchBuf = !sabEnabled ? new ArrayBuffer(count * FALLBACK_PATCH_STRIDE) : null;
      const patchView = patchBuf ? new DataView(patchBuf) : null;
      const patchU8 = patchBuf ? new Uint8Array(patchBuf) : null;

      // 適用前の8バイトを照合できた連続差分だけ。種別不明・欠落時は通常通り更新する。
      let recolorOnly = baseVer !== null && count > 0 &&
        bytes.length === CELL_DIFF_HEADER_BYTES + count * 12;
      // 通常塗りは選択外の色・層に依存しない。旧中核の所属・TTL など他の全バイトは比較する。
      let colorLayersOnly = recolorOnly;
      let geographyChanged = false;
      sabBeginWrite(ctrl);
      try {
        let offset = CELL_DIFF_HEADER_BYTES;
        for (let i = 0; i < count; i++) {
          const cellOffset = offset;
          offset += 12;
          const x = view.getUint16(cellOffset, true);
          const y = view.getUint16(cellOffset + 2, true);
          if (x >= boardWidth || y >= boardHeight) {
            continue;
          }
          const cellIdx = y * boardWidth + x;
          const rawOff = cellIdx * CELL_BYTES;

          // 勢力名ラベル再計算が不要な色変更・重ね塗り・同化更新をスキップできるよう、地形/所有勢力の変化を検出する
          if (colorLayersOnly) {
            for (let j = 0; j < CELL_BYTES; j++) {
              if (j !== 1 && j !== 2 && rawCells[rawOff + j] !== bytes[cellOffset + 4 + j]) {
                colorLayersOnly = false;
                break;
              }
            }
            recolorOnly = recolorOnly && colorLayersOnly &&
              rawCells[rawOff + 1] !== bytes[cellOffset + 5] && rawCells[rawOff + 2] === bytes[cellOffset + 6];
          }
          const oldLand = rawCells[rawOff] & 1;
          const newLand = bytes[cellOffset + 4] & 1;
          const oldFid = rawCells[rawOff + 4] | (rawCells[rawOff + 5] << 8);
          const newFacLo = bytes[cellOffset + 4 + 4];
          const newFacHi = bytes[cellOffset + 4 + 5];
          const newFid = newFacLo | (newFacHi << 8);
          const oldCore = rawCells[rawOff + 3] & 1;
          const newFlagsCore = bytes[cellOffset + 4 + 3] & 1;
          if (oldFid !== newFid && newFid) transfers++;
          if (changes.length < 96 && oldLand && newLand) {
            const layers = bytes[cellOffset + 6] - rawCells[rawOff + 2];
            const kind =
              newFid !== oldFid
                ? !newFid
                  ? 'loss'
                  : oldFid
                    ? 'capture'
                    : 'claim'
                : layers < 0
                  ? 'damage'
                  : layers > 0
                    ? 'guard'
                    : null;
            if (kind)
              changes.push({
                x,
                y,
                kind,
                oldFid,
                newFid,
                oldColor: rawCells[rawOff + 1],
                color: bytes[cellOffset + 5],
              });
            if (newFlagsCore && (!oldCore || oldFid !== newFid))
              changes.push({ x, y, kind: 'core' });
          }
          const ownershipChanged = oldLand !== newLand || oldFid !== newFid;
          // 生セル用タイルに数値表示の変更種別を集約。表示切替通知の到着順に依存しない。
          const numeric = ownershipChanged ? 3 : rawCells[rawOff + 2] !== bytes[cellOffset + 6] ? 1 : 0;
          if (oldLand !== newLand || oldFid !== newFid || rawCells[rawOff + 1] !== bytes[cellOffset + 5]) {
            hasMinimapChange = true;
          }
          if (oldLand !== newLand) hasTerrainChange = true;
          if (!hasFactionChange && (oldLand !== newLand || oldFid !== newFid)) {
            hasFactionChange = true;
          }
          if (oldLand !== newLand || oldFid !== newFid || oldCore !== newFlagsCore) {
            geographyChanged = true;
            trackChangedFaction(oldFid);
            trackChangedFaction(newFid);
          }
          // 初期中核枠は中核の新規獲得・復活・連鎖昇格でのみ消費されるため、非中核喪失と区別する
          if (
            newLand === 1 &&
            newFid > 0 &&
            newFlagsCore === 1 &&
            (oldLand !== newLand || oldFid !== newFid || oldCore !== 1)
          ) {
            trackCoreQuotaFaction(newFid);
          }
          if (oldLand !== newLand || oldFid !== newFid || (!oldCore && newFlagsCore)) {
            if (!encirclementInvalidatedOverflow) {
              if (encirclementInvalidatedCells.length < 1024) {
                encirclementInvalidatedCells.push(cellIdx);
              } else {
                encirclementInvalidatedOverflow = true;
                encirclementInvalidatedCells.length = 0;
              }
            }
          }

          // 色変更(Recolor)のみの差分で不要な行動ログ再取得が走らないよう、勢力・層数・中核の変化を検出する
          if (!hasTerritoryLogChange) {
            const newLayers = bytes[cellOffset + 4 + 2];
            if (
              rawCells[rawOff + 2] !== newLayers ||
              oldCore !== newFlagsCore ||
              oldFid !== newFid
            ) {
              hasTerritoryLogChange = true;
            }
          }

          for (let b = 0; b < CELL_BYTES; b++) {
            rawCells[rawOff + b] = bytes[cellOffset + 4 + b];
          }
          const t = cellIdx * 4;
          const r = gpuTex[t], g = gpuTex[t + 1], b = gpuTex[t + 2], a = gpuTex[t + 3];
          packCellToRgba8ui(rawCells, cellIdx, gpuTex, assimilationRequiredTicks, maxLayers);

          if (x < minX) minX = x;
          if (y < minY) minY = y;
          if (x > maxX) maxX = x;
          if (y > maxY) maxY = y;
          const tileKey = ((y >> DIRTY_TILE_SHIFT) << 16) | (x >> DIRTY_TILE_SHIFT);
          // 生セル差分（期限、マス詳細、補給等）と表示テクセルの更新範囲を分離する。
          if (r !== gpuTex[t] || g !== gpuTex[t + 1] || b !== gpuTex[t + 2] || a !== gpuTex[t + 3]) {
            const rect = gpuTiles.get(tileKey);
            if (rect) {
              rect.minX = Math.min(rect.minX, x);
              rect.maxX = Math.max(rect.maxX, x);
              rect.minY = Math.min(rect.minY, y);
              rect.maxY = Math.max(rect.maxY, y);
            } else gpuTiles.set(tileKey, { minX: x, minY: y, maxX: x, maxY: y });
          }
          const tileRect = dirtyTileRects.get(tileKey);
          if (tileRect) {
            tileRect.numeric |= numeric;
            if (x < tileRect.minX) tileRect.minX = x;
            if (y < tileRect.minY) tileRect.minY = y;
            if (x > tileRect.maxX) tileRect.maxX = x;
            if (y > tileRect.maxY) tileRect.maxY = y;
          } else {
            dirtyTileRects.set(tileKey, { minX: x, minY: y, maxX: x, maxY: y, numeric });
          }

          if (dirtyCellsView && dirtyCellsU8) {
            const dOff = appliedCount * 12;
            dirtyCellsView.setUint16(dOff, x, true);
            dirtyCellsView.setUint16(dOff + 2, y, true);
            for (let b = 0; b < CELL_BYTES; b++) {
              dirtyCellsU8[dOff + 4 + b] = rawCells[rawOff + b];
            }
          }

          if (patchView && patchU8) {
            const pOff = appliedCount * FALLBACK_PATCH_STRIDE;
            patchView.setUint16(pOff, x, true);
            patchView.setUint16(pOff + 2, y, true);
            for (let b = 0; b < CELL_BYTES; b++) {
              patchU8[pOff + 4 + b] = rawCells[rawOff + b];
            }
            for (let b = 0; b < 4; b++) {
              patchU8[pOff + 12 + b] = gpuTex[cellIdx * 4 + b];
            }
          }
          appliedCount++;
        }
      } finally {
        if (geographyChanged) bumpGeography(ctrl, hasTerrainChange);
        sabEndWrite(ctrl);
      }

      const writtenSeq = sabEnabled ? sabLoadSeq(ctrl) : undefined;
      lastDiffVersion = boardVersion;

      if (appliedCount > 0 && maxX >= minX && maxY >= minY) {
        const changedFactionIds = changedFactionsOverflow
          ? null
          : Array.from(changedFactionSet);
        const coreQuotaFactionIds = coreQuotaFactionsOverflow
          ? null
          : Array.from(coreQuotaFactionSet);
        const splitDirtyRects =
          dirtyTileRects.size > 1
            ? Array.from(dirtyTileRects.values())
            : undefined;
        const numeric = splitDirtyRects ? 0 : dirtyTileRects.values().next().value?.numeric ?? 0;
        const msgBoardVersion = Number(boardVersion);
        if (sabEnabled) {
          if (dirtyCells) {
            const cellsBuf =
              appliedCount === count
                ? dirtyCells
                : dirtyCells.slice(0, appliedCount * 12);
            self.postMessage(
              {
                type: 'dirtyRect',
                boardWidth,
                boardHeight,
                bufferGen: currentBufferGen,
                boardVersion: msgBoardVersion,
                minX,
                minY,
                maxX,
                maxY,
                gpuDirtyRects: Array.from(gpuTiles.values()),
                ...(splitDirtyRects ? { dirtyRects: splitDirtyRects } : {}),
                hasTerritoryLogChange,
                hasFactionChange, hasTerrainChange, hasMinimapChange, numeric, changes, transfers,
              geographyChanged: geographyChanged || baseVer === null || appliedCount !== count ||
                bytes.length !== CELL_DIFF_HEADER_BYTES + count * 12,
              recolorOnly: recolorOnly && appliedCount === count,
                colorLayersOnly: colorLayersOnly && appliedCount === count,
                changedFactionIds,
                coreQuotaFactionIds,
                encirclementInvalidatedCells,
                encirclementInvalidatedOverflow,
                dirtyCells: cellsBuf,
                writtenSeq,
              },
              [cellsBuf]
            );
          } else {
            self.postMessage({
              type: 'dirtyRect',
              boardWidth,
              boardHeight,
              bufferGen: currentBufferGen,
              boardVersion: msgBoardVersion,
              minX,
              minY,
              maxX,
              maxY,
              gpuDirtyRects: Array.from(gpuTiles.values()),
              ...(splitDirtyRects ? { dirtyRects: splitDirtyRects } : {}),
              hasTerritoryLogChange,
              hasFactionChange, hasTerrainChange, hasMinimapChange, numeric, changes, transfers,
              geographyChanged: geographyChanged || baseVer === null || appliedCount !== count ||
                bytes.length !== CELL_DIFF_HEADER_BYTES + count * 12,
              recolorOnly: recolorOnly && appliedCount === count,
              colorLayersOnly: colorLayersOnly && appliedCount === count,
              changedFactionIds,
              coreQuotaFactionIds,
              writtenSeq,
              encirclementInvalidatedCells,
              encirclementInvalidatedOverflow: true,
            });
          }
        } else if (patchBuf) {
          const transferBuf =
            appliedCount === count
              ? patchBuf
              : patchBuf.slice(0, appliedCount * FALLBACK_PATCH_STRIDE);
          self.postMessage(
            {
              type: 'dirtyRectFallback',
              boardWidth,
              boardHeight,
              bufferGen: currentBufferGen,
              boardVersion: msgBoardVersion,
              minX,
              minY,
              maxX,
              maxY,
              gpuDirtyRects: Array.from(gpuTiles.values()),
              ...(splitDirtyRects ? { dirtyRects: splitDirtyRects } : {}),
              count: appliedCount,
              patchBytes: transferBuf,
              assimilationRequiredTicks,
              maxLayers,
              hasTerritoryLogChange,
              hasFactionChange, hasTerrainChange, hasMinimapChange, numeric, changes, transfers,
              geographyChanged: geographyChanged || baseVer === null || appliedCount !== count ||
                bytes.length !== CELL_DIFF_HEADER_BYTES + count * 12,
              recolorOnly: recolorOnly && appliedCount === count,
              colorLayersOnly: colorLayersOnly && appliedCount === count,
              changedFactionIds,
              coreQuotaFactionIds,
              encirclementInvalidatedCells,
              encirclementInvalidatedOverflow,
            },
            [transferBuf]
          );
        }
      }
      break;
    }

    case OP_SERVER_ACTION_RESULT: {
      if (bytes.length < ACTION_RESULT_HEADER_BYTES) return;
      const status = bytes[1];
      const ap = view.getUint32(2, true);
      const targetFaction = view.getUint16(6, true);
      const costAp = view.getUint16(8, true);
      const msgLen = view.getUint16(10, true);
      const msgEnd = ACTION_RESULT_HEADER_BYTES + msgLen;
      if (bytes.length < msgEnd) return;
      const message = decoder.decode(
        bytes.subarray(ACTION_RESULT_HEADER_BYTES, msgEnd)
      );
      const extra = bytes.length - msgEnd;
      const apVersion =
        extra === 8 || extra === 19 ? Number(view.getBigUint64(msgEnd, true)) : undefined;
      const boardVersion =
        extra === 19 ? Number(view.getBigUint64(msgEnd + 8, true)) : undefined;
      const appliedOwner = extra === 19 ? view.getUint16(msgEnd + 16, true) : undefined;
      const appliedLayers = extra === 19 ? bytes[msgEnd + 18] : undefined;
      self.postMessage({
        type: 'actionResult',
        status,
        ap,
        targetFaction,
        costAp,
        message,
        wsGen,
        snapshotGen,
        wsConnSeq: connSeq,
        ...(apVersion !== undefined ? { apVersion } : {}),
        ...(boardVersion !== undefined ? { boardVersion } : {}),
        ...(appliedOwner !== undefined ? { appliedOwner } : {}),
        ...(appliedLayers !== undefined ? { appliedLayers } : {}),
      });
      break;
    }

    case OP_SERVER_TICK_SYNC: {
      if (bytes.length !== 26) return;
      // サーバーが差分購読を開始した後の初回同期を起点にする。
      if (awaitingInitialTick && currentSnapshotUrl) {
        devSync.reset();
        awaitingInitialTick = false;
        initialSnapshotFallbackDeadlineAt = null;
        clearSnapshotRetryTimer();
        enterResyncState();
        snapshotFloorVersion = null;
        stashedSnapshot = null;
        fetchSnapshotWithRetry(currentSnapshotUrl, currentBufferGen, true, connSeq);
      }
      const phase = phaseFromCode(bytes[1]);
      const tickNumber = view.getUint32(2, true);
      const ap = view.getUint32(6, true);
      const nextTickUnix = Number(view.getBigInt64(10, true));
      const seasonId = Number(view.getBigInt64(18, true));
      self.postMessage({
        type: 'tickSync',
        phase,
        tickNumber,
        ap,
        nextTickUnix,
        seasonId,
        wsGen,
        wsConnSeq: connSeq,
      });
      break;
    }

    case OP_SERVER_EVENT_JSON: {
      const text = decoder.decode(bytes.subarray(1));
      try {
        const event = JSON.parse(text);
        if (event && (event.type === 'map_regenerated' || event.type === 'season_reset')) {
          // 新盤面の差分が旧サイズバッファへ誤適用されるのを防ぎ、進行中の旧スナップショット取得・退避・再試行も即座に中断する
          devSync.reset();
          waitingForMatchingBoard = true;
          loadedBoardSnapshotBufferGen = null;
          stashedSnapshot = null;
          bufferReady = false;
          isFetchingSnapshot = false;
          resyncPending = false;
          snapshotGen++;
          if (snapshotAbort) {
            snapshotAbort.abort();
            snapshotAbort = null;
          }
          clearSnapshotRetryTimer();
          pendingDiffsDuringSnapshot = [];
          pendingDiffBytes = 0;
          pendingDiffOverflow = false;
          snapshotFloorVersion = null;
          lastDiffVersion = null;
          syncBoardOperableStatus();
        }
        if (event && event.type === 'ws_session_ready') {
          if (connSeq !== wsPhysicalConnSeq) break;
          const parsed = parseWsSessionReadyIdentity(event);
          wsSessionIdentity = parsed ? { ...parsed, connSeq } : null;
          // 画面側へ本人情報を先に反映してから操作可能通知を送出し、盤面先着時の取りこぼしを防ぐ
          self.postMessage({ type: 'serverEvent', event, wsGen, wsConnSeq: connSeq });
          syncBoardOperableStatus();
          break;
        }
        if (event && event.type === 'session_revoked') {
          if (connSeq !== wsPhysicalConnSeq) break;
          wsSessionIdentity = { connSeq, userId: null, logoutId: null };
          self.postMessage({ type: 'serverEvent', event, wsGen, wsConnSeq: connSeq });
          syncBoardOperableStatus();
          break;
        }
        // 他の resync や差分欠落を開発度限定の通知で取り消さない。
        if (event?.type === 'resync_required' && event.scope === 'development' &&
            currentDevSnapshotUrl && bufferReady && !isFetchingSnapshot && !resyncPending &&
            !awaitingInitialTick && !waitingForMatchingBoard && connSeq === wsPhysicalConnSeq &&
            loadedBoardGeneration !== null && event.board_generation === loadedBoardGeneration &&
            loadedPersistentGeneration !== null && event.persistent_generation === loadedPersistentGeneration &&
            typeof event.board_version === 'string' &&
            event.board_version === (lastDiffVersion ?? snapshotFloorVersion)?.toString() &&
            Number.isSafeInteger(event.dev_version) && event.dev_version > 0) {
          devSync.invalidate(currentDevSnapshotUrl, event.dev_version);
          break;
        }
        self.postMessage({ type: 'serverEvent', event, wsGen, wsConnSeq: connSeq });
        if (event && event.type === 'resync_required' && currentSnapshotUrl && !awaitingInitialTick) {
          enterResyncState();
          if (isFetchingSnapshot) {
            resyncPending = true;
          } else {
            clearSnapshotRetryTimer();
            fetchSnapshotWithRetry(currentSnapshotUrl, currentBufferGen, true, connSeq);
          }
        }
      } catch {
        // 不正JSONは無視
      }
      break;
    }

    case OP_SERVER_PONG:
      if (pongTimer !== null) {
        clearTimeout(pongTimer);
        pongTimer = null;
      }
      break;
  }
}

function bindBuffers(
  nextWidth: number,
  nextHeight: number,
  useSab: boolean,
  rawBuf?: SharedArrayBuffer,
  gpuBuf?: SharedArrayBuffer,
  ctrlBuf?: SharedArrayBuffer,
  preservePendingDiffs = false,
  devBuf?: SharedArrayBuffer
): boolean {
  clearSnapshotRetryTimer();
  snapshotRetryAttempt = 0;
  bufferReady = false;
  isFetchingSnapshot = false;
  snapshotFloorVersion = null;
  lastDiffVersion = null;
  if (!preservePendingDiffs) {
    pendingDiffsDuringSnapshot = [];
    pendingDiffBytes = 0;
    pendingDiffOverflow = false;
  }

  if (
    !Number.isInteger(nextWidth) ||
    nextWidth < 16 ||
    nextWidth > MAX_BOARD_SIZE ||
    !Number.isInteger(nextHeight) ||
    nextHeight < 16 ||
    nextHeight > MAX_BOARD_SIZE
  ) {
    self.postMessage({
      type: 'error',
      message: `不正な盤面バッファサイズです: ${String(nextWidth)}x${String(nextHeight)}`,
    });
    return false;
  }

  boardWidth = nextWidth;
  boardHeight = nextHeight;
  const total = boardWidth * boardHeight;
  const expectedRawBytes = total * CELL_BYTES;
  const expectedGpuBytes = total * 4;
  const hasValidSab =
    Boolean(useSab && rawBuf && gpuBuf) &&
    rawBuf!.byteLength >= expectedRawBytes &&
    gpuBuf!.byteLength >= expectedGpuBytes &&
    (!ctrlBuf || (ctrlBuf.byteLength >= 4 && ctrlBuf.byteLength % 4 === 0));

  if (useSab && rawBuf && gpuBuf && !hasValidSab) {
    self.postMessage({
      type: 'error',
      message: '共有メモリの初期化に失敗したため互換モードで動作します',
    });
  }

  sabEnabled = hasValidSab;
  if (sabEnabled && rawBuf && gpuBuf) {
    rawCells = new Uint8Array(rawBuf);
    gpuTex = new Uint8Array(gpuBuf);
    devCells =
      devBuf && devBuf.byteLength >= total ? new Uint8Array(devBuf, 0, total) : new Uint8Array(total);
    ctrl = ctrlBuf ? new Int32Array(ctrlBuf) : undefined;
  } else {
    rawCells = new Uint8Array(expectedRawBytes);
    gpuTex = new Uint8Array(expectedGpuBytes);
    devCells = new Uint8Array(total);
    ctrl = undefined;
  }
  return true;
}

if (typeof self !== 'undefined') {
  self.onmessage = (ev: MessageEvent<WorkerInbound>) => {
  const msg = ev.data;
  switch (msg.type) {
    case 'init': {
      stashedSnapshot = null;
      currentSnapshotUrl = msg.snapshotUrl;
      currentDevSnapshotUrl = msg.devSnapshotUrl ?? '';
      currentWsUrl = msg.wsUrl;
      reconnectAttempt = 0;
      wsConnectStartedAt = 0;
      lastServerMessageAt = 0;
      lastPingSentAt = 0;
      assimilationRequiredTicks = normalizeAssimilationReq(msg.assimilationRequiredTicks);
      maxLayers = normalizeMaxLayers(msg.maxLayers);
      const initBufGen = msg.bufferGen ?? currentBufferGen + 1;
      currentBufferGen = initBufGen;
      const initWsGen = msg.wsGen ?? currentWsGen + 1;
      currentWsGen = initWsGen;
      const initW = msg.boardWidth;
      const initH = msg.boardHeight;
      if (
        !bindBuffers(
          initW,
          initH,
          msg.sabEnabled,
          msg.rawCellsBuffer,
          msg.gpuTexBuffer,
          msg.ctrlBuffer,
          false,
          msg.devCellsBuffer
        )
      ) {
        break;
      }
      loadedBoardSnapshotBufferGen = null;
      initialSnapshotFallbackDeadlineAt = Date.now() + INITIAL_SNAPSHOT_FALLBACK_DELAY_MS;
      connectWs(msg.wsUrl, initWsGen, true);
      // WebSocket が利用できない場合も盤面を閲覧できるようにする。
      waitForInitialSnapshot(msg.snapshotUrl, initBufGen);
      break;
    }
    case 'resizeBuffers': {
      const nextW = msg.boardWidth;
      const nextH = msg.boardHeight;
      const stashed = stashedSnapshot;
      stashedSnapshot = null;
      const canReuseStash = Boolean(
        stashed &&
          stashed.url === msg.snapshotUrl &&
          stashed.boardWidth === nextW &&
          stashed.boardHeight === nextH &&
          stashed.wsConnSeq === wsPhysicalConnSeq &&
          (stashed.authoritative || awaitingInitialTick)
      );
      currentSnapshotUrl = msg.snapshotUrl;
      if (msg.devSnapshotUrl !== undefined) {
        currentDevSnapshotUrl = msg.devSnapshotUrl;
      }
      const nextBufGen = msg.bufferGen ?? currentBufferGen + 1;
      currentBufferGen = nextBufGen;
      devSync.reset();
      if (
        !bindBuffers(
          nextW,
          nextH,
          msg.sabEnabled,
          msg.rawCellsBuffer,
          msg.gpuTexBuffer,
          msg.ctrlBuffer,
          canReuseStash,
          msg.devCellsBuffer
        )
      ) {
        pendingDiffsDuringSnapshot = [];
        pendingDiffBytes = 0;
        pendingDiffOverflow = false;
        break;
      }
      if (canReuseStash && stashed) {
        const applied = applySnapshotBytesAndFlushDiffs(
          stashed.bytes,
          stashed.snapshotVersion,
          stashed.boardGeneration,
          stashed.persistentGeneration,
          nextBufGen,
          stashed.snapshotGen,
          msg.snapshotUrl,
          stashed.wsConnSeq,
          stashed.authoritative
        );
        if (applied && stashed.snapshotGen === snapshotGen && currentDevSnapshotUrl) {
          devSync.fetchSnapshot(
            currentDevSnapshotUrl,
            nextBufGen,
            stashed.wsConnSeq,
            false,
            stashed.authoritative
          );
        }
      } else if (awaitingInitialTick) {
        // 新規の空バッファでは退避盤面が使えないため、閲覧用 HTTP 取得を再開する（WS 正式同期まで操作禁止は維持）
        if (loadedBoardSnapshotBufferGen === nextBufGen) {
          loadedBoardSnapshotBufferGen = null;
        }
        waitForInitialSnapshot(msg.snapshotUrl, nextBufGen);
      } else {
        // WS 接続済みの resizeBuffers で失敗した場合は自動リトライし、bufferReady=false 張り付きを防ぐ
        fetchSnapshotWithRetry(msg.snapshotUrl, nextBufGen, true, wsPhysicalConnSeq);
      }
      break;
    }
    case 'reconnect': {
      reconnectAttempt = 0;
      const nextWsGen = msg.wsGen ?? currentWsGen + 1;
      currentWsGen = nextWsGen;
      connectWs(msg.wsUrl, nextWsGen, true);
      break;
    }
    case 'resume': {
      handleResume();
      break;
    }
    case 'retryDevSnapshot': {
      if (bufferReady && currentDevSnapshotUrl) {
        devSync.retrySnapshot(currentDevSnapshotUrl, !awaitingInitialTick);
      }
      break;
    }
    case 'syncScreenIdentity': {
      screenIdentity = msg.initialized
        ? { userId: msg.userId, logoutId: msg.logoutId }
        : null;
      syncBoardOperableStatus();
      break;
    }
    case 'sendAction': {
      if (msg.wsGen !== undefined && msg.wsGen !== currentWsGen) {
        self.postMessage({
          type: 'actionSendFailed',
          actionId: msg.actionId,
          wsGen: msg.wsGen,
          ...(msg.wsConnSeq !== undefined ? { wsConnSeq: msg.wsConnSeq } : {}),
          message: 'セッションが切り替わりました。再度お試しください',
        });
        break;
      }
      if (msg.wsConnSeq !== undefined && msg.wsConnSeq !== wsPhysicalConnSeq) {
        self.postMessage({
          type: 'actionSendFailed',
          actionId: msg.actionId,
          wsGen: currentWsGen,
          wsConnSeq: msg.wsConnSeq,
          message: '接続が再確立されました。再度お試しください',
        });
        break;
      }
      if (ws && ws.readyState === WebSocket.OPEN) {
        const expectedIdentity: WsIdentity | null =
          msg.expectedUserId !== undefined || msg.expectedLogoutId !== undefined
            ? {
                userId: msg.expectedUserId ?? null,
                logoutId: msg.expectedLogoutId ?? null,
              }
            : screenIdentity;
        const wsIdentityVerified = isWsIdentityMatched(
          wsSessionIdentity,
          expectedIdentity,
          wsPhysicalConnSeq
        );
        const boardSyncedOnly = isBoardOperable({
          wsOpen: true,
          bufferReady,
          isFetchingSnapshot,
          awaitingInitialTick,
          resyncPending,
          wsIdentityVerified: true,
        });
        const devPending = msg.mode === 3 && currentDevSnapshotUrl && !devSync.isReady();
        if (!boardSyncedOnly || !wsIdentityVerified || devPending) {
          self.postMessage({
            type: 'actionSendFailed',
            actionId: msg.actionId,
            wsGen: currentWsGen,
            wsConnSeq: wsPhysicalConnSeq,
            message: devPending ? '開発度を同期中です。同期完了後に再度お試しください'
              : !boardSyncedOnly ? '盤面を同期中です。同期完了後に再度お試しください'
              : 'セッションの本人確認を同期中です。少し待ってから再度お試しください',
          });
          break;
        }
        if (ws.bufferedAmount > 1_048_576) {
          // ローカル送信失敗は actionResult ではなく専用イベントで通知し、先行リクエストのキュー整合性を保つ
          self.postMessage({
            type: 'actionSendFailed',
            actionId: msg.actionId,
            wsGen: currentWsGen,
            wsConnSeq: wsPhysicalConnSeq,
            message: '送信バッファが混雑しています。少し待ってから再試行してください',
          });
          break;
        }
        try {
          const actorFaction = msg.expectedFactionId ?? msg.warActorFactionId;
          const condition =
            (typeof msg.targetLayers === 'number' && msg.targetLayers > 0) || msg.reinforceOnly || msg.disableAllianceSupport || msg.expectedOwner
              ? { expectedOwner: msg.expectedOwner, disableAllianceSupport: msg.disableAllianceSupport, targetLayers: msg.targetLayers, reinforceFrom: msg.reinforceFrom, reinforceOnly: Boolean(msg.reinforceOnly) }
              : undefined;
          const warScopeVersion =
            typeof msg.warScopeVersion === 'bigint' ? msg.warScopeVersion : undefined;
          const payload =
            typeof msg.batchId === 'number' && msg.batchId > 0
              ? encodeClientBatchAction(
                  msg.x,
                  msg.y,
                  msg.mode,
                  msg.colorId,
                  msg.confirmWar,
                  msg.batchId,
                  msg.warTargetFactionId,
                  actorFaction,
                  msg.warMaxCostAp,
                  condition,
                  warScopeVersion
                )
              : encodeClientAction(
                  msg.x,
                  msg.y,
                  msg.mode,
                  msg.colorId,
                  msg.confirmWar,
                  msg.warTargetFactionId,
                  actorFaction,
                  msg.warMaxCostAp,
                  condition,
                  warScopeVersion
                );
          ws.send(payload);
        } catch (err) {
          self.postMessage({
            type: 'actionSendFailed',
            actionId: msg.actionId,
            wsGen: currentWsGen,
            wsConnSeq: wsPhysicalConnSeq,
            message: `操作送信エラー: ${String(err)}`,
          });
        }
      } else {
        self.postMessage({
          type: 'actionSendFailed',
          actionId: msg.actionId,
          wsGen: currentWsGen,
          wsConnSeq: wsPhysicalConnSeq,
          message: 'サーバーに接続されていません',
        });
      }
      break;
    }
    case 'sendBatchEnd': {
      if (msg.wsGen !== undefined && msg.wsGen !== currentWsGen) {
        self.postMessage({
          type: 'batchEndSendFailed',
          batchId: msg.batchId,
          wsGen: msg.wsGen,
          ...(msg.wsConnSeq !== undefined ? { wsConnSeq: msg.wsConnSeq } : {}),
        });
        break;
      }
      if (msg.wsConnSeq !== undefined && msg.wsConnSeq !== wsPhysicalConnSeq) {
        self.postMessage({
          type: 'batchEndSendFailed',
          batchId: msg.batchId,
          wsGen: currentWsGen,
          wsConnSeq: msg.wsConnSeq,
        });
        break;
      }
      if (ws && ws.readyState === WebSocket.OPEN && msg.batchId > 0) {
        try {
          ws.send(encodeClientBatchEnd(msg.batchId));
        } catch {
          self.postMessage({
            type: 'batchEndSendFailed',
            batchId: msg.batchId,
            wsGen: currentWsGen,
            wsConnSeq: wsPhysicalConnSeq,
          });
        }
      } else {
        self.postMessage({
          type: 'batchEndSendFailed',
          batchId: msg.batchId,
          wsGen: currentWsGen,
          wsConnSeq: wsPhysicalConnSeq,
        });
      }
      break;
    }
    case 'setAssimilationReq': {
      const nextReq = normalizeAssimilationReq(msg.assimilationRequiredTicks);
      const nextMaxLayers =
        msg.maxLayers !== undefined ? normalizeMaxLayers(msg.maxLayers) : maxLayers;
      if (nextReq === assimilationRequiredTicks && nextMaxLayers === maxLayers) break;
      assimilationRequiredTicks = nextReq;
      maxLayers = nextMaxLayers;
      const expectedRawBytes = boardWidth * boardHeight * CELL_BYTES;
      const expectedGpuBytes = boardWidth * boardHeight * 4;
      if (
        bufferReady &&
        rawCells.byteLength >= expectedRawBytes &&
        gpuTex.byteLength >= expectedGpuBytes
      ) {
        // 非SABでも次の差分の比較元は画面側と同じ条件で再パックする。
        if (sabEnabled) sabBeginWrite(ctrl);
        try {
          packAllCellsToRgba8ui(
            rawCells,
            gpuTex,
            boardWidth,
            assimilationRequiredTicks,
            maxLayers,
            boardHeight
          );
        } finally {
          if (sabEnabled) sabEndWrite(ctrl);
        }
        if (!sabEnabled) break;
        self.postMessage({
          type: 'dirtyRect',
          boardWidth,
          boardHeight,
          bufferGen: currentBufferGen,
          minX: 0,
          minY: 0,
          maxX: boardWidth - 1,
          maxY: boardHeight - 1,
          hasTerritoryLogChange: false,
          hasFactionChange: false,
          changedFactionIds: [],
          coreQuotaFactionIds: [],
          repackOnly: true,
          writtenSeq: sabLoadSeq(ctrl),
        });
      }
      break;
    }
  }
  };
}
