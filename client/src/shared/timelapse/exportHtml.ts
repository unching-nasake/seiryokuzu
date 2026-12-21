import { DEFAULT_GAME_TITLE, TimelapseFrameMeta } from '../protocol';
import {
  MAX_TIMELAPSE_BUNDLE_HEADER_BYTES,
  parseTimelapseBundleHeader,
  uint8ArrayToBase64,
  STANDALONE_TIMELAPSE_FRAME_CLASS,
  STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID,
  STANDALONE_TIMELAPSE_META_ID,
} from './codec';
import {
  resolveInitialActiveCompactPanel,
  ParsedTimelapseBundle,
  StandaloneTimelapseInitialSettings,
  StandaloneTimelapseMeta,
  TimelapseBundleHeader,
} from './types';

/** JSON 文字列をインライン <script> タグへ安全に埋め込むためエスケープする */
export function escapeJsonForInlineScript(json: string): string {
  return json
    .replace(/</g, '\\u003c')
    .replace(/>/g, '\\u003e')
    .replace(/&/g, '\\u0026')
    .replace(/\u2028/g, '\\u2028')
    .replace(/\u2029/g, '\\u2029');
}

/** バンドル済み JS をインライン <script> タグへ安全に埋め込むためエスケープする */
export function escapeJsForInlineScript(js: string): string {
  return js.replace(/<\/(script)/gi, '<\\/$1').replace(/<!--/g, '<\\!--');
}

