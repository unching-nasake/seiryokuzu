import { developmentSequence } from '../shared/developmentSequence';
import { DEV_DIFF_HEADER_BYTES, FALLBACK_DEV_PATCH_STRIDE } from '../shared/protocol';

const MAX_DEV_SNAPSHOT_RETRIES = 4;
const MAX_PENDING_DEV_DIFF_COUNT = 512;
const DEV_SNAPSHOT_TIMEOUT_MS = 15_000;
const DEV_RECONCILE_INTERVAL_MS = 30_000;

export interface DevelopmentSyncContext {
  boardWidth: number;
  boardHeight: number;
  bufferGen: number;
  wsConnSeq: number;
  boardGeneration?: string | null;
  persistentGeneration?: string | null;
  sabEnabled: boolean;
  devCells: Uint8Array<ArrayBufferLike>;
}

export interface DevelopmentSyncDeps {
  getContext: () => DevelopmentSyncContext;
  onBoardMismatch?: () => void;
  postMessage: (message: unknown, transfer?: Transferable[]) => void;
}

export interface DevelopmentSync {
  reset: () => void;
  invalidate: (url: string, version: number) => void;
  isReady: () => boolean;
  handleDiff: (bytes: Uint8Array) => void;
  fetchSnapshot: (
    devUrl: string,
    myBufGen: number,
    myConnSeq: number,
    isRetry?: boolean,
    authoritative?: boolean
  ) => void;
  retrySnapshot: (devUrl?: string, authoritative?: boolean) => boolean;
}

/**
 * 開発度スナップショットの HTTP 取得・再試行と、
 * 取得中に届いた WS 差分の保留・再生を管理する。
 */
