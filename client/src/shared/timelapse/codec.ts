import { CELL_BYTES, TimelapseFrameMeta } from '../protocol';
import { MAX_BOARD_SIZE } from '../sab';
import {
  ParsedTimelapseBundle,
  StandaloneTimelapseFrameMeta,
  StandaloneTimelapseMeta,
  TimelapseBundleHeader,
} from './types';

function resolveFrameDimensions(frame: Pick<TimelapseFrameMeta, 'board_width' | 'board_height'>): {
  boardWidth: number;
  boardHeight: number;
} {
  const boardWidth = frame.board_width;
  const boardHeight = frame.board_height;
  return { boardWidth, boardHeight };
}

// サーバーの通常再生・HTML 書き出しと共通の上限。
const MAX_TIMELAPSE_DELTA_CHAIN_LEN = 128;
const MAX_TIMELAPSE_BUNDLE_GZ_BYTES = 512 * 1024 * 1024;

function validateFrameEncodingMeta(
  frames: readonly StandaloneTimelapseFrameMeta[],
  index: number,
  lastKeyframeIndex: number
): number {
  const frame = frames[index];
  const { boardWidth, boardHeight } = frame
    ? resolveFrameDimensions(frame)
    : { boardWidth: 0, boardHeight: 0 };
  if (
    !frame ||
    !Number.isSafeInteger(frame.id) ||
    frame.id <= (index > 0 ? frames[index - 1].id : 0) ||
    !Number.isInteger(boardWidth) ||
    boardWidth <= 0 ||
    boardWidth > MAX_BOARD_SIZE ||
    !Number.isInteger(boardHeight) ||
    boardHeight <= 0 ||
    boardHeight > MAX_BOARD_SIZE
  ) {
    throw new Error(`タイムラプスフレーム #${index + 1} のメタデータが不正です`);
  }
  const enc = frame.encoding;
  if (enc !== 0 && enc !== 1) {
    throw new Error(`タイムラプスフレーム #${index + 1} のエンコード形式が不正です`);
  }
  if (enc === 0) {
    return index;
  }
  const lastKeyframe = frames[lastKeyframeIndex];
  if (
    !lastKeyframe ||
    frame.keyframe_id !== lastKeyframe.id ||
    boardWidth !== lastKeyframe.board_width ||
    boardHeight !== lastKeyframe.board_height
  ) {
    throw new Error(`タイムラプス差分フレーム #${index + 1} のキーフレーム参照が不正です`);
  }
  if (index - lastKeyframeIndex > MAX_TIMELAPSE_DELTA_CHAIN_LEN) {
    throw new Error(`タイムラプス差分フレーム #${index + 1} の連続数が上限を超えています`);
  }
  return lastKeyframeIndex;
}

