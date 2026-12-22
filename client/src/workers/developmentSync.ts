import { DEV_DIFF_HEADER_BYTES, FALLBACK_DEV_PATCH_STRIDE } from '../shared/protocol';

const MAX_DEV_SNAPSHOT_RETRIES = 4;
const MAX_PENDING_DEV_DIFF_COUNT = 512;

export interface DevelopmentSyncContext {
  boardWidth: number;
  boardHeight: number;
  bufferGen: number;
  wsConnSeq: number;
  sabEnabled: boolean;
  devCells: Uint8Array<ArrayBufferLike>;
}

export interface DevelopmentSyncDeps {
  getContext: () => DevelopmentSyncContext;
  postMessage: (message: unknown, transfer?: Transferable[]) => void;
}

export interface DevelopmentSync {
  reset: () => void;
  handleDiff: (bytes: Uint8Array) => void;
  fetchSnapshot: (devUrl: string, myBufGen: number, myConnSeq: number, isRetry?: boolean) => void;
}

/**
 * 開発度スナップショットの HTTP 取得・再試行と、
 * 取得中に届いた WS 差分の保留・再生を管理する。
 */
export function createDevelopmentSync(deps: DevelopmentSyncDeps): DevelopmentSync {
  let devSnapshotVersion: number | null = null;
  let lastDevDiffVersion: number | null = null;
  let isFetchingDevSnapshot = false;
  let devSnapshotGen = 0;
  let devRetryAttempt = 0;
  let devRetryTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingDevDiffsDuringSnapshot: Array<{ devVersion: number; bytes: Uint8Array }> = [];

  function clearDevRetryTimer() {
    if (devRetryTimer !== null) {
      clearTimeout(devRetryTimer);
      devRetryTimer = null;
    }
  }

  function reset() {
    clearDevRetryTimer();
    devSnapshotGen++;
    isFetchingDevSnapshot = false;
    devSnapshotVersion = null;
    lastDevDiffVersion = null;
    devRetryAttempt = 0;
    pendingDevDiffsDuringSnapshot = [];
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
    let minX = boardWidth;
    let minY = boardHeight;
    let maxX = -1;
    let maxY = -1;
    let applied = 0;
    const patchBuf = !sabEnabled ? new ArrayBuffer(count * FALLBACK_DEV_PATCH_STRIDE) : null;
    const patchU8 = patchBuf ? new Uint8Array(patchBuf) : null;
    const patchView = patchBuf ? new DataView(patchBuf) : null;
    let offset = DEV_DIFF_HEADER_BYTES;
    for (let i = 0; i < count; i++) {
      const x = view.getUint16(offset, true);
      const y = view.getUint16(offset + 2, true);
      const dev = bytes[offset + 4];
      offset += FALLBACK_DEV_PATCH_STRIDE;
      if (x >= boardWidth || y >= boardHeight) continue;
      const idx = y * boardWidth + x;
      if (idx < devCells.length) {
        devCells[idx] = dev;
      }
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
      if (patchU8 && patchView) {
        const pOff = applied * FALLBACK_DEV_PATCH_STRIDE;
        patchView.setUint16(pOff, x, true);
        patchView.setUint16(pOff + 2, y, true);
        patchU8[pOff + 4] = dev;
      }
      applied++;
    }
    if (applied === 0) return;
    if (sabEnabled) {
      deps.postMessage({
        type: 'devDiff',
        boardWidth,
        boardHeight,
        bufferGen,
        devVersion,
        count: applied,
        minX,
        minY,
        maxX,
        maxY,
      });
    } else if (patchBuf) {
      const transferBuf =
        applied === count ? patchBuf : patchBuf.slice(0, applied * FALLBACK_DEV_PATCH_STRIDE);
      deps.postMessage(
        {
          type: 'devDiff',
          boardWidth,
          boardHeight,
          bufferGen,
          devVersion,
          count: applied,
          minX,
          minY,
          maxX,
          maxY,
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
      if (pendingDevDiffsDuringSnapshot.length < MAX_PENDING_DEV_DIFF_COUNT) {
        pendingDevDiffsDuringSnapshot.push({
          devVersion,
          bytes: new Uint8Array(bytes),
        });
      }
      return;
    }
    applyDevDiffBytes(bytes);
  }

  function fetchSnapshot(devUrl: string, myBufGen: number, myConnSeq: number, isRetry = false) {
    if (!devUrl) return;
    clearDevRetryTimer();
    const gen = ++devSnapshotGen;
    isFetchingDevSnapshot = true;
    if (!isRetry) {
      devRetryAttempt = 0;
      pendingDevDiffsDuringSnapshot = [];
    }

    const isStale = () => {
      const ctx = deps.getContext();
      return gen !== devSnapshotGen || myBufGen !== ctx.bufferGen || myConnSeq !== ctx.wsConnSeq;
    };

    const scheduleRetry = () => {
      if (isStale()) return;
      if (devRetryAttempt >= MAX_DEV_SNAPSHOT_RETRIES) {
        isFetchingDevSnapshot = false;
        flushPendingDevDiffs(devSnapshotVersion);
        return;
      }
      const delayMs = 500 * Math.pow(2, devRetryAttempt);
      devRetryAttempt += 1;
      devRetryTimer = setTimeout(() => {
        devRetryTimer = null;
        const ctx = deps.getContext();
        if (myBufGen !== ctx.bufferGen || myConnSeq !== ctx.wsConnSeq) return;
        fetchSnapshot(devUrl, myBufGen, myConnSeq, true);
      }, delayMs);
    };

    void fetch(devUrl, { cache: 'no-store' })
      .then(async (devRes) => {
        if (isStale()) return;
        if (!devRes.ok) {
          scheduleRetry();
          return;
        }
        const ctxBeforeBody = deps.getContext();
        const dw = Number(devRes.headers.get('x-board-width'));
        const dh = Number(devRes.headers.get('x-board-height'));
        const verRaw = devRes.headers.get('x-snapshot-version');
        const parsedVer = verRaw !== null && verRaw.trim() !== '' ? Number(verRaw) : NaN;
        const snapVer = Number.isFinite(parsedVer) ? parsedVer : null;
        if (dw !== ctxBeforeBody.boardWidth || dh !== ctxBeforeBody.boardHeight) {
          scheduleRetry();
          return;
        }
        const devBuf = await devRes.arrayBuffer();
        if (isStale()) return;
        const { boardWidth, boardHeight, sabEnabled, devCells } = deps.getContext();
        const devArr = new Uint8Array(devBuf);
        if (devArr.byteLength !== boardWidth * boardHeight) {
          scheduleRetry();
          return;
        }
        if (devSnapshotVersion !== null && snapVer !== null && snapVer < devSnapshotVersion) {
          isFetchingDevSnapshot = false;
          flushPendingDevDiffs(devSnapshotVersion);
          return;
        }
        if (devCells.byteLength >= devArr.byteLength) {
          devCells.set(devArr);
        }
        devSnapshotVersion = snapVer;
        lastDevDiffVersion =
          snapVer === null
            ? lastDevDiffVersion
            : Math.max(lastDevDiffVersion ?? snapVer, snapVer);
        isFetchingDevSnapshot = false;
        devRetryAttempt = 0;
        if (sabEnabled) {
          deps.postMessage({
            type: 'devSnapshotReady',
            boardWidth,
            boardHeight,
            bufferGen: myBufGen,
            wsConnSeq: myConnSeq,
            snapshotVersion: snapVer,
          });
        } else {
          const devTransfer = devArr.buffer.slice(0);
          deps.postMessage(
            {
              type: 'devSnapshotReady',
              boardWidth,
              boardHeight,
              bufferGen: myBufGen,
              wsConnSeq: myConnSeq,
              snapshotVersion: snapVer,
              devBytes: devTransfer,
            },
            [devTransfer]
          );
        }
        // HTTP 全量適用後に、その版より新しい WS 差分だけを順序どおり再生する
        flushPendingDevDiffs(snapVer);
      })
      .catch(() => {
        scheduleRetry();
      });
  }

  return {
    reset,
    handleDiff,
    fetchSnapshot,
  };
}
