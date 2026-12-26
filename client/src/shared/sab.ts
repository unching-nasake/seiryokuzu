import { CELL_BYTES, fillGpuTexWithSea } from './protocol';

/** 許容する盤面一辺の最大サイズ */
export const MAX_BOARD_SIZE = 2048;

/** SeqLock 制御ワードのオフセット (Int32Array インデックス) */
export const CTRL_SEQ = 0;
// 旧形式や未初期化の制御領域は従来の確定seqを使用する。
export function bumpGeography(ctrl?: Int32Array, terrain = false): void {
  if (ctrl && ctrl.length >= 3) {
    if (terrain && ctrl.length >= 4) Atomics.add(ctrl, 3, 1);
    Atomics.add(ctrl, 1, 1);
    Atomics.store(ctrl, 2, 1);
  }
}

export function geographyRevision(ctrl: Int32Array | undefined, fallback: number): number {
  return ctrl && ctrl.length >= 3 && Atomics.load(ctrl, 2) === 1 ? Atomics.load(ctrl, 1) : fallback;
}

let nextCaptureId = 0;
const captureIds = new WeakMap<SharedBoardBuffers, number>();

/** UI 側で割り当て、構造化複製を跨いで同サイズの別盤面を区別する。 */
export function captureBoardId(board: SharedBoardBuffers): number {
  let id = captureIds.get(board);
  if (id === undefined) captureIds.set(board, id = ++nextCaptureId);
  return id;
}

export interface SharedBoardBuffers {
  /** 盤面の幅 (X軸セル数) */
  boardWidth: number;
  /** 盤面の高さ (Y軸セル数) */
  boardHeight: number;
  /** SharedArrayBuffer によるゼロコピー共有が有効か */
  sabEnabled: boolean;
  /** boardWidth × boardHeight × 8B の生盤面バッファ */
  rawCellsBuffer: SharedArrayBuffer | ArrayBuffer;
  /** boardWidth × boardHeight × 4B の WebGL2 RGBA8UI テクスチャ用バッファ */
  gpuTexBuffer: SharedArrayBuffer | ArrayBuffer;
  /** boardWidth × boardHeight × 1B の開発度バッファ */
  devCellsBuffer?: SharedArrayBuffer | ArrayBuffer;
  /** SeqLock 同期用の共有制御バッファ (16B, SAB 有効時のみ) */
  ctrlBuffer?: SharedArrayBuffer;
  rawCells: Uint8Array;
  gpuTex: Uint8Array;
  devCells?: Uint8Array;
  ctrl?: Int32Array;
  /** 非 SAB 環境で rawCells 更新を検知するための単調増加リビジョン */
  fallbackRev?: number;
  /** 地形・領有・中核だけを対象にした割譲判定用の版 */
  geographyRev?: number;
  geographyTerrainRev?: number;
  /** スナップショット再読込（同サイズ地形再生成を含む）を検知するための単調増加リビジョン */
  terrainRev?: number;
}

/** ライブ盤面バッファが現行バッファに対してスナップショットを受理済みか判定する */
export function isLiveBoardBufferReady(
  buf: SharedBoardBuffers | null | undefined
): buf is SharedBoardBuffers {
  return Boolean(buf && (buf.terrainRev ?? 0) > 0);
}

/** SeqLock 書き込み開始（奇数へ遷移） */
export function sabBeginWrite(ctrl?: Int32Array): void {
  if (ctrl) Atomics.add(ctrl, CTRL_SEQ, 1);
}

/** SeqLock 書き込み終了（偶数へ遷移） */
export function sabEndWrite(ctrl?: Int32Array): void {
  if (ctrl) Atomics.add(ctrl, CTRL_SEQ, 1);
}

/** SeqLock の現在シーケンス番号を読み取る（軽量ロード） */
export function sabLoadSeq(ctrl?: Int32Array): number {
  return ctrl ? Atomics.load(ctrl, CTRL_SEQ) : 0;
}

/** SeqLock の現在シーケンス番号を読み取る（弱順序 CPU 向けの終端フェンス兼用） */
export function sabReadSeq(ctrl?: Int32Array): number {
  return ctrl ? Atomics.add(ctrl, CTRL_SEQ, 0) : 0;
}

/** SeqLock リトライ付きスナップショット読み取り（確定した世代番号 seq も同時に返す） */
export function sabTrySnapshotReadWithSeq<T>(
  ctrl: Int32Array | undefined,
  reader: () => T,
  maxRetries = 32
): { ok: true; value: T; seq: number } | { ok: false } {
  if (!ctrl) return { ok: true, value: reader(), seq: 0 };
  const retries = Number.isFinite(maxRetries) ? Math.max(1, Math.floor(maxRetries)) : 32;
  for (let i = 0; i < retries; i++) {
    let seq1 = Atomics.load(ctrl, CTRL_SEQ);
    if ((seq1 & 1) !== 0) {
      // 書き込み中（奇数）の間は軽量スピンで偶数になるのを待つ
      for (let spin = 0; spin < 1024 && (seq1 & 1) !== 0; spin++) {
        seq1 = Atomics.load(ctrl, CTRL_SEQ);
      }
      if ((seq1 & 1) !== 0) continue;
    }
    const value = reader();
    // ARM64 等の弱順序 CPU で先行ロードが seq2 より後方へリオーダリングされるのを防ぐため RMW フェンスを使用
    const seq2 = Atomics.add(ctrl, CTRL_SEQ, 0);
    if (seq1 === seq2) return { ok: true, value, seq: seq1 };
  }
  return { ok: false };
}