/** サーバー側 TLD1 / TLD2 変更セル差分ペイロードを盤面生バイト列へインプレース適用する */
export function applyTimelapseDelta(
  raw: Uint8Array,
  deltaBytes: Uint8Array,
  boardWidth: number,
  boardHeight: number = boardWidth,
  expectedDeltaSeq?: number
): void {
  const totalCells = boardWidth * boardHeight;
  const expectedRawLen = totalCells * CELL_BYTES;
  if (
    !Number.isInteger(boardWidth) ||
    boardWidth <= 0 ||
    boardWidth > MAX_BOARD_SIZE ||
    !Number.isInteger(boardHeight) ||
    boardHeight <= 0 ||
    boardHeight > MAX_BOARD_SIZE ||
    raw.byteLength !== expectedRawLen
  ) {
    throw new Error('タイムラプス盤面バッファのサイズが不正です');
  }
  if (deltaBytes.byteLength < 8) {
    throw new Error('タイムラプス差分ヘッダが不足しています');
  }
  const isTld1 =
    deltaBytes[0] === 0x54 && // T
    deltaBytes[1] === 0x4c && // L
    deltaBytes[2] === 0x44 && // D
    deltaBytes[3] === 0x31; // 1
  const isTld2 =
    deltaBytes[0] === 0x54 && // T
    deltaBytes[1] === 0x4c && // L
    deltaBytes[2] === 0x44 && // D
    deltaBytes[3] === 0x32; // 2
  if (!isTld1 && !isTld2) {
    throw new Error('タイムラプス差分の形式ヘッダが不正です');
  }

  const view = new DataView(deltaBytes.buffer, deltaBytes.byteOffset, deltaBytes.byteLength);
  let headerBytes = 8;
  let count: number;
  if (isTld2) {
    if (deltaBytes.byteLength < 12) {
      throw new Error('タイムラプス差分ヘッダが不足しています');
    }
    const deltaSeq = view.getUint32(4, true);
    if (deltaSeq === 0) {
      throw new Error('タイムラプス差分の連番が不正です');
    }
    if (expectedDeltaSeq !== undefined && deltaSeq !== expectedDeltaSeq) {
      throw new Error(
        `タイムラプス差分フレームの欠損を検出しました (期待連番: ${expectedDeltaSeq}, 実際: ${deltaSeq})`
      );
    }
    headerBytes = 12;
    count = view.getUint32(8, true);
  } else {
    count = view.getUint32(4, true);
  }
  if (count > totalCells) {
    throw new Error('タイムラプス差分の変更セル数が盤面サイズを超えています');
  }
  const expectedDeltaLen = headerBytes + count * (4 + CELL_BYTES);
  if (deltaBytes.byteLength !== expectedDeltaLen) {
    throw new Error('タイムラプス差分のデータ長が一致しません');
  }

  const indicesOff = headerBytes;
  const cellsOff = headerBytes + count * 4;
  let cellIdx = 0;

  for (let i = 0; i < count; i++) {
    const step = view.getUint32(indicesOff + i * 4, true);
    if (i === 0) {
      cellIdx = step;
    } else {
      if (step === 0) {
        throw new Error('タイムラプス差分のインデックス順序が不正です');
      }
      cellIdx += step;
    }
    if (cellIdx >= totalCells) {
      throw new Error('タイムラプス差分のセルインデックスが盤面範囲外です');
    }
    const dstOff = cellIdx * CELL_BYTES;
    const srcOff = cellsOff + i * CELL_BYTES;
    raw.set(deltaBytes.subarray(srcOff, srcOff + CELL_BYTES), dstOff);
  }
}

/** TLB1 ヘッダ JSON バイト列を検証付きでパースする */
export function parseTimelapseBundleHeader(headerBytes: Uint8Array, expectedSeasonId?: number): TimelapseBundleHeader {
  const headerText = new TextDecoder('utf-8', { fatal: true }).decode(headerBytes);
  let parsedHeader: unknown;
  try {
    parsedHeader = JSON.parse(headerText);
  } catch {
    throw new Error('タイムラプスバンドルのメタデータ解析に失敗しました');
  }

  const version = (parsedHeader as TimelapseBundleHeader | null)?.version;
  if (
    !parsedHeader ||
    typeof parsedHeader !== 'object' ||
    version !== 2 ||
    !Array.isArray((parsedHeader as TimelapseBundleHeader).frames) ||
    !Array.isArray((parsedHeader as TimelapseBundleHeader).factions)
  ) {
    throw new Error('対応していないタイムラプスバンドル形式です');
  }

  const header = parsedHeader as TimelapseBundleHeader;
  if (expectedSeasonId !== undefined && header.season_id !== expectedSeasonId) {
    throw new Error('タイムラプスの保存データが選択したシーズンと一致しません');
  }
  if (header.frames.length === 0) {
    throw new Error('タイムラプスフレームが含まれていません');
  }
  let lastKeyframeIndex = -1;
  let totalBytes = 0;
  for (let i = 0; i < header.frames.length; i++) {
    const f = header.frames[i];
    if (!f || !Number.isSafeInteger(f.gz_len) || f.gz_len <= 0) {
      throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
    }
    totalBytes += f.gz_len;
    if (totalBytes > MAX_TIMELAPSE_BUNDLE_GZ_BYTES) {
      throw new Error('タイムラプスバンドルの圧縮データが上限（512 MiB）を超えています');
    }
    lastKeyframeIndex = validateFrameEncodingMeta(header.frames, i, lastKeyframeIndex);
  }
  return header;
}