export function createDevelopmentSync(deps: DevelopmentSyncDeps): DevelopmentSync {
  let requiredVersion: number | null = null;
  let ready = false;
  let devSnapshotVersion: number | null = null;
  let lastDevDiffVersion: number | null = null;
  let isFetchingDevSnapshot = false;
  let devSyncUnsynced = false;
  let devSnapshotGen = 0;
  let devRetryAttempt = 0;
  let devRetryTimer: ReturnType<typeof setTimeout> | null = null;
  let devTimeoutTimer: ReturnType<typeof setTimeout> | null = null;
  let devSnapshotAbort: AbortController | null = null;
  let pendingDevDiffsDuringSnapshot: Array<{ devVersion: number; bytes: Uint8Array }> = [];
  let pendingDevDiffOverflow = false;
  let lastDevUrl = '';

  function clearDevRetryTimer() {
    if (devRetryTimer !== null) {
      clearTimeout(devRetryTimer);
      devRetryTimer = null;
    }
  }

  function clearDevTimeoutTimer() {
    if (devTimeoutTimer !== null) {
      clearTimeout(devTimeoutTimer);
      devTimeoutTimer = null;
    }
  }

  function abortInFlightDevFetch() {
    if (devSnapshotAbort !== null) {
      const controller = devSnapshotAbort;
      devSnapshotAbort = null;
      controller.abort();
    }
  }

  function reset() {
    clearDevRetryTimer();
    clearDevTimeoutTimer();
    abortInFlightDevFetch();
    devSnapshotGen++;
    isFetchingDevSnapshot = false;
    devSyncUnsynced = false;
    requiredVersion = null;
    ready = false;
    devSnapshotVersion = null;
    lastDevDiffVersion = null;
    devRetryAttempt = 0;
    pendingDevDiffsDuringSnapshot = [];
    pendingDevDiffOverflow = false;
    lastDevUrl = '';
  }

  function applyDevDiffBytes(bytes: Uint8Array) {
    if (bytes.length < DEV_DIFF_HEADER_BYTES) return;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const devVersion = Number(view.getBigUint64(1, true));
    const count = view.getUint32(9, true);
    if (bytes.length < DEV_DIFF_HEADER_BYTES + count * FALLBACK_DEV_PATCH_STRIDE) return;
    if (count === 0) return;
    // スナップショット同版以下の差分は破棄する。WS 同版の別差分は捨てない。
    if (devSnapshotVersion !== null && devVersion <= devSnapshotVersion) return;
    if (lastDevDiffVersion !== null && devVersion < lastDevDiffVersion) return;
    if (lastDevDiffVersion === null || devVersion > lastDevDiffVersion) {
      lastDevDiffVersion = devVersion;
    }

    const { boardWidth, boardHeight, bufferGen, sabEnabled, devCells } = deps.getContext();
    const DIRTY_TILE_SHIFT = 5;
    const dirtyTileRects = new Map<number, { minX: number; minY: number; maxX: number; maxY: number }>();
    let minX = boardWidth;
    let minY = boardHeight;
    let maxX = -1;
    let maxY = -1;
    let applied = 0;
    const patchBuf = !sabEnabled ? new ArrayBuffer(count * FALLBACK_DEV_PATCH_STRIDE) : null;
    const patchU8 = patchBuf ? new Uint8Array(patchBuf) : null;
    const patchView = patchBuf ? new DataView(patchBuf) : null;
    const changes: import('../shared/visualChange').VisualChange[] = [];
    const sequence = developmentSequence(devCells);
    if (sequence) Atomics.add(sequence, 0, 1);
    let offset = DEV_DIFF_HEADER_BYTES;
    for (let i = 0; i < count; i++) {
      const x = view.getUint16(offset, true);
      const y = view.getUint16(offset + 2, true);
      const dev = bytes[offset + 4];
      offset += FALLBACK_DEV_PATCH_STRIDE;
      if (x >= boardWidth || y >= boardHeight) continue;
      const idx = y * boardWidth + x;
      if (idx < devCells.length) {
        // 無所属・未初期化(0)から初期値(1)への変化は開発アクションではないため演出から除外する
        if (devCells[idx] > 0 && dev > devCells[idx] && changes.length < 32)
          changes.push({ x, y, kind: 'development', amount: dev - devCells[idx] });
        devCells[idx] = dev;
      }
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
      const tileKey = ((y >> DIRTY_TILE_SHIFT) << 16) | (x >> DIRTY_TILE_SHIFT);
      const tileRect = dirtyTileRects.get(tileKey);
      if (tileRect) {
        if (x < tileRect.minX) tileRect.minX = x;
        if (y < tileRect.minY) tileRect.minY = y;
        if (x > tileRect.maxX) tileRect.maxX = x;
        if (y > tileRect.maxY) tileRect.maxY = y;
      } else {
        dirtyTileRects.set(tileKey, { minX: x, minY: y, maxX: x, maxY: y });
      }
      if (patchU8 && patchView) {
        const pOff = applied * FALLBACK_DEV_PATCH_STRIDE;
        patchView.setUint16(pOff, x, true);
        patchView.setUint16(pOff + 2, y, true);
        patchU8[pOff + 4] = dev;
      }
      applied++;
    }
    const devSequence = sequence ? (Atomics.add(sequence, 0, 1) + 1) | 0 : undefined;
    if (applied === 0) return;
    const splitDirtyRects =
      dirtyTileRects.size > 1
        ? Array.from(dirtyTileRects.values())
        : undefined;
    if (sabEnabled) {
      deps.postMessage({
        type: 'devDiff', changes, devSequence,
        boardWidth,
        boardHeight,
        bufferGen,
        devVersion,
        count: applied,
        minX,
        minY,
        maxX,
        maxY,
        ...(splitDirtyRects ? { dirtyRects: splitDirtyRects } : {}),
      });
    } else if (patchBuf) {
      const transferBuf =
        applied === count ? patchBuf : patchBuf.slice(0, applied * FALLBACK_DEV_PATCH_STRIDE);
      deps.postMessage(
        {
          type: 'devDiff', changes,
          boardWidth,
          boardHeight,
          bufferGen,
          devVersion,
          count: applied,
          minX,
          minY,
          maxX,
          maxY,
          ...(splitDirtyRects ? { dirtyRects: splitDirtyRects } : {}),
          patchBytes: transferBuf,
        },
        [transferBuf]
      );
    }
  }

  function flushPendingDevDiffs(snapVer: number | null) {
    const queued = pendingDevDiffsDuringSnapshot;
    pendingDevDiffsDuringSnapshot = [];
    for (const item of queued) {
      if (snapVer !== null && item.devVersion <= snapVer) continue;
      applyDevDiffBytes(item.bytes);
    }
  }

  function handleDiff(bytes: Uint8Array) {
    if (bytes.length < DEV_DIFF_HEADER_BYTES) return;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const devVersion = Number(view.getBigUint64(1, true));
    const count = view.getUint32(9, true);
    if (bytes.length < DEV_DIFF_HEADER_BYTES + count * FALLBACK_DEV_PATCH_STRIDE) return;
    if (count === 0) return;
    if (isFetchingDevSnapshot) {
      if (pendingDevDiffOverflow) {
        return;
      }
      if (pendingDevDiffsDuringSnapshot.length < MAX_PENDING_DEV_DIFF_COUNT) {
        pendingDevDiffsDuringSnapshot.push({
          devVersion,
          bytes: new Uint8Array(bytes),
        });
      } else {
        // 保留上限を超えた場合は欠損を防ぐためキューを破棄し、現行 HTTP 完了後に全量再取得する
        pendingDevDiffOverflow = true;
        ready = false;
        const { bufferGen, wsConnSeq } = deps.getContext();
        deps.postMessage({ type: 'devSnapshotUnsynced', bufferGen, wsConnSeq, reason: 'development diff overflow' });
        pendingDevDiffsDuringSnapshot = [];
      }
      return;
    }
    if (lastDevUrl && lastDevDiffVersion !== null && devVersion > lastDevDiffVersion + 1) {
      const ctx = deps.getContext();
      ready = false;
      deps.postMessage({ type: 'devSnapshotUnsynced', bufferGen: ctx.bufferGen,
        wsConnSeq: ctx.wsConnSeq, reason: 'development version gap' });
      fetchSnapshot(lastDevUrl, ctx.bufferGen, ctx.wsConnSeq, false, true, true);
      pendingDevDiffsDuringSnapshot.push({ devVersion, bytes: new Uint8Array(bytes) });
      return;
    }
    applyDevDiffBytes(bytes);
  }

  function invalidate(url: string, version: number) {
    const { bufferGen, wsConnSeq } = deps.getContext();
    // 通知前の HTTP と部分差分では失効を解除しない。再試行時も必要な版を保持する。
    requiredVersion = Math.max(requiredVersion ?? 0, version, lastDevDiffVersion ?? 0);
    ready = false;
    deps.postMessage({ type: 'devSnapshotUnsynced', bufferGen, reason: 'development invalidated' });
    // 通知版以上の撮影と同一盤面を確認できる接続だけ差分を要求する。
    fetchSnapshot(url, bufferGen, wsConnSeq, false, true, !deps.getContext().boardGeneration);
  }

  function fetchSnapshot(
    devUrl: string,
    myBufGen: number,
    myConnSeq: number,
    isRetry = false,
    authoritative = true,
    requireFull = false
  ) {
    if (!devUrl) return;
    clearDevRetryTimer();
    clearDevTimeoutTimer();
    abortInFlightDevFetch();
    const gen = ++devSnapshotGen;
    lastDevUrl = devUrl;
    isFetchingDevSnapshot = true;
    if (!isRetry) {
      devRetryAttempt = 0;
      pendingDevDiffsDuringSnapshot = [];
      pendingDevDiffOverflow = false;
    }

    const controller = new AbortController();
    devSnapshotAbort = controller;
    let timedOut = false;
    devTimeoutTimer = setTimeout(() => {
      devTimeoutTimer = null;
      if (gen !== devSnapshotGen) return;
      timedOut = true;
      controller.abort();
    }, DEV_SNAPSHOT_TIMEOUT_MS);

    const isStale = () => {
      const ctx = deps.getContext();
      return gen !== devSnapshotGen || myBufGen !== ctx.bufferGen || (authoritative && myConnSeq !== ctx.wsConnSeq);
    };

    const cleanupAttempt = () => {
      if (gen === devSnapshotGen) {
        clearDevTimeoutTimer();
      }
      if (devSnapshotAbort === controller) {
        devSnapshotAbort = null;
      }
    };

    const scheduleReconcile = () => {
      if (isStale()) return;
      clearDevRetryTimer();
      devRetryTimer = setTimeout(() => {
        devRetryTimer = null;
        const ctx = deps.getContext();
        if (myBufGen !== ctx.bufferGen || (authoritative && myConnSeq !== ctx.wsConnSeq)) return;
        fetchSnapshot(devUrl, myBufGen, myConnSeq, true, authoritative);
      }, DEV_RECONCILE_INTERVAL_MS);
    };

    const scheduleRetry = (reason: string) => {
      cleanupAttempt();
      if (isStale()) return;
      if (devRetryAttempt >= MAX_DEV_SNAPSHOT_RETRIES) {
        isFetchingDevSnapshot = false;
        ready = false;
        devSyncUnsynced = true;
        const hadOverflow = pendingDevDiffOverflow;
        pendingDevDiffOverflow = false;
        deps.postMessage({
          type: 'devSnapshotUnsynced',
          bufferGen: myBufGen,
          reason,
        });
        if (!hadOverflow) {
          flushPendingDevDiffs(devSnapshotVersion);
        } else {
          pendingDevDiffsDuringSnapshot = [];
        }
        // 連続失敗後は初期値を正式同期とみなさず、低頻度の再照合を予約する
        scheduleReconcile();
        return;
      }
      const delayMs = 500 * Math.pow(2, devRetryAttempt);
      devRetryAttempt += 1;
      clearDevRetryTimer();
      devRetryTimer = setTimeout(() => {
        devRetryTimer = null;
        const ctx = deps.getContext();
        if (myBufGen !== ctx.bufferGen || (authoritative && myConnSeq !== ctx.wsConnSeq)) return;
        fetchSnapshot(devUrl, myBufGen, myConnSeq, true, authoritative);
      }, delayMs);
    };

    // 差分付き応答は同一接続で保留・再生できる時だけ許可。再試行は常に完全版。
    const replay = authoritative && !requireFull && !isRetry && !devSyncUnsynced && myConnSeq === deps.getContext().wsConnSeq;
    void fetch(devUrl, { cache: 'no-store', signal: controller.signal,
      ...(replay ? { headers: { 'x-dev-replay': '1' } } : {}) })
      .then(async (devRes) => {
        if (isStale()) {
          cleanupAttempt();
          return;
        }
        if (!devRes.ok) {
          scheduleRetry(`HTTP ${devRes.status}`);
          return;
        }
        const ctxBeforeBody = deps.getContext();
        // 旧サーバーは開発度の世代を返さない。世代付き応答は同寸法でも必ず照合する。
        const generation = devRes.headers.get('x-board-generation');
        const persistent = devRes.headers.get('x-board-persistent-generation');
        if (
          ((generation != null || requiredVersion !== null) && generation !== ctxBeforeBody.boardGeneration) ||
          (persistent ?? null) !== (ctxBeforeBody.persistentGeneration ?? null)
        ) {
          reset();
          deps.onBoardMismatch?.();
          return;
        }
        const dw = Number(devRes.headers.get('x-board-width'));
        const dh = Number(devRes.headers.get('x-board-height'));
        const verRaw = devRes.headers.get('x-snapshot-version');
        const parsedVer = verRaw !== null && verRaw.trim() !== '' ? Number(verRaw) : NaN;
        let snapVer = Number.isFinite(parsedVer) ? parsedVer : null;
        if (requiredVersion !== null && (snapVer === null || !Number.isSafeInteger(snapVer) ||
            snapVer < Math.max(requiredVersion, lastDevDiffVersion ?? 0))) {
          scheduleRetry('stale development snapshot');
          return;
        }
        if (dw !== ctxBeforeBody.boardWidth || dh !== ctxBeforeBody.boardHeight) {
          scheduleRetry(`size mismatch ${dw}x${dh}`);
          return;
        }
        const devBuf = await devRes.arrayBuffer();
        if (isStale()) {
          cleanupAttempt();
          return;
        }
        const { boardWidth, boardHeight, sabEnabled, devCells } = deps.getContext();
        const devArr = new Uint8Array(devBuf);
        if (devArr.byteLength !== boardWidth * boardHeight) {
          scheduleRetry(`body size mismatch ${devArr.byteLength}`);
          return;
        }
        const patches = devRes.headers.get('x-dev-patches');
        if (patches !== null) {
          // 全量バッファへ連続版を復元してから公開する。同版の WS は通常の重複排除に任せる。
          const [latest, entries] = JSON.parse(patches);
          if (!replay || (requiredVersion !== null && !generation) || !Number.isSafeInteger(snapVer) || snapVer === null ||
              !Number.isSafeInteger(latest) || !Array.isArray(entries) || entries.length > 128 ||
              latest !== snapVer + entries.length || pendingDevDiffOverflow ||
              entries.some(p => !Array.isArray(p) || p.length !== 3 || !p.every(Number.isInteger) ||
                p[0] < 0 || p[0] >= boardWidth || p[1] < 0 || p[1] >= boardHeight || p[2] < 0 || p[2] > 255)) {
            scheduleRetry('invalid development replay');
            return;
          }
          for (const [x,y,value] of entries) devArr[y * boardWidth + x] = value;
          snapVer = latest;
          if (lastDevDiffVersion !== null && latest < lastDevDiffVersion) {
            scheduleRetry('development rollback');
            return;
          }
        }
        if (snapVer !== null && !pendingDevDiffOverflow) {
          let through = snapVer;
          for (const item of pendingDevDiffsDuringSnapshot) {
            if (item.devVersion > through + 1) {
              scheduleRetry('development version gap');
              return;
            }
            through = Math.max(through, item.devVersion);
          }
        }
        cleanupAttempt();
        const hadOverflow = pendingDevDiffOverflow;
        const hasPendingDiffs = pendingDevDiffsDuringSnapshot.length > 0;
        if (devSnapshotVersion !== null && snapVer !== null && snapVer < devSnapshotVersion) {
          if (hadOverflow) {
            pendingDevDiffOverflow = false;
            pendingDevDiffsDuringSnapshot = [];
            deps.postMessage({
              type: 'devSnapshotOverflow',
              bufferGen: myBufGen,
              snapshotVersion: devSnapshotVersion,
            });
            fetchSnapshot(devUrl, myBufGen, myConnSeq, false, authoritative);
            return;
          }
          isFetchingDevSnapshot = false;
          flushPendingDevDiffs(devSnapshotVersion);
          if (authoritative && !isStale() && !isFetchingDevSnapshot && !pendingDevDiffOverflow) {
            deps.postMessage({
              type: 'devSnapshotReconcileReady',
              bufferGen: myBufGen,
              wsConnSeq: deps.getContext().wsConnSeq,
              snapshotVersion: lastDevDiffVersion ?? devSnapshotVersion,
            });
          }
          return;
        }
        if (devCells.byteLength >= devArr.byteLength) {
          const sequence = developmentSequence(devCells);
          if (sequence) Atomics.add(sequence, 0, 1);
          devCells.set(devArr);
          if (sequence) Atomics.add(sequence, 0, 1);
        }
        devSnapshotVersion = snapVer;
        lastDevDiffVersion =
          snapVer === null
            ? lastDevDiffVersion
            : Math.max(lastDevDiffVersion ?? snapVer, snapVer);
        isFetchingDevSnapshot = false;
        devSyncUnsynced = false;
        devRetryAttempt = 0;
        ready = authoritative && !hadOverflow;
        if (ready) requiredVersion = null;
        const reconcileDeferred = !authoritative || hadOverflow || hasPendingDiffs;
        if (sabEnabled) {
          deps.postMessage({
            type: 'devSnapshotReady',
            boardWidth,
            boardHeight,
            bufferGen: myBufGen,
            wsConnSeq: deps.getContext().wsConnSeq,
            snapshotVersion: snapVer,
            authoritative,
            reconcileDeferred,
          });
        } else {
          const devTransfer = devArr.buffer.slice(0);
          deps.postMessage(
            {
              type: 'devSnapshotReady',
              boardWidth,
              boardHeight,
              bufferGen: myBufGen,
              wsConnSeq: deps.getContext().wsConnSeq,
              snapshotVersion: snapVer,
              authoritative,
              reconcileDeferred,
              devBytes: devTransfer,
            },
            [devTransfer]
          );
        }
        if (hadOverflow) {
          // 保留上限を超えた差分が失われている可能性があるため、現行版を対象に全量再取得する
          pendingDevDiffOverflow = false;
          pendingDevDiffsDuringSnapshot = [];
          deps.postMessage({
            type: 'devSnapshotOverflow',
            bufferGen: myBufGen,
            snapshotVersion: snapVer,
          });
          fetchSnapshot(devUrl, myBufGen, myConnSeq, false, authoritative);
          return;
        }
        // HTTP 全量適用後に、その版より新しい WS 差分だけを順序どおり再生する
        flushPendingDevDiffs(snapVer);
        if (
          authoritative &&
          hasPendingDiffs &&
          !isStale() &&
          !isFetchingDevSnapshot &&
          !pendingDevDiffOverflow
        ) {
          deps.postMessage({
            type: 'devSnapshotReconcileReady',
            bufferGen: myBufGen,
            wsConnSeq: deps.getContext().wsConnSeq,
            snapshotVersion: lastDevDiffVersion ?? snapVer,
          });
        }
      })
      .catch((err) => {
        if (!timedOut && (controller.signal.aborted || isStale())) {
          cleanupAttempt();
          return;
        }
        scheduleRetry(timedOut ? 'timeout' : String(err));
      });
  }

  function retrySnapshot(devUrl?: string, authoritative = true): boolean {
    const url = devUrl || lastDevUrl;
    if (!url) return false;
    const ctx = deps.getContext();
    if (!devSyncUnsynced && isFetchingDevSnapshot) return false;
    fetchSnapshot(url, ctx.bufferGen, ctx.wsConnSeq, false, authoritative, true);
    return true;
  }

  return {
    reset,
    invalidate,
    isReady: () => ready && !isFetchingDevSnapshot,
    handleDiff,
    fetchSnapshot,
    retrySnapshot,
  };
}