/** HTML テキストノードへ安全に埋め込むためエスケープする */
function escapeHtmlText(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

/** ダウンロード時の保存ファイル名を生成する */
export function formatTimelapseExportFilename(
  seasonId: number,
  frames: readonly TimelapseFrameMeta[]
): string {
  const sid = Number.isFinite(seasonId) && seasonId > 0 ? Math.floor(seasonId) : 0;
  if (frames.length === 0) {
    return `seiryokuzu-timelapse-s${sid}.html`;
  }
  const firstTick = frames[0].tick_number;
  const lastTick = frames[frames.length - 1].tick_number;
  const tickPart = firstTick === lastTick ? `t${firstTick}` : `t${firstTick}-${lastTick}`;
  return `seiryokuzu-timelapse-s${sid}-${tickPart}.html`;
}

function buildStandaloneTimelapseHtmlPrefix(
  header: TimelapseBundleHeader,
  initialSettings: StandaloneTimelapseInitialSettings
): string {
  const meta: StandaloneTimelapseMeta = {
    version: header.version,
    season_id: header.season_id,
    season_number: header.season_number,
    exported_at: header.exported_at,
    max_layers: header.max_layers,
    assimilation_required_ticks: header.assimilation_required_ticks,
    factions: header.factions,
    ...(header.alliance_history && header.alliance_history.length > 0
      ? { alliance_history: header.alliance_history }
      : {}),
    frames: header.frames.map(
      ({
        id,
        tick_number,
        board_width,
        board_height,
        created_at,
        encoding,
        keyframe_id,
        content_hash,
        max_layers,
        assimilation_required_ticks,
        last_event_id,
      }) => ({
        id,
        tick_number,
        board_width,
        board_height,
        created_at,
        encoding,
        keyframe_id,
        ...(content_hash !== undefined ? { content_hash } : {}),
        ...(max_layers !== undefined ? { max_layers } : {}),
        ...(assimilation_required_ticks !== undefined ? { assimilation_required_ticks } : {}),
        ...(last_event_id !== undefined ? { last_event_id } : {}),
      })
    ),
    ...(header.diplomacy_snapshots && header.diplomacy_snapshots.length > 0
      ? { diplomacy_snapshots: header.diplomacy_snapshots }
      : {}),
    ...(header.events && header.events.length > 0 ? { events: header.events } : {}),
    initial_settings: {
      overlayMode: initialSettings.overlayMode,
      showFactionNames: Boolean(initialSettings.showFactionNames),
      ...(initialSettings.showLeaderboard !== undefined
        ? { showLeaderboard: Boolean(initialSettings.showLeaderboard) }
        : {}),
      ...(initialSettings.showWarLines !== undefined
        ? { showWarLines: Boolean(initialSettings.showWarLines) }
        : {}),
      ...(initialSettings.showEventLog !== undefined
        ? { showEventLog: Boolean(initialSettings.showEventLog) }
        : {}),
      ...(initialSettings.activeCompactPanel !== undefined
        ? { activeCompactPanel: resolveInitialActiveCompactPanel(initialSettings.activeCompactPanel) }
        : {}),
    },
  };

  const safeMetaJson = escapeJsonForInlineScript(JSON.stringify(meta));
  const seasonNumber = header.season_number ?? header.season_id;
  const seasonLabel = Number.isFinite(seasonNumber) ? `Season #${seasonNumber}` : 'Timelapse';
  const gameTitle = escapeHtmlText(initialSettings.gameTitle?.trim() || DEFAULT_GAME_TITLE);

  return (
    '<!doctype html>\n<html lang="ja">\n<head>\n<meta charset="UTF-8" />\n' +
    '<meta name="viewport" content="width=device-width, initial-scale=1.0, viewport-fit=cover" />\n' +
    `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; worker-src blob:; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'none'; form-action 'none'; base-uri 'none'" />\n` +
    `<title>${gameTitle} タイムラプス (${seasonLabel})</title>\n` +
    '</head>\n<body>\n<div id="app"></div>\n' +
    `<script id="${STANDALONE_TIMELAPSE_META_ID}" type="application/json">` +
    safeMetaJson +
    '</script>\n'
  );
}

/** 分割フレーム要素形式に対応したスタンドアロンビューアの識別マーカー */
export const STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER = 'seiryokuzu-timelapse-split-v2';

/** 旧単一スクリプト要素形式で安全に開けるBase64文字数の上限（V8単一文字列上限より十分に低い値） */
export const MAX_LEGACY_STANDALONE_FRAMES_CHARS = 256 * 1024 * 1024;

/** 取得したスタンドアロンビューアが分割フレーム要素形式に対応しているか判定する */
export function viewerSupportsSplitTimelapseFormat(viewerScriptJs: string): boolean {
  return viewerScriptJs.includes(STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER);
}

const STANDALONE_FRAME_TAG_OPEN = `<script class="${STANDALONE_TIMELAPSE_FRAME_CLASS}" type="text/plain">`;
const STANDALONE_FRAME_TAG_CLOSE = '</script>\n';
const LEGACY_STANDALONE_FRAMES_TAG_OPEN = `<script id="${STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID}" type="text/plain">`;
const LEGACY_STANDALONE_FRAMES_TAG_CLOSE = '</script>\n';

export type StandaloneTimelapseHtmlFormat = 'split' | 'legacy';

export interface BuildStandaloneTimelapseHtmlOptions {
  format?: StandaloneTimelapseHtmlFormat;
  maxLegacyFramesChars?: number;
}

function buildStandaloneTimelapseHtmlSuffix(viewerScriptJs: string): string {
  return `<script>${escapeJsForInlineScript(viewerScriptJs)}</script>\n</body>\n</html>\n`;
}

/** 単一のオフライン自己完結タイムラプス HTML の Blob を構築する */
export function buildStandaloneTimelapseHtml(
  bundle: ParsedTimelapseBundle,
  viewerScriptJs: string,
  initialSettings: StandaloneTimelapseInitialSettings,
  options: BuildStandaloneTimelapseHtmlOptions = {}
): Blob {
  const { header, frameGzList } = bundle;
  const format = options.format ?? 'split';
  const maxLegacyChars = options.maxLegacyFramesChars ?? MAX_LEGACY_STANDALONE_FRAMES_CHARS;
  const parts: BlobPart[] = [buildStandaloneTimelapseHtmlPrefix(header, initialSettings)];

  if (format === 'legacy') {
    parts.push(LEGACY_STANDALONE_FRAMES_TAG_OPEN);
    let legacyChars = 0;
    for (let i = 0; i < frameGzList.length; i++) {
      if (!frameGzList[i] || frameGzList[i].byteLength === 0) {
        throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
      }
      const b64 = uint8ArrayToBase64(frameGzList[i]);
      legacyChars += b64.length + (i > 0 ? 1 : 0);
      if (legacyChars > maxLegacyChars) {
        throw new Error(
          'ローカル再生ビューアが旧版のため大容量タイムラプスを保存できません。ページを再読み込みしてからやり直してください'
        );
      }
      if (i > 0) parts.push('\n');
      parts.push(b64);
    }
    parts.push(LEGACY_STANDALONE_FRAMES_TAG_CLOSE);
  } else {
    for (let i = 0; i < frameGzList.length; i++) {
      if (!frameGzList[i] || frameGzList[i].byteLength === 0) {
        throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
      }
      parts.push(STANDALONE_FRAME_TAG_OPEN);
      parts.push(uint8ArrayToBase64(frameGzList[i]));
      parts.push(STANDALONE_FRAME_TAG_CLOSE);
    }
  }

  parts.push(buildStandaloneTimelapseHtmlSuffix(viewerScriptJs));

  return new Blob(parts, { type: 'text/html;charset=utf-8' });
}

export interface StreamTimelapseHtmlOptions extends BuildStandaloneTimelapseHtmlOptions {
  expectedSeasonId?: number;
  totalBytes?: number;
  onProgress?: (pct: number | null) => void;
  signal?: AbortSignal;
}

class StreamByteQueue {
  private chunks: Uint8Array[] = [];
  private headOffset = 0;
  bufferedBytes = 0;

  push(chunk: Uint8Array): void {
    if (chunk.byteLength === 0) return;
    this.chunks.push(chunk);
    this.bufferedBytes += chunk.byteLength;
  }

  consume(n: number): Uint8Array {
    if (n === 0) return new Uint8Array(0);
    const first = this.chunks[0];
    const firstAvail = first.byteLength - this.headOffset;
    if (firstAvail >= n) {
      const view = first.subarray(this.headOffset, this.headOffset + n);
      this.headOffset += n;
      this.bufferedBytes -= n;
      if (this.headOffset >= first.byteLength) {
        this.chunks.shift();
        this.headOffset = 0;
      }
      return view;
    }

    const out = new Uint8Array(n);
    let written = 0;
    while (written < n) {
      const cur = this.chunks[0];
      const avail = cur.byteLength - this.headOffset;
      const take = Math.min(avail, n - written);
      out.set(cur.subarray(this.headOffset, this.headOffset + take), written);
      written += take;
      this.headOffset += take;
      this.bufferedBytes -= take;
      if (this.headOffset >= cur.byteLength) {
        this.chunks.shift();
        this.headOffset = 0;
      }
    }
    return out;
  }
}

function createAbortError(): DOMException {
  return new DOMException('Aborted', 'AbortError');
}

function yieldToEventLoop(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
}

/** TLB1 バイナリストリームを逐次パース・非同期 Base64 変換しながらオフライン HTML の Blob を構築する */
export async function buildStandaloneTimelapseHtmlFromStream(
  stream: ReadableStream<Uint8Array>,
  viewerScriptJs: string,
  initialSettings: StandaloneTimelapseInitialSettings,
  options: StreamTimelapseHtmlOptions = {}
): Promise<{ header: TimelapseBundleHeader; blob: Blob }> {
  const {
    totalBytes = 0,
    onProgress,
    signal,
    format = 'split',
    maxLegacyFramesChars = MAX_LEGACY_STANDALONE_FRAMES_CHARS,
  } = options;
  const reader = stream.getReader();
  const queue = new StreamByteQueue();
  // 読み取り中にも中断可能にし、転送元の後始末が止まっても保存操作を解除する。
  const cancelRead = () => { void reader.cancel().catch(() => {}); };
  signal?.addEventListener('abort', cancelRead, { once: true });
  let receivedBytes = 0;
  let streamDone = false;

  const throwIfAborted = () => {
    if (signal?.aborted) {
      throw createAbortError();
    }
  };

  const readExact = async (n: number): Promise<Uint8Array | null> => {
    while (queue.bufferedBytes < n) {
      throwIfAborted();
      if (streamDone) return null;
      const { done, value } = await reader.read();
      throwIfAborted();
      if (done) {
        streamDone = true;
        break;
      }
      if (value && value.byteLength > 0) {
        queue.push(value);
        receivedBytes += value.byteLength;
        if (totalBytes > 0 && onProgress) {
          onProgress(Math.min(100, Math.round((receivedBytes / totalBytes) * 100)));
        }
      }
    }
    if (queue.bufferedBytes < n) return null;
    return queue.consume(n);
  };

  try {
    const prefix = await readExact(8);
    if (!prefix) {
      throw new Error('タイムラプスバンドルのサイズが不正です');
    }
    if (
      prefix[0] !== 0x54 || // T
      prefix[1] !== 0x4c || // L
      prefix[2] !== 0x42 || // B
      prefix[3] !== 0x31 // 1
    ) {
      throw new Error('タイムラプスバンドルの形式ヘッダが不正です');
    }

    const headerLen = new DataView(prefix.buffer, prefix.byteOffset, 8).getUint32(4, true);
    if (headerLen === 0 || headerLen > MAX_TIMELAPSE_BUNDLE_HEADER_BYTES) {
      throw new Error('タイムラプスバンドルのヘッダ長が不正です');
    }

    const headerBytes = await readExact(headerLen);
    if (!headerBytes) {
      throw new Error('タイムラプスバンドルのヘッダ長が不正です');
    }
    const header = parseTimelapseBundleHeader(headerBytes, options.expectedSeasonId);

    const blobParts: BlobPart[] = [buildStandaloneTimelapseHtmlPrefix(header, initialSettings)];
    if (format === 'legacy') {
      blobParts.push(LEGACY_STANDALONE_FRAMES_TAG_OPEN);
    }
    let pendingStrings: string[] = [];
    let pendingChars = 0;
    let legacyTotalChars = 0;
    const BLOB_FLUSH_CHARS = 4 * 1024 * 1024;
    const YIELD_INTERVAL_MS = 12;
    let lastYieldAt = Date.now();

    for (let i = 0; i < header.frames.length; i++) {
      throwIfAborted();
      const frameBytes = await readExact(header.frames[i].gz_len);
      if (!frameBytes) {
        throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
      }
      const b64 = uint8ArrayToBase64(frameBytes);
      if (format === 'legacy') {
        const sep = i > 0 ? '\n' : '';
        legacyTotalChars += sep.length + b64.length;
        if (legacyTotalChars > maxLegacyFramesChars) {
          throw new Error(
            'ローカル再生ビューアが旧版のため大容量タイムラプスを保存できません。ページを再読み込みしてからやり直してください'
          );
        }
        if (sep) pendingStrings.push(sep);
        pendingStrings.push(b64);
        pendingChars += sep.length + b64.length;
      } else {
        pendingStrings.push(STANDALONE_FRAME_TAG_OPEN, b64, STANDALONE_FRAME_TAG_CLOSE);
        pendingChars +=
          STANDALONE_FRAME_TAG_OPEN.length + b64.length + STANDALONE_FRAME_TAG_CLOSE.length;
      }

      if (pendingChars >= BLOB_FLUSH_CHARS) {
        blobParts.push(new Blob(pendingStrings));
        pendingStrings = [];
        pendingChars = 0;
      }

      const now = Date.now();
      if (now - lastYieldAt >= YIELD_INTERVAL_MS) {
        await yieldToEventLoop();
        lastYieldAt = Date.now();
      }
    }

    if (queue.bufferedBytes > 0) {
      throw new Error('タイムラプスバンドルの総データ長が一致しません');
    }
    while (!streamDone) {
      throwIfAborted();
      const { done, value } = await reader.read();
      throwIfAborted();
      if (done) {
        streamDone = true;
        break;
      }
      if (value && value.byteLength > 0) {
        throw new Error('タイムラプスバンドルの総データ長が一致しません');
      }
    }

    if (pendingStrings.length > 0) {
      blobParts.push(new Blob(pendingStrings));
    }
    if (format === 'legacy') {
      blobParts.push(LEGACY_STANDALONE_FRAMES_TAG_CLOSE);
    }
    blobParts.push(buildStandaloneTimelapseHtmlSuffix(viewerScriptJs));

    return { header, blob: new Blob(blobParts, { type: 'text/html;charset=utf-8' }) };
  } catch (err) {
    cancelRead();
    throwIfAborted();
    throw err;
  } finally {
    signal?.removeEventListener('abort', cancelRead);
    reader.releaseLock();
  }
}