/** TLB1 バイナリバンドル (v2) を検証付きでパースする */
export function parseTimelapseBundle(buf: ArrayBuffer, expectedSeasonId?: number): ParsedTimelapseBundle {
  const bytes = new Uint8Array(buf);
  if (bytes.byteLength < 8) {
    throw new Error('タイムラプスバンドルのサイズが不正です');
  }
  if (
    bytes[0] !== 0x54 || // T
    bytes[1] !== 0x4c || // L
    bytes[2] !== 0x42 || // B
    bytes[3] !== 0x31 // 1
  ) {
    throw new Error('タイムラプスバンドルの形式ヘッダが不正です');
  }

  const view = new DataView(buf);
  const headerLen = view.getUint32(4, true);
  if (headerLen === 0 || headerLen > MAX_TIMELAPSE_BUNDLE_HEADER_BYTES || 8 + headerLen > bytes.byteLength) {
    throw new Error('タイムラプスバンドルのヘッダ長が不正です');
  }

  const header = parseTimelapseBundleHeader(bytes.subarray(8, 8 + headerLen), expectedSeasonId);

  let offset = 8 + headerLen;
  const frameGzList: Uint8Array[] = [];
  for (let i = 0; i < header.frames.length; i++) {
    const f = header.frames[i];
    if (offset + f.gz_len > bytes.byteLength) {
      throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
    }
    frameGzList.push(bytes.subarray(offset, offset + f.gz_len));
    offset += f.gz_len;
  }

  if (offset !== bytes.byteLength) {
    throw new Error('タイムラプスバンドルの総データ長が一致しません');
  }

  return { header, frameGzList };
}

/** Uint8Array をスタック上限に配慮しつつ Base64 文字列へ変換する */
export function uint8ArrayToBase64(bytes: Uint8Array): string {
  const CHUNK_SIZE = 0x4000;
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += CHUNK_SIZE) {
    const slice = bytes.subarray(i, Math.min(i + CHUNK_SIZE, bytes.length));
    chunks.push(String.fromCharCode(...slice));
  }
  return btoa(chunks.join(''));
}