/** SeqLock リトライ付きスナップショット読み取り（失敗時は ok: false を返す） */
export function sabTrySnapshotRead<T>(
  ctrl: Int32Array | undefined,
  reader: () => T,
  maxRetries = 32
): { ok: true; value: T } | { ok: false } {
  const res = sabTrySnapshotReadWithSeq(ctrl, reader, maxRetries);
  return res.ok ? { ok: true, value: res.value } : { ok: false };
}

export interface RawSnapshot {
  source: Uint8Array;
  ctrl: Int32Array;
  seq: number;
  data: Uint8Array;
}

/** 同じ盤面の確定済みコピーを次の書き込みまで再利用する。 */
export function readCachedRawSnapshot(
  { ctrl, rawCells }: Pick<SharedBoardBuffers, 'ctrl' | 'rawCells'>,
  ref: { current: RawSnapshot | null }
) {
  if (!ctrl) return { ok: true as const, value: rawCells };
  const seq = sabLoadSeq(ctrl);
  const cached = ref.current;
  if (!(seq & 1) && cached?.source === rawCells && cached.ctrl === ctrl && cached.seq === seq) {
    return { ok: true as const, value: cached.data };
  }
  const data = cached?.data.length === rawCells.length ? cached.data : new Uint8Array(rawCells.length);
  ref.current = null;
  const snap = sabTrySnapshotRead(ctrl, () => {
    const captured = sabLoadSeq(ctrl);
    data.set(rawCells);
    return captured;
  }, 4);
  if (!snap.ok) return snap;
  ref.current = { source: rawCells, ctrl, seq: snap.value, data };
  return { ok: true as const, value: data };
}

/** COOP/COEP 有効環境では SharedArrayBuffer を、非対応環境では ArrayBuffer フォールバックを確保 */
export function createBoardBuffers(
  boardWidth: number,
  boardHeight: number = boardWidth
): SharedBoardBuffers {
  if (
    !Number.isFinite(boardWidth) ||
    !Number.isInteger(boardWidth) ||
    boardWidth < 1 ||
    boardWidth > MAX_BOARD_SIZE ||
    !Number.isFinite(boardHeight) ||
    !Number.isInteger(boardHeight) ||
    boardHeight < 1 ||
    boardHeight > MAX_BOARD_SIZE
  ) {
    throw new RangeError(
      `不正な盤面サイズです: ${boardWidth}x${boardHeight}（各辺 1〜${MAX_BOARD_SIZE} の整数である必要があります）`
    );
  }
  const sabCandidate =
    typeof SharedArrayBuffer !== 'undefined' &&
    typeof self !== 'undefined' &&
    Boolean((self as unknown as { crossOriginIsolated?: boolean }).crossOriginIsolated);

  const total = boardWidth * boardHeight;
  const rawSize = total * CELL_BYTES;
  const gpuSize = total * 4;

  let sabEnabled = false;
  let rawCellsBuffer: ArrayBuffer | SharedArrayBuffer;
  let gpuTexBuffer: ArrayBuffer | SharedArrayBuffer;
  let devCellsBuffer: ArrayBuffer | SharedArrayBuffer;
  let ctrlBuffer: SharedArrayBuffer | undefined;

  if (sabCandidate) {
    try {
      rawCellsBuffer = new SharedArrayBuffer(rawSize);
      gpuTexBuffer = new SharedArrayBuffer(gpuSize);
      devCellsBuffer = new SharedArrayBuffer(Math.ceil(total / 4) * 4 + 4);
      ctrlBuffer = new SharedArrayBuffer(16);
      sabEnabled = true;
    } catch {
      // 共有メモリのみ確保に失敗した場合は非共有 ArrayBuffer へ一度だけフォールバックする
      rawCellsBuffer = new ArrayBuffer(rawSize);
      gpuTexBuffer = new ArrayBuffer(gpuSize);
      devCellsBuffer = new ArrayBuffer(total);
      ctrlBuffer = undefined;
      sabEnabled = false;
    }
  } else {
    rawCellsBuffer = new ArrayBuffer(rawSize);
    gpuTexBuffer = new ArrayBuffer(gpuSize);
    devCellsBuffer = new ArrayBuffer(total);
  }

  const rawCells = new Uint8Array(rawCellsBuffer);
  const gpuTex = new Uint8Array(gpuTexBuffer);
  const devCells = new Uint8Array(devCellsBuffer, 0, total);
  // 方式3Aでは全ゼロが空き陸地となるため、スナップショット受信前の未ロード領域を海センチネルで初期化する
  fillGpuTexWithSea(gpuTex);

  return {
    boardWidth,
    boardHeight,
    sabEnabled,
    rawCellsBuffer,
    gpuTexBuffer,
    devCellsBuffer,
    ctrlBuffer,
    rawCells,
    gpuTex,
    devCells,
    ctrl: ctrlBuffer ? new Int32Array(ctrlBuffer) : undefined,
    fallbackRev: sabEnabled ? undefined : 0,
    terrainRev: 0,
  };
}