/** Base64 文字列を Uint8Array へデコードする */
export function base64ToUint8Array(b64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

/** タイムラプス gzip 展開時の安全上限バイト数（最大盤面 2048×2048×8B=32MiB に余裕を持たせた 64 MiB） */
const MAX_TIMELAPSE_DECOMPRESSED_BYTES = 64 * 1024 * 1024;
/** タイムラプスバンドルのヘッダ JSON サイズ上限（64 MiB） */
export const MAX_TIMELAPSE_BUNDLE_HEADER_BYTES = 64 * 1024 * 1024;
const TIMELAPSE_HASH_HEADER_BYTES = 12;

/** gzip 圧縮されたバイト列を DecompressionStream で上限付き展開する */
export async function decompressGzipBytes(
  gzBytes: Uint8Array<ArrayBuffer>,
  maxOutputBytes = MAX_TIMELAPSE_DECOMPRESSED_BYTES,
  reserveHashHeader = false
): Promise<Uint8Array> {
  if (typeof DecompressionStream === 'undefined') {
    throw new Error('お使いのブラウザは DecompressionStream (gzip) に対応していません');
  }
  const ds = new DecompressionStream('gzip');
  const stream = new Blob([gzBytes]).stream().pipeThrough(ds);
  const reader = stream.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value || value.byteLength === 0) continue;
      total += value.byteLength;
      if (total > maxOutputBytes) {
        await reader.cancel();
        throw new Error('タイムラプスデータの展開サイズが上限を超えています');
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }
  // 差分の適用後も同じ領域でハッシュ計算できるよう、全量の展開時にだけヘッダ分を確保する。
  const prefix = reserveHashHeader ? TIMELAPSE_HASH_HEADER_BYTES : 0;
  const out = new Uint8Array(total + prefix).subarray(prefix);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

export const STANDALONE_TIMELAPSE_META_ID = 'seiryokuzu-timelapse-meta';
export const STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID = 'seiryokuzu-timelapse-frames';
export const STANDALONE_TIMELAPSE_FRAME_CLASS = 'seiryokuzu-timelapse-frame';

/** スタンドアロン HTML に埋め込まれたメタデータ JSON と Base64 フレーム一覧を検証・解析する (v2 対応) */
export function parseStandaloneTimelapseEmbedded(
  metaText: string,
  framesSource: string | Iterable<string>
): { meta: StandaloneTimelapseMeta; frameBase64List: string[] } {
  const meta = JSON.parse(metaText || '{}') as StandaloneTimelapseMeta;
  if (
    !meta ||
    meta.version !== 2 ||
    !Array.isArray(meta.factions) ||
    !Array.isArray(meta.frames) ||
    meta.frames.length === 0
  ) {
    throw new Error('タイムラプスのメタデータが不正です');
  }
  let lastKeyframeIndex = -1;
  for (let i = 0; i < meta.frames.length; i++) {
    lastKeyframeIndex = validateFrameEncodingMeta(meta.frames, i, lastKeyframeIndex);
  }
  const frameBase64List: string[] = [];
  if (typeof framesSource === 'string') {
    // 旧形式: split().map().filter() による中間配列生成を避け、単一パスで行を切り出す
    let pos = 0;
    const len = framesSource.length;
    while (pos < len) {
      const nl = framesSource.indexOf('\n', pos);
      const end = nl === -1 ? len : nl;
      const trimmed = framesSource.slice(pos, end).trim();
      if (trimmed.length > 0) {
        frameBase64List.push(trimmed);
      }
      pos = nl === -1 ? len : nl + 1;
    }
  } else {
    // 新形式: フレーム単位に分割された要素を連結せず個別に読み取る
    for (const rawFrame of framesSource) {
      const trimmed = rawFrame.trim();
      if (trimmed.length === 0) {
        throw new Error(
          `タイムラプスフレーム #${frameBase64List.length + 1} のデータが破損または不完全です`
        );
      }
      frameBase64List.push(trimmed);
    }
  }
  if (frameBase64List.length !== meta.frames.length) {
    const missingPos = Math.min(frameBase64List.length, meta.frames.length) + 1;
    throw new Error(
      `タイムラプスフレーム数とデータの整合性が一致しません（#${missingPos} 付近で破損または欠落: 期待 ${meta.frames.length} 件 / 実際 ${frameBase64List.length} 件）`
    );
  }
  return { meta, frameBase64List };
}

export interface EmbeddedTimelapseTextElement {
  textContent: string | null;
}

export interface EmbeddedTimelapseDocumentLike {
  getElementById(id: string): EmbeddedTimelapseTextElement | null;
  querySelectorAll(selector: string): ArrayLike<EmbeddedTimelapseTextElement>;
}

/** DOM からスタンドアロン HTML 埋め込みデータ（新形式のフレーム分割要素・旧形式の単一要素両対応）を読み込み、DOM テキストを解放する */
export function loadStandaloneTimelapseFromDocument(
  doc: EmbeddedTimelapseDocumentLike
): { meta: StandaloneTimelapseMeta; frameBase64List: string[] } {
  const metaEl = doc.getElementById(STANDALONE_TIMELAPSE_META_ID);
  if (!metaEl) {
    throw new Error('埋め込みタイムラプスデータが見つかりません');
  }
  const metaText = metaEl.textContent ?? '';
  const frameEls = doc.querySelectorAll(`script.${STANDALONE_TIMELAPSE_FRAME_CLASS}`);
  if (frameEls.length > 0) {
    const rawFrames: string[] = new Array(frameEls.length);
    for (let i = 0; i < frameEls.length; i++) {
      const el = frameEls[i];
      rawFrames[i] = el.textContent ?? '';
      // 巨大な Base64 テキストノードを DOM から解放して再生中の常駐メモリを削減する
      el.textContent = '';
    }
    return parseStandaloneTimelapseEmbedded(metaText, rawFrames);
  }
  const legacyFramesEl = doc.getElementById(STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID);
  if (!legacyFramesEl) {
    throw new Error('埋め込みタイムラプスデータが見つかりません');
  }
  const parsed = parseStandaloneTimelapseEmbedded(metaText, legacyFramesEl.textContent ?? '');
  legacyFramesEl.textContent = '';
  return parsed;
}

export interface ReconstructedTimelapseRaw {
  frameIndex: number;
  frameId: number;
  keyframeId: number;
  boardWidth: number;
  boardHeight: number;
  raw: Uint8Array;
}

export type DecompressGzipFn = (
  gzBytes: Uint8Array<ArrayBuffer>, maxOutputBytes: number, reserveHashHeader?: boolean
) => Promise<Uint8Array>;

/** キーフレームと TLD1 差分チェインからフレームの生盤面バイト列をインクリメンタルに復元する */
export class TimelapseFrameReconstructor {
  private readonly frames: readonly StandaloneTimelapseFrameMeta[];
  private readonly frameBase64List: readonly string[];
  private readonly decompress: DecompressGzipFn;
  private readonly frameIdToIndex: Map<number, number>;
  private current: ReconstructedTimelapseRaw | null = null;

  constructor(
    frames: readonly StandaloneTimelapseFrameMeta[],
    frameBase64List: readonly string[],
    decompress: DecompressGzipFn = decompressGzipBytes
  ) {
    this.frames = frames;
    this.frameBase64List = frameBase64List;
    this.decompress = decompress;
    this.frameIdToIndex = new Map();
    let lastKeyframeIndex = -1;
    for (let i = 0; i < frames.length; i++) {
      lastKeyframeIndex = validateFrameEncodingMeta(frames, i, lastKeyframeIndex);
      if (lastKeyframeIndex === i) this.frameIdToIndex.set(frames[i].id, i);
    }
  }

  getCurrent(): ReconstructedTimelapseRaw | null {
    return this.current;
  }

  async reconstructAt(
    targetIdx: number,
    isCancelled?: () => boolean
  ): Promise<Uint8Array | null> {
    const raw = await this.decodeAt(targetIdx, isCancelled);
    if (!raw || isCancelled?.()) return null;
    const frame = this.frames[targetIdx];
    const expected = frame.content_hash;
    // 旧録画と Web Crypto を使えない環境では従来の形式・長さ検証で再生する。
    if (!expected?.startsWith('r1:') || !globalThis.crypto?.subtle) return raw;

    // シークの途中は検証せず、表示する盤面だけをサーバーと同じ TLF1 形式で照合する。
    const decoded = this.current;
    const bytes = this.decompress === decompressGzipBytes && raw.byteOffset === TIMELAPSE_HASH_HEADER_BYTES && raw.buffer instanceof ArrayBuffer
      ? new Uint8Array(raw.buffer)
      : new Uint8Array(raw.length + TIMELAPSE_HASH_HEADER_BYTES);
    if (bytes.buffer !== raw.buffer) bytes.set(raw, TIMELAPSE_HASH_HEADER_BYTES);
    bytes.set([0x54, 0x4c, 0x46, 0x31]);
    const fields = new DataView(bytes.buffer);
    fields.setUint32(4, frame.board_width, true);
    fields.setUint32(8, frame.board_height, true);
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
    if (isCancelled?.() || this.current !== decoded) return null;
    const actual = 'r1:' + Array.from(digest.subarray(0, 16), b => b.toString(16).padStart(2, '0')).join('');
    if (actual !== expected) {
      this.current = null;
      throw new Error(`タイムラプスフレーム #${targetIdx + 1} の復元内容が保存時と一致しません`);
    }
    return raw;
  }

  private async decodeAt(
    targetIdx: number,
    isCancelled?: () => boolean
  ): Promise<Uint8Array | null> {
    if (isCancelled?.()) return null;
    const targetMeta = this.frames[targetIdx];
    const targetB64 = this.frameBase64List[targetIdx];
    if (!targetMeta || !targetB64) {
      throw new Error('対象フレームのデータが見つかりません');
    }
    const { boardWidth: bw, boardHeight: bh } = resolveFrameDimensions(targetMeta);
    const expectedLen = bw * bh * CELL_BYTES;
    const enc = targetMeta.encoding;

    if (enc === 0) {
      const cur = this.current;
      if (cur && cur.frameIndex === targetIdx && cur.frameId === targetMeta.id) {
        return cur.raw;
      }
      const gzBytes = base64ToUint8Array(targetB64);
      const raw = await this.decompress(gzBytes, expectedLen, true);
      if (isCancelled?.()) return null;
      if (raw.byteLength !== expectedLen) {
        throw new Error('フレームのデータサイズが盤面サイズと一致しません');
      }
      this.current = {
        frameIndex: targetIdx,
        frameId: targetMeta.id,
        keyframeId: targetMeta.id,
        boardWidth: bw,
        boardHeight: bh,
        raw,
      };
      return raw;
    }

    const kfId = targetMeta.keyframe_id;
    if (!kfId) {
      throw new Error('差分フレームの基準キーフレームIDが不足しています');
    }
    const kfIdx = this.frameIdToIndex.get(kfId);
    if (kfIdx === undefined || kfIdx >= targetIdx) {
      throw new Error('差分フレームの基準キーフレームが見つかりません');
    }
    const kfMeta = this.frames[kfIdx];
    const kfDims = kfMeta ? resolveFrameDimensions(kfMeta) : null;
    if (
      !kfMeta ||
      kfMeta.encoding !== 0 ||
      !kfDims ||
      kfDims.boardWidth !== bw ||
      kfDims.boardHeight !== bh
    ) {
      throw new Error('差分フレームの基準キーフレーム形式が不正です');
    }

    let workRaw: Uint8Array;
    let startIdx: number;
    const cur = this.current;
    if (
      cur &&
      cur.keyframeId === kfId &&
      cur.boardWidth === bw &&
      cur.boardHeight === bh &&
      cur.frameIndex >= kfIdx &&
      cur.frameIndex <= targetIdx
    ) {
      if (cur.frameIndex === targetIdx && cur.frameId === targetMeta.id) {
        return cur.raw;
      }
      workRaw = cur.raw;
      startIdx = cur.frameIndex + 1;
    } else {
      const kfB64 = this.frameBase64List[kfIdx];
      if (!kfB64) {
        throw new Error('基準キーフレームのデータが見つかりません');
      }
      const kfRaw = await this.decompress(base64ToUint8Array(kfB64), expectedLen, true);
      if (isCancelled?.()) return null;
      if (kfRaw.byteLength !== expectedLen) {
        throw new Error('基準キーフレームのデータサイズが盤面サイズと一致しません');
      }
      this.current = {
        frameIndex: kfIdx,
        frameId: kfMeta.id,
        keyframeId: kfId,
        boardWidth: bw,
        boardHeight: bh,
        raw: kfRaw,
      };
      workRaw = kfRaw;
      startIdx = kfIdx + 1;
    }

    for (let i = startIdx; i <= targetIdx; i++) {
      const stepMeta = this.frames[i];
      const stepB64 = this.frameBase64List[i];
      const stepDims = stepMeta ? resolveFrameDimensions(stepMeta) : null;
      if (
        !stepMeta ||
        !stepB64 ||
        stepMeta.encoding !== 1 ||
        stepMeta.keyframe_id !== kfId ||
        !stepDims ||
        stepDims.boardWidth !== bw ||
        stepDims.boardHeight !== bh
      ) {
        throw new Error('差分フレームチェインの整合性が一致しません');
      }
      // TLD2 の 12 バイトヘッダと全セル分の位置・内容が最大。
      const deltaBytes = await this.decompress(base64ToUint8Array(stepB64), 12 + bw * bh * (4 + CELL_BYTES));
      if (isCancelled?.()) return null;
      // 適用途中の失敗で部分更新済みバッファが正常フレームとして再利用されないよう先に無効化する
      this.current = null;
      applyTimelapseDelta(workRaw, deltaBytes, bw, bh, i - kfIdx);
      this.current = {
        frameIndex: i,
        frameId: stepMeta.id,
        keyframeId: kfId,
        boardWidth: bw,
        boardHeight: bh,
        raw: workRaw,
      };
    }

    return workRaw;
  }
}

