import { describe, expect, it } from 'vitest';
import { CELL_BYTES, packAllCellsToRgba8ui } from './protocol';
import {
  applyTimelapseDelta,
  base64ToUint8Array,
  buildStandaloneTimelapseHtml,
  buildStandaloneTimelapseHtmlFromStream,
  buildTimelapseAllianceLeaderboardRows,
  buildTimelapseLeaderboardRows,
  computeTimelapseLeaderboardFromGpu,
  createTimelapseControls,
  decompressGzipBytes,
  escapeJsForInlineScript,
  escapeJsonForInlineScript,
  findNextKeyframeIndex,
  formatTimelapseExportFilename,
  getTimelapseCacheLimit,
  getTimelapseIntervalMs,
  getTimelapseShortcutGuide,
  loadStandaloneTimelapseFromDocument,
  parseStandaloneTimelapseEmbedded,
  parseTimelapseBundle,
  buildTimelapseEventFrameIdMap,
  buildTimelapseSeekbarEventMarkers,
  findFrameIndexForEvent,
  formatTimelapseEventSummary,
  resolveStandaloneOverlayMode,
  resolveTimelapseAlliancesForFrame,
  resolveTimelapseDiplomacyState,
  resolveTimelapseFactionColorId,
  resolveTimelapseFactionName,
  resolveTimelapseFrameEvents,
  resolveTimelapseFrameRenderRules,
  resolveTimelapseKeyAction,
  resolveTimelapseLeaderboardState,
  resolveTimelapseRankingAlliances,
  stepTimelapseSpeed,
  TIMELAPSE_SKIP_STEP,
  TimelapseLeaderboardSnapshot,
  STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER,
  StandaloneTimelapseMeta,
  TimelapseBundleHeader,
  TimelapseFrameReconstructor,
  uint8ArrayToBase64,
  viewerSupportsSplitTimelapseFormat,
} from './timelapse';

function extractStandaloneFrameElements(html: string): string[] {
  const matches = html.matchAll(
    /<script class="seiryokuzu-timelapse-frame" type="text\/plain">([\s\S]*?)<\/script>/g
  );
  return Array.from(matches, (m) => m[1]);
}

it('キーとボタンで終端からの再生、移動時の停止、失敗時の再試行を共有する', () => {
  let index = 2;
  let playing = false;
  let retries = 0;
  const controls = (failed = false, count = 3) => createTimelapseControls(
    count, index, playing, failed,
    (value) => { index = typeof value === 'function' ? value(index) : value; },
    (value) => { playing = typeof value === 'function' ? value(playing) : value; },
    () => { retries++; }
  );
  controls().bar.onTogglePlay();
  expect([index, playing]).toEqual([0, true]);
  controls().handleKey({ type: 'stepFrame', delta: 10 });
  expect([index, playing]).toEqual([2, false]);
  controls(true).handleKey({ type: 'togglePlay' });
  expect([index, playing, retries]).toEqual([2, true, 1]);
  controls().bar.onPrev();
  expect([index, playing]).toEqual([1, false]);
  controls().handleKey({ type: 'jumpStart' });
  controls(true, 1).bar.onTogglePlay();
  expect([index, playing, retries]).toEqual([0, false, 2]);
  expect(controls().handleKey({ type: 'fitBoard' })).toBe(false);
});

it('末尾から先頭以外へシーク中の再生開始で読込先を上書きしない', () => {
  let requested = 1;
  let playing = false;
  const controls = createTimelapseControls(
    4, 3, playing, false,
    value => { requested = typeof value === 'function' ? value(requested) : value; },
    value => { playing = typeof value === 'function' ? value(playing) : value; },
    () => {}
  );
  controls.bar.onTogglePlay();
  expect([requested, playing]).toEqual([1, true]);
});

it('シーク失敗後も前後ボタンの有効判定と同じ表示中インデックスを基準に移動・再試行する', () => {
  // 表示中は先頭 (0) だが、末尾 (3) へのシークが失敗して要求インデックスだけ 3 に残っている状態
  let requestedIndex = 3;
  const displayedIndex = 0;
  let playing = false;
  let retries = 0;
  const controls = createTimelapseControls(
    4,
    displayedIndex,
    playing,
    true,
    (value) => {
      requestedIndex = typeof value === 'function' ? value(requestedIndex) : value;
    },
    (value) => {
      playing = typeof value === 'function' ? value(playing) : value;
    },
    () => {
      retries++;
    }
  );
  // 末尾(3)ではなく表示中(0)の次である 1 へ移動する
  controls.bar.onNext();
  expect([requestedIndex, playing, retries]).toEqual([1, false, 0]);

  // 同じ失敗中ターゲット(1)へ再度ステップした場合は再試行をトリガーする
  controls.bar.onNext();
  expect([requestedIndex, retries]).toEqual([1, 1]);
});

function encodeBundle(header: TimelapseBundleHeader, payloads: Uint8Array[]): ArrayBuffer {
  const headerBytes = new TextEncoder().encode(JSON.stringify(header));
  const totalPayload = payloads.reduce((acc, p) => acc + p.byteLength, 0);
  const out = new Uint8Array(8 + headerBytes.byteLength + totalPayload);
  out.set([0x54, 0x4c, 0x42, 0x31], 0); // TLB1
  new DataView(out.buffer).setUint32(4, headerBytes.byteLength, true);
  out.set(headerBytes, 8);
  let off = 8 + headerBytes.byteLength;
  for (const p of payloads) {
    out.set(p, off);
    off += p.byteLength;
  }
  return out.buffer;
}

describe('timelapse shared helpers', () => {
  it('盤面サイズと再生速度のユーティリティ値が境界値を含め仕様通りである', () => {
    expect(getTimelapseCacheLimit(250)).toBe(12);
    expect(getTimelapseCacheLimit(499)).toBe(12);
    expect(getTimelapseCacheLimit(500)).toBe(8);
    expect(getTimelapseCacheLimit(999)).toBe(8);
    expect(getTimelapseCacheLimit(1000)).toBe(4);
    expect(getTimelapseCacheLimit(2000)).toBe(4);

    expect(getTimelapseIntervalMs(1)).toBe(900);
    expect(getTimelapseIntervalMs(2)).toBe(450);
    expect(getTimelapseIntervalMs(4)).toBe(225);
    expect(getTimelapseIntervalMs(8)).toBe(112.5);
    expect(getTimelapseIntervalMs(10)).toBe(112.5);
    expect(getTimelapseIntervalMs(0)).toBe(900);
    expect(getTimelapseIntervalMs(Number.NaN)).toBe(900);
  });

  it('TLB1 バイナリを正常にパースし各フレームのバイト列を復元する', () => {
    const f0 = new Uint8Array([0x1f, 0x8b, 1, 2, 3]);
    const f1 = new Uint8Array([0x1f, 0x8b, 4, 5, 6, 7]);
    const header: TimelapseBundleHeader = {
      version: 2,
      season_id: 7,
      exported_at: '2026-12-06T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [{ id: 1, name: 'テスト勢力', color_id: 3 }],
      frames: [
        { id: 10, tick_number: 0, encoding: 0 as const, board_width: 250, board_height: 250, created_at: '2026-12-06T00:00:00Z', gz_len: f0.length },
        { id: 11, tick_number: 1, encoding: 0 as const, board_width: 250, board_height: 250, created_at: '2026-12-06T00:30:00Z', gz_len: f1.length },
      ],
    };

    const parsed = parseTimelapseBundle(encodeBundle(header, [f0, f1]));
    expect(parsed.header.season_id).toBe(7);
    expect(parsed.header.factions).toHaveLength(1);
    expect(parsed.frameGzList).toHaveLength(2);
    expect(Array.from(parsed.frameGzList[0])).toEqual(Array.from(f0));
    expect(Array.from(parsed.frameGzList[1])).toEqual(Array.from(f1));
  });

  it('破損した TLB1 バイナリ（不正マジック・途中切断・余剰バイト）を拒否する', () => {
    const f0 = new Uint8Array([1, 2, 3]);
    const header: TimelapseBundleHeader = {
      version: 2,
      season_id: 1,
      exported_at: '2026-12-06T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames: [{ id: 1, tick_number: 0, encoding: 0 as const, board_width: 250, board_height: 250, created_at: 't', gz_len: f0.length }],
    };
    const valid = encodeBundle(header, [f0]);

    expect(() => parseTimelapseBundle(encodeBundle({ ...header, version: 1 }, [f0]))).toThrow();
    Reflect.deleteProperty(header.frames[0], 'encoding');
    expect(() => parseTimelapseBundle(encodeBundle(header, [f0]))).toThrow();

    const badMagic = valid.slice(0);
    new Uint8Array(badMagic)[0] = 0x58;
    expect(() => parseTimelapseBundle(badMagic)).toThrow();

    const truncated = valid.slice(0, valid.byteLength - 1);
    expect(() => parseTimelapseBundle(truncated)).toThrow();

    const trailing = new Uint8Array(valid.byteLength + 2);
    trailing.set(new Uint8Array(valid), 0);
    expect(() => parseTimelapseBundle(trailing.buffer)).toThrow();
  });

  it('勢力名やスクリプトに </script> 等が含まれても安全にエスケープされた自己完結 HTML を生成する', async () => {
    const evilName = '</script><script>alert("xss")</script><!--&\u2028\u2029';
    const payload0 = new Uint8Array([0x1f, 0x8b, 0x08, 0x00, 0xaa, 0xbb, 0xcc]);
    const parsed = parseTimelapseBundle(
      encodeBundle(
        {
          version: 2,
          season_id: 12,
          exported_at: '2026-12-06T08:00:00Z',
          max_layers: 12,
          assimilation_required_ticks: 8,
          factions: [{ id: 5, name: evilName, color_id: 9 }],
          frames: [
            {
              id: 101,
              tick_number: 4,
              encoding: 0 as const, board_width: 250, board_height: 250,
              created_at: '2026-12-06T08:00:00Z',
              gz_len: payload0.length,
            },
          ],
        },
        [payload0]
      )
    );

    const blob = buildStandaloneTimelapseHtml(
      parsed,
      'console.log("</script><!--ok");',
      { overlayMode: 1, showFactionNames: true }
    );
    const html = await blob.text();

    // メタJSONスクリプトが勢力名中の </script> で早期終了していないこと
    expect(html).toContain('worker-src blob:');
    const metaMatch = html.match(
      /<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/
    );
    expect(metaMatch).not.toBeNull();
    const restoredMeta = JSON.parse(metaMatch![1]) as StandaloneTimelapseMeta;
    expect(restoredMeta.factions[0].name).toBe(evilName);
    expect(restoredMeta.initial_settings).toEqual({
      overlayMode: 1,
      showFactionNames: true,
    });

    // インライン JS も早期 </script> 脱出を含まないこと
    expect(escapeJsonForInlineScript('</script>')).not.toContain('</script>');
    expect(escapeJsForInlineScript('"</script><!--"')).not.toContain('</script>');
    expect(escapeJsForInlineScript('"</script><!--"')).not.toContain('<!--');

    // フレームBase64がフレーム単位の要素として埋め込まれていること
    const frameElements = extractStandaloneFrameElements(html);
    expect(frameElements).toHaveLength(1);
    expect(frameElements[0].trim()).toBe(uint8ArrayToBase64(payload0));
  });

  it('保存ファイル名を通算Tick範囲に応じて整形する', () => {
    expect(
      formatTimelapseExportFilename(5, [
        { id: 1, tick_number: 0, board_width: 250, board_height: 250, created_at: 't' },
        { id: 2, tick_number: 42, board_width: 250, board_height: 250, created_at: 't' },
      ])
    ).toBe('seiryokuzu-timelapse-s5-t0-42.html');

    expect(
      formatTimelapseExportFilename(5, [
        { id: 1, tick_number: 10, board_width: 250, board_height: 250, created_at: 't' },
      ])
    ).toBe('seiryokuzu-timelapse-s5-t10.html');
  });

  it('生成したスタンドアロン HTML の埋め込みデータを再読込して元の gzip 展開バイト列を復元できる', async () => {
    const compressGzip = async (raw: Uint8Array<ArrayBuffer>): Promise<Uint8Array<ArrayBuffer>> => {
      const cs = new CompressionStream('gzip');
      const stream = new Blob([raw]).stream().pipeThrough(cs);
      return new Uint8Array(await new Response(stream).arrayBuffer());
    };
    const raw0 = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);
    const raw1 = new Uint8Array([9, 10, 11, 12, 0xff, 0x00, 0x42]);
    const gz0 = await compressGzip(raw0);
    const gz1 = await compressGzip(raw1);
    const parsed = parseTimelapseBundle(
      encodeBundle(
        {
          version: 2,
          season_id: 3,
          exported_at: '2026-12-06T08:00:00Z',
          max_layers: 10,
          assimilation_required_ticks: 10,
          factions: [{ id: 1, name: '復元テスト勢力', color_id: 4 }],
          frames: [
            { id: 1, tick_number: 0, encoding: 0 as const, board_width: 250, board_height: 250, created_at: 't0', gz_len: gz0.length },
            { id: 2, tick_number: 1, encoding: 0 as const, board_width: 250, board_height: 250, created_at: 't1', gz_len: gz1.length },
          ],
        },
        [gz0, gz1]
      )
    );

    const html = await buildStandaloneTimelapseHtml(parsed, '/* viewer */', {
      overlayMode: 0,
      showFactionNames: true,
    }).text();

    const metaMatch = html.match(
      /<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/
    );
    const frameElements = extractStandaloneFrameElements(html);
    expect(metaMatch).not.toBeNull();
    expect(frameElements).toHaveLength(2);

    const embedded = parseStandaloneTimelapseEmbedded(metaMatch![1], frameElements);
    expect(embedded.meta.frames).toHaveLength(2);
    expect(embedded.frameBase64List).toHaveLength(2);

    const restored0 = await decompressGzipBytes(base64ToUint8Array(embedded.frameBase64List[0]));
    const restored1 = await decompressGzipBytes(base64ToUint8Array(embedded.frameBase64List[1]));
    expect(Array.from(restored0)).toEqual(Array.from(raw0));
    expect(Array.from(restored1)).toEqual(Array.from(raw1));

    // フレーム数不一致の埋め込みデータは拒否されること
    expect(() =>
      parseStandaloneTimelapseEmbedded(metaMatch![1], embedded.frameBase64List[0])
    ).toThrow();
  });

  it('TLB1 v2 (キーフレーム＋TLD1差分) の生成・再読込・差分復元と不正差分拒否が正しく動作する', async () => {
    const compressGzip = async (raw: Uint8Array<ArrayBuffer>): Promise<Uint8Array<ArrayBuffer>> => {
      const cs = new CompressionStream('gzip');
      const stream = new Blob([raw]).stream().pipeThrough(cs);
      return new Uint8Array(await new Response(stream).arrayBuffer());
    };
    const encodeTld1 = (entries: Array<{ idx: number; cell: number[] }>): Uint8Array<ArrayBuffer> => {
      const buf = new ArrayBuffer(8 + entries.length * 12);
      const bytes = new Uint8Array(buf);
      const view = new DataView(buf);
      bytes.set([0x54, 0x4c, 0x44, 0x31], 0); // TLD1
      view.setUint32(4, entries.length, true);
      let prev = 0;
      for (let i = 0; i < entries.length; i++) {
        const step = i === 0 ? entries[i].idx : entries[i].idx - prev;
        view.setUint32(8 + i * 4, step, true);
        prev = entries[i].idx;
        bytes.set(entries[i].cell, 8 + entries.length * 4 + i * 8);
      }
      return bytes;
    };

    const boardSize = 4; // 16 cells * 8B = 128B
    const raw0 = new Uint8Array(boardSize * boardSize * 8);
    raw0.set([1, 2, 1, 0, 1, 0, 0, 0], 0);

    const delta1 = encodeTld1([
      { idx: 2, cell: [1, 5, 3, 1, 2, 0, 0, 0] },
      { idx: 15, cell: [1, 9, 1, 0, 4, 0, 1, 0] },
    ]);
    const deltaEmpty = encodeTld1([]);

    const gz0 = await compressGzip(raw0);
    const gz1 = await compressGzip(delta1);
    const gz2 = await compressGzip(deltaEmpty);

    const parsed = parseTimelapseBundle(
      encodeBundle(
        {
          version: 2,
          season_id: 9,
          exported_at: '2026-12-07T00:00:00Z',
          max_layers: 10,
          assimilation_required_ticks: 10,
          factions: [{ id: 2, name: '差分勢力', color_id: 5 }],
          frames: [
            { id: 10, tick_number: 0, board_width: boardSize, board_height: boardSize, created_at: 't0', gz_len: gz0.length, encoding: 0 },
            {
              id: 11,
              tick_number: 1,
              board_width: boardSize, board_height: boardSize,
              created_at: 't1',
              gz_len: gz1.length,
              encoding: 1,
              keyframe_id: 10,
            },
            {
              id: 12,
              tick_number: 2,
              board_width: boardSize, board_height: boardSize,
              created_at: 't2',
              gz_len: gz2.length,
              encoding: 1,
              keyframe_id: 10,
            },
          ],
        },
        [gz0, gz1, gz2]
      )
    );

    const html = await buildStandaloneTimelapseHtml(parsed, '/* viewer */', {
      overlayMode: 0,
      showFactionNames: true,
    }).text();

    const metaMatch = html.match(
      /<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/
    );
    const frameElements = extractStandaloneFrameElements(html);
    expect(metaMatch).not.toBeNull();
    expect(frameElements).toHaveLength(3);

    const embedded = parseStandaloneTimelapseEmbedded(metaMatch![1], frameElements);
    expect(embedded.meta.version).toBe(2);
    expect(embedded.meta.frames[0].encoding).toBe(0);
    expect(embedded.meta.frames[1].encoding).toBe(1);
    expect(embedded.meta.frames[1].keyframe_id).toBe(10);

    const work = await decompressGzipBytes(base64ToUint8Array(embedded.frameBase64List[0]));
    const d1 = await decompressGzipBytes(base64ToUint8Array(embedded.frameBase64List[1]));
    const d2 = await decompressGzipBytes(base64ToUint8Array(embedded.frameBase64List[2]));
    applyTimelapseDelta(work, d1, boardSize);
    expect(Array.from(work.subarray(0, 8))).toEqual([1, 2, 1, 0, 1, 0, 0, 0]);
    expect(Array.from(work.subarray(2 * 8, 3 * 8))).toEqual([1, 5, 3, 1, 2, 0, 0, 0]);
    expect(Array.from(work.subarray(15 * 8, 16 * 8))).toEqual([1, 9, 1, 0, 4, 0, 1, 0]);

    const beforeEmpty = work.slice();
    applyTimelapseDelta(work, d2, boardSize);
    expect(Array.from(work)).toEqual(Array.from(beforeEmpty));

    const replay = new TimelapseFrameReconstructor(embedded.meta.frames, embedded.frameBase64List);
    expect(await replay.reconstructAt(2)).toEqual(work);
    for (const index of [0, 1]) {
      const invalidMeta = JSON.parse(metaMatch![1]);
      delete invalidMeta.frames[index].encoding;
      expect(() => parseStandaloneTimelapseEmbedded(JSON.stringify(invalidMeta), frameElements)).toThrow();
    }

    // 不正マジック・非単調増加・範囲外インデックスを拒否すること
    expect(() => applyTimelapseDelta(work, new Uint8Array([0, 0, 0, 0, 0, 0, 0, 0]), boardSize)).toThrow();
    const badStep = encodeTld1([
      { idx: 3, cell: [1, 1, 1, 0, 1, 0, 0, 0] },
      { idx: 3, cell: [1, 1, 1, 0, 1, 0, 0, 0] },
    ]);
    expect(() => applyTimelapseDelta(work, badStep, boardSize)).toThrow();
    const oob = encodeTld1([{ idx: 16, cell: [1, 1, 1, 0, 1, 0, 0, 0] }]);
    expect(() => applyTimelapseDelta(work, oob, boardSize)).toThrow();
  });

  it('全量ごとの差分上限と圧縮サイズの上限を一括読込・ストリーム・埋め込みで検査する', async () => {
    const full = { id: 1, tick_number: 0, encoding: 0 as const, board_width: 4, board_height: 2, created_at: 't', gz_len: 1 };
    const header: TimelapseBundleHeader = {
      version: 2, season_id: 4, exported_at: 't', max_layers: 10, assimilation_required_ticks: 10, factions: [],
      frames: [full, ...Array.from({ length: 128 }, (_, index) => ({
        ...full, id: index + 3, encoding: 1 as const, keyframe_id: 1,
      }))],
    };
    const makeBundle = () => encodeBundle(header, header.frames.map(() => new Uint8Array([1])));
    const parseEmbedded = () => parseStandaloneTimelapseEmbedded(JSON.stringify(header), header.frames.map(() => 'AQ=='));
    const stream = () => buildStandaloneTimelapseHtmlFromStream(
      new Blob([makeBundle()]).stream(), '', { overlayMode: 0, showFactionNames: false }
    );
    expect(parseTimelapseBundle(makeBundle()).header.frames).toHaveLength(129);
    expect(parseEmbedded().meta.frames).toHaveLength(129);
    header.frames.push({ ...full, id: 132, encoding: 1, keyframe_id: 1 });
    expect(() => parseTimelapseBundle(makeBundle())).toThrow(/#130/);
    expect(parseEmbedded).toThrow(/#130/);
    await expect(stream()).rejects.toThrow(/#130/);
    header.frames[129] = { ...full, id: 132 };
    header.frames.push({ ...full, id: 133, encoding: 1, keyframe_id: 132 });
    expect((await stream()).header.frames).toHaveLength(131);
    header.frames[0].gz_len = 512 * 1024 * 1024;
    expect(() => parseTimelapseBundle(makeBundle())).toThrow(/512 MiB/);
    await expect(stream()).rejects.toThrow(/512 MiB/);
  });

  it('parseTimelapseBundle と parseStandaloneTimelapseEmbedded が不正な差分チェインを拒否する', () => {
    const p = new Uint8Array([0x1f, 0x8b, 1, 2]);
    const baseHeader = (frames: TimelapseBundleHeader['frames']): TimelapseBundleHeader => ({
      version: 2,
      season_id: 4,
      exported_at: '2026-12-07T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames,
    });
    const assertBothReject = (frames: TimelapseBundleHeader['frames']) => {
      const payloads = frames.map(() => p);
      expect(() => parseTimelapseBundle(encodeBundle(baseHeader(frames), payloads))).toThrow();
      const meta = {
        version: 2,
        season_id: 4,
        exported_at: '2026-12-07T00:00:00Z',
        max_layers: 10,
        assimilation_required_ticks: 10,
        factions: [],
        frames: frames.map(({ gz_len: _gzLen, ...rest }) => rest),
        initial_settings: { overlayMode: 0, showFactionNames: true },
      };
      const b64Lines = payloads.map((x) => uint8ArrayToBase64(x)).join('\n');
      expect(() => parseStandaloneTimelapseEmbedded(JSON.stringify(meta), b64Lines)).toThrow();
    };

    const full = { id: 3, tick_number: 0, board_width: 4, board_height: 4, created_at: 't', gz_len: p.length, encoding: 0 as const };
    assertBothReject([full, full]);
    assertBothReject([full, { ...full, id: 2 }]);
    assertBothReject([{ ...full, id: Number.MAX_SAFE_INTEGER + 1 }]);

    // 先頭フレームが差分（基準キーフレーム不在）
    assertBothReject([
      { id: 2, tick_number: 1, board_width: 4, board_height: 4, created_at: 't1', gz_len: p.length, encoding: 1, keyframe_id: 1 },
    ]);

    // 別キーフレームを跨いだ keyframe_id 参照
    assertBothReject([
      { id: 1, tick_number: 0, board_width: 4, board_height: 4, created_at: 't0', gz_len: p.length, encoding: 0 },
      { id: 2, tick_number: 1, board_width: 4, board_height: 4, created_at: 't1', gz_len: p.length, encoding: 0 },
      { id: 3, tick_number: 2, board_width: 4, board_height: 4, created_at: 't2', gz_len: p.length, encoding: 1, keyframe_id: 1 },
    ]);

    // キーフレームと差分フレームの board_size 不一致
    assertBothReject([
      { id: 1, tick_number: 0, board_width: 4, board_height: 4, created_at: 't0', gz_len: p.length, encoding: 0 },
      { id: 2, tick_number: 1, board_width: 8, board_height: 8, created_at: 't1', gz_len: p.length, encoding: 1, keyframe_id: 1 },
    ]);

    // 未対応の encoding 値
    assertBothReject([
      {
        id: 1,
        tick_number: 0,
        board_width: 4, board_height: 4,
        created_at: 't0',
        gz_len: p.length,
        encoding: 2 as unknown as 0,
      },
    ]);

    // MAX_BOARD_SIZE (2048) を超える board_size は拒否
    assertBothReject([
      {
        id: 1,
        tick_number: 0,
        board_width: 4096, board_height: 4096,
        created_at: 't0',
        gz_len: p.length,
        encoding: 0,
      },
    ]);

    // スタンドアロンメタデータの factions が配列でない場合は拒否
    expect(() =>
      parseStandaloneTimelapseEmbedded(
        JSON.stringify({
          version: 2,
          season_id: 1,
          exported_at: '2026-12-07T00:00:00Z',
          max_layers: 10,
          assimilation_required_ticks: 10,
          factions: null,
          frames: [{ id: 1, tick_number: 0, board_width: 4, board_height: 4, created_at: 't0', encoding: 0 }],
          initial_settings: { overlayMode: 0, showFactionNames: true },
        }),
        uint8ArrayToBase64(p)
      )
    ).toThrow();
  });

  it('TimelapseFrameReconstructor が連続再生・後方シーク・区間跨ぎ・中断・失敗後汚染防止を正しく処理する', async () => {
    const encodeTld1 = (entries: Array<{ idx: number; cell: number[] }>): Uint8Array<ArrayBuffer> => {
      const buf = new ArrayBuffer(8 + entries.length * 12);
      const bytes = new Uint8Array(buf);
      const view = new DataView(buf);
      bytes.set([0x54, 0x4c, 0x44, 0x31], 0);
      view.setUint32(4, entries.length, true);
      let prev = 0;
      for (let i = 0; i < entries.length; i++) {
        const step = i === 0 ? entries[i].idx : entries[i].idx - prev;
        view.setUint32(8 + i * 4, step, true);
        prev = entries[i].idx;
        bytes.set(entries[i].cell, 8 + entries.length * 4 + i * 8);
      }
      return bytes;
    };

    const boardSize = 4;
    const rawKf1 = new Uint8Array(boardSize * boardSize * 8);
    rawKf1.set([1, 1, 1, 0, 1, 0, 0, 0], 0);

    const delta1 = encodeTld1([{ idx: 1, cell: [1, 2, 1, 0, 2, 0, 0, 0] }]);
    const delta2 = encodeTld1([{ idx: 2, cell: [1, 3, 1, 0, 3, 0, 0, 0] }]);

    const rawKf2 = new Uint8Array(boardSize * boardSize * 8);
    rawKf2.set([1, 9, 2, 1, 9, 0, 0, 0], 3 * 8);
    const delta3 = encodeTld1([{ idx: 4, cell: [1, 10, 1, 0, 9, 0, 0, 0] }]);

    // 前半セルを変更したあと範囲外インデックスで失敗する破損差分
    const corruptDelta = encodeTld1([
      { idx: 0, cell: [1, 60, 9, 1, 99, 0, 0, 0] },
      { idx: 16, cell: [1, 60, 9, 1, 99, 0, 0, 0] },
    ]);

    const frames = [
      { id: 10, tick_number: 0, board_width: boardSize, board_height: boardSize, created_at: 't0', encoding: 0 as const },
      { id: 11, tick_number: 1, board_width: boardSize, board_height: boardSize, created_at: 't1', encoding: 1 as const, keyframe_id: 10 },
      { id: 12, tick_number: 2, board_width: boardSize, board_height: boardSize, created_at: 't2', encoding: 1 as const, keyframe_id: 10 },
      { id: 20, tick_number: 3, board_width: boardSize, board_height: boardSize, created_at: 't3', encoding: 0 as const },
      { id: 21, tick_number: 4, board_width: boardSize, board_height: boardSize, created_at: 't4', encoding: 1 as const, keyframe_id: 20 },
      { id: 22, tick_number: 5, board_width: boardSize, board_height: boardSize, created_at: 't5', encoding: 1 as const, keyframe_id: 20 },
    ];
    const payloads = [rawKf1, delta1, delta2, rawKf2, delta3, corruptDelta];
    const b64List = payloads.map((p) => uint8ArrayToBase64(p));

    let decompressCalls = 0;
    const limits: number[] = [];
    const reconstructor = new TimelapseFrameReconstructor(frames, b64List, async (bytes, limit) => {
      limits.push(limit);
      decompressCalls++;
      return bytes;
    });

    // 1. 前方連続再生: 各フレーム1回ずつ展開 (計3回)
    const r0 = await reconstructor.reconstructAt(0);
    const r1 = await reconstructor.reconstructAt(1);
    const r2 = await reconstructor.reconstructAt(2);
    expect(decompressCalls).toBe(3);
    expect(limits).toEqual([4 * 4 * 8, 12 + 4 * 4 * 12, 12 + 4 * 4 * 12]);
    expect(await reconstructor.reconstructAt(2, () => true)).toBeNull();
    expect(Array.from(r0!.subarray(0, 8))).toEqual([1, 1, 1, 0, 1, 0, 0, 0]);
    expect(Array.from(r1!.subarray(8, 16))).toEqual([1, 2, 1, 0, 2, 0, 0, 0]);
    expect(Array.from(r2!.subarray(16, 24))).toEqual([1, 3, 1, 0, 3, 0, 0, 0]);

    // 2. 後方シーク (差分2 -> 差分1): キーフレームから巻き戻し復元され、差分2の変更が消えていること
    const back1 = await reconstructor.reconstructAt(1);
    expect(Array.from(back1!.subarray(8, 16))).toEqual([1, 2, 1, 0, 2, 0, 0, 0]);
    expect(Array.from(back1!.subarray(16, 24))).toEqual([0, 0, 0, 0, 0, 0, 0, 0]);

    // 3. 別キーフレーム区間へのジャンプ (区間1 -> 区間2差分)
    const jump4 = await reconstructor.reconstructAt(4);
    expect(Array.from(jump4!.subarray(0, 8))).toEqual([0, 0, 0, 0, 0, 0, 0, 0]);
    expect(Array.from(jump4!.subarray(3 * 8, 4 * 8))).toEqual([1, 9, 2, 1, 9, 0, 0, 0]);
    expect(Array.from(jump4!.subarray(4 * 8, 5 * 8))).toEqual([1, 10, 1, 0, 9, 0, 0, 0]);

    // 4. キャンセル時は null を返し、その後の再復元も正常動作すること
    const cancelled = await reconstructor.reconstructAt(0, () => true);
    expect(cancelled).toBeNull();
    const afterCancel = await reconstructor.reconstructAt(4);
    expect(Array.from(afterCancel!.subarray(4 * 8, 5 * 8))).toEqual([1, 10, 1, 0, 9, 0, 0, 0]);

    // 5. 途中失敗する破損差分の後に前フレームを再復元しても前半セル汚染が残らないこと
    await expect(reconstructor.reconstructAt(5)).rejects.toThrow();
    expect(reconstructor.getCurrent()).toBeNull();
    const recovered4 = await reconstructor.reconstructAt(4);
    expect(Array.from(recovered4!.subarray(0, 8))).toEqual([0, 0, 0, 0, 0, 0, 0, 0]);
    expect(Array.from(recovered4!.subarray(4 * 8, 5 * 8))).toEqual([1, 10, 1, 0, 9, 0, 0, 0]);
  });

  it('resolveTimelapseFactionName がフレームIDに応じた当時の勢力名を解決する', () => {
    const unchanged = { id: 1, name: '不変武田家', color_id: 9 };
    expect(resolveTimelapseFactionName(unchanged, 10)).toBe('不変武田家');
    expect(resolveTimelapseFactionName(unchanged, null)).toBe('不変武田家');
    expect(resolveTimelapseFactionName(undefined, 10)).toBeUndefined();

    const renamed = {
      id: 2,
      name: '新徳川家',
      color_id: 5,
      name_history: [
        { from_frame_id: 10, name: '旧織田家' },
        { from_frame_id: 25, name: '中豊臣家' },
        { from_frame_id: 40, name: '新徳川家' },
      ],
    };
    expect(resolveTimelapseFactionName(renamed, 5)).toBe('旧織田家');
    expect(resolveTimelapseFactionName(renamed, 10)).toBe('旧織田家');
    expect(resolveTimelapseFactionName(renamed, 24)).toBe('旧織田家');
    expect(resolveTimelapseFactionName(renamed, 25)).toBe('中豊臣家');
    expect(resolveTimelapseFactionName(renamed, 39)).toBe('中豊臣家');
    expect(resolveTimelapseFactionName(renamed, 40)).toBe('新徳川家');
    expect(resolveTimelapseFactionName(renamed, 99)).toBe('新徳川家');
    expect(resolveTimelapseFactionName(renamed, null)).toBe('新徳川家');
  });

  it('TLB1 バンドルとスタンドアロン HTML の往復で name_history が保持される', async () => {
    const payload = new Uint8Array([0x1f, 0x8b, 0x08, 0x00, 0xaa]);
    const header: TimelapseBundleHeader = {
      version: 2,
      season_id: 7,
      exported_at: '2026-12-07T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [
        {
          id: 1,
          name: '新豊臣家',
          color_id: 5,
          name_history: [
            { from_frame_id: 1, name: '旧織田家' },
            { from_frame_id: 2, name: '新豊臣家' },
          ],
        },
      ],
      frames: [
        { id: 1, tick_number: 1, board_width: 4, board_height: 4, created_at: 't1', gz_len: payload.length, encoding: 0 },
        { id: 2, tick_number: 2, board_width: 4, board_height: 4, created_at: 't2', gz_len: payload.length, encoding: 0 },
      ],
    };
    const parsed = parseTimelapseBundle(encodeBundle(header, [payload, payload]));
    expect(parsed.header.factions[0].name_history).toEqual(header.factions[0].name_history);

    const blob = buildStandaloneTimelapseHtml(parsed, 'console.log("ok");', {
      overlayMode: 0,
      showFactionNames: true,
    });
    const html = await blob.text();
    const metaMatch = html.match(
      /<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/
    );
    const frameElements = extractStandaloneFrameElements(html);
    const embedded = parseStandaloneTimelapseEmbedded(metaMatch![1], frameElements);
    expect(resolveTimelapseFactionName(embedded.meta.factions[0], 1)).toBe('旧織田家');
    expect(resolveTimelapseFactionName(embedded.meta.factions[0], 2)).toBe('新豊臣家');
  });

  it('GPU テクスチャから勢力別の領土数・全陸地数・支配陸地数を正確に集計できる', () => {
    // 2x2 盤面: (0)=海(0xFFFF), (1)=無所属(0), (2)=勢力2, (3)=勢力1
    const gpu = new Uint8Array(4 * 4);
    const setFid = (idx: number, fid: number) => {
      gpu[idx * 4 + 2] = fid & 0xff;
      gpu[idx * 4 + 3] = (fid >> 8) & 0xff;
    };
    setFid(0, 0xffff);
    setFid(1, 0);
    setFid(2, 2);
    setFid(3, 1);

    const snap = computeTimelapseLeaderboardFromGpu(gpu, 2);
    expect(snap.totalLandCells).toBe(3);
    expect(snap.occupiedCells).toBe(2);
    // 同数の場合は勢力 ID 昇順
    expect(snap.entries).toEqual([
      { factionId: 1, territoryCount: 1 },
      { factionId: 2, territoryCount: 1 },
    ]);

    // 不正バッファやサイズ 0 は空を返す
    expect(computeTimelapseLeaderboardFromGpu(new Uint8Array(4), 2).entries).toEqual([]);
    expect(computeTimelapseLeaderboardFromGpu(gpu, 0).entries).toEqual([]);
  });

  it('前フレーム比の領土数増減・順位変動・NEW判定・改名履歴・表示上限を正しく算出する', () => {
    const prev = {
      totalLandCells: 100,
      occupiedCells: 30,
      entries: [
        { factionId: 1, territoryCount: 20 },
        { factionId: 2, territoryCount: 10 },
      ],
    };
    const curr = {
      totalLandCells: 100,
      occupiedCells: 45,
      entries: [
        { factionId: 2, territoryCount: 25 },
        { factionId: 1, territoryCount: 15 },
        { factionId: 3, territoryCount: 5 },
      ],
    };
    const factionMap = new Map([
      [
        1,
        {
          id: 1,
          name: '最新A',
          color_id: 4,
          name_history: [
            { from_frame_id: 1, name: '旧A' },
            { from_frame_id: 10, name: '最新A' },
          ],
        },
      ],
      [2, { id: 2, name: '勢力B', color_id: 8 }],
      [3, { id: 3, name: '勢力C', color_id: 12 }],
    ]);

    const rows = buildTimelapseLeaderboardRows(curr, prev, factionMap, 5);
    expect(rows).toHaveLength(3);
    expect(rows[0]).toMatchObject({
      rank: 1,
      factionId: 2,
      name: '勢力B',
      territoryCount: 25,
      deltaCells: 15,
      rankDelta: 1,
      isNew: false,
    });
    expect(rows[1]).toMatchObject({
      rank: 2,
      factionId: 1,
      name: '旧A',
      territoryCount: 15,
      deltaCells: -5,
      rankDelta: -1,
      isNew: false,
    });
    expect(rows[2]).toMatchObject({
      rank: 3,
      factionId: 3,
      name: '勢力C',
      territoryCount: 5,
      deltaCells: 5,
      rankDelta: null,
      isNew: true,
    });

    // 前フレームなしの場合は差分 null・isNew false、limit 指定で件数制限
    const noPrevRows = buildTimelapseLeaderboardRows(curr, null, factionMap, 10, 2);
    expect(noPrevRows).toHaveLength(2);
    expect(noPrevRows[0].deltaCells).toBeNull();
    expect(noPrevRows[0].rankDelta).toBeNull();
    expect(noPrevRows[0].isNew).toBe(false);
    expect(noPrevRows[1].name).toBe('最新A');
  });

  it('buildTimelapseAllianceLeaderboardRows が同盟合算・未加盟単独表示・差分・重複メンバー防止を正しく計算する', () => {
    const prev: TimelapseLeaderboardSnapshot = {
      totalLandCells: 20,
      occupiedCells: 12,
      entries: [
        { factionId: 1, territoryCount: 5 },
        { factionId: 2, territoryCount: 2 },
        { factionId: 3, territoryCount: 5 },
      ],
    };
    const curr: TimelapseLeaderboardSnapshot = {
      totalLandCells: 20,
      occupiedCells: 16,
      entries: [
        { factionId: 1, territoryCount: 6 },
        { factionId: 2, territoryCount: 4 },
        { factionId: 3, territoryCount: 3 },
        { factionId: 4, territoryCount: 3 },
      ],
    };
    const factionMap = new Map([
      [1, { id: 1, name: '赤国', color_id: 1 }],
      [2, { id: 2, name: '青国', color_id: 2 }],
      [3, { id: 3, name: '緑国', color_id: 3 }],
      [4, { id: 4, name: '黄国', color_id: 4 }],
    ]);
    const prevAlliances = [{ id: 10, name: '北方同盟', color_id: 9, members: [1, 2] }];
    const currAlliances = [
      { id: 10, name: '北方同盟', color_id: 9, members: [1, 2] },
      // 勢力2の重複や領土0の同盟が混ざっていても二重計上・空行にならない
      { id: 20, name: '空白同盟', color_id: 8, members: [2, 99] },
    ];

    const res = buildTimelapseAllianceLeaderboardRows(
      curr,
      prev,
      factionMap,
      5,
      currAlliances,
      prevAlliances
    );
    expect(res.totalAllianceCount).toBe(1);
    expect(res.totalSoloFactionCount).toBe(2);
    expect(res.totalRowCount).toBe(3);
    expect(res.rows[0]).toEqual({
      key: 'alliance:10',
      rank: 1,
      isAlliance: true,
      entityId: 10,
      name: '北方同盟',
      colorId: 9,
      territoryCount: 10,
      sharePct: 50,
      leaderRatioPct: 100,
      memberCount: 2,
      memberIds: [1, 2],
      deltaCells: 3,
      rankDelta: 0,
      isNew: false,
    });
    expect(res.rows[1].key).toBe('faction:3');
    expect(res.rows[1].isAlliance).toBe(false);
    expect(res.rows[1].deltaCells).toBe(-2);
    expect(res.rows[2]).toMatchObject({
      key: 'faction:4',
      rank: 3,
      name: '黄国',
      isNew: true,
      deltaCells: 3,
      rankDelta: null,
    });

    // prevAlliances が未記録(null)なら差分・順位変動・NEWを出さない
    const noPrev = buildTimelapseAllianceLeaderboardRows(curr, prev, factionMap, 5, currAlliances, null);
    expect(noPrev.rows[0].deltaCells).toBeNull();
    expect(noPrev.rows[0].rankDelta).toBeNull();
    expect(noPrev.rows[0].isNew).toBe(false);
    expect(noPrev.rows[2].isNew).toBe(false);

    // 現フレームが未記録(null)でも差分・順位変動・NEWを出さない
    const noCurr = buildTimelapseAllianceLeaderboardRows(curr, prev, factionMap, 5, null, prevAlliances);
    expect(noCurr.totalAllianceCount).toBe(0);
    expect(noCurr.rows.every((r) => r.deltaCells === null && r.rankDelta === null && !r.isNew)).toBe(true);

    // 明示的な空配列（同盟なし）から同盟が結成された場合は NEW・差分を算出する
    const fromExplicitEmpty = buildTimelapseAllianceLeaderboardRows(
      curr,
      prev,
      factionMap,
      5,
      [{ id: 10, name: '北方同盟', color_id: 9, members: [1, 2] }],
      []
    );
    expect(fromExplicitEmpty.rows[0]).toMatchObject({
      key: 'alliance:10',
      isAlliance: true,
      isNew: true,
      deltaCells: 10,
      rankDelta: null,
    });
  });

  it('buildTimelapseAllianceLeaderboardRows は加盟数・名簿を同盟定義から取り、領土は盤面から合算する', () => {
    const curr: TimelapseLeaderboardSnapshot = {
      totalLandCells: 10,
      occupiedCells: 6,
      entries: [{ factionId: 1, territoryCount: 6 }],
    };
    const factionMap = new Map([
      [1, { id: 1, name: 'A国', color_id: 1 }],
      [2, { id: 2, name: 'B国', color_id: 2 }],
    ]);
    const alliances = [
      // B(2) は領土0だが名簿上は加盟している
      { id: 10, name: '連合', color_id: 4, members: [1, 2] },
      // B(2) が別同盟にも重複している場合、先頭同盟にのみ所属し領土0の同盟は行に出さない
      { id: 20, name: '空同盟', color_id: 5, members: [2, 3] },
    ];
    const res = buildTimelapseAllianceLeaderboardRows(curr, null, factionMap, 1, alliances, null);
    expect(res.totalAllianceCount).toBe(1);
    expect(res.totalRowCount).toBe(1);
    expect(res.rows[0]).toMatchObject({
      key: 'alliance:10',
      territoryCount: 6,
      memberCount: 2,
      memberIds: [1, 2],
    });
  });

  it('復旧後の生存席だけを履歴と外交のどちらからも同じ順位表に反映する', () => {
    const alliances = [{ id: 1, name: '同盟', color_id: 1, members: [2] }];
    const diplomacy = [{ from_frame_id: 1, state: { alliances } }];
    const curr = { totalLandCells: 6, occupiedCells: 6, entries: [{ factionId: 2, territoryCount: 6 }] };
    const factions = new Map([
      [1, { id: 1, name: '旧盟主', color_id: 1 }],
      [2, { id: 2, name: '後継', color_id: 2 }],
    ]);
    for (const history of [[], [{ from_frame_id: 1, alliances }]]) {
      const roster = resolveTimelapseRankingAlliances(history, diplomacy, 1);
      expect(resolveTimelapseAlliancesForFrame(history, 1, diplomacy)).toEqual(alliances);
      const result = buildTimelapseAllianceLeaderboardRows(curr, null, factions, 1, roster!, null);
      expect(result.totalAllianceCount).toBe(1);
      expect(result.rows[0]).toMatchObject({ memberIds: [2], memberCount: 1, territoryCount: 6 });
    }
  });

  it('resolveTimelapseRankingAlliances がフレームごとに履歴を優先し、未記録と明示的空配列を区別する', () => {
    // 履歴がフレーム5から始まる録画（途中から開始）
    const history = [
      { from_frame_id: 5, alliances: [{ id: 1, name: '履歴同盟', color_id: 2, members: [1, 2] }] },
      // フレーム10で明示的に解散（空配列）
      { from_frame_id: 10, alliances: [] },
    ];
    const diplomacy = [
      {
        from_frame_id: 1,
        state: { alliances: [{ id: 2, name: '外交同盟', color_id: 5, members: [3, 4] }] },
      },
      {
        from_frame_id: 10,
        state: { alliances: [{ id: 2, name: '外交残存', color_id: 5, members: [3, 4] }] },
      },
    ];
    // 履歴適用前（フレーム1〜4）は外交スナップショットへフォールバック
    expect(resolveTimelapseRankingAlliances(history, diplomacy, 1)).toEqual(diplomacy[0].state.alliances);
    expect(resolveTimelapseRankingAlliances(history, diplomacy, 4)).toEqual(diplomacy[0].state.alliances);
    // 履歴適用後（フレーム5〜9）は履歴を優先
    expect(resolveTimelapseRankingAlliances(history, diplomacy, 5)).toEqual(history[0].alliances);
    // 明示的な解散（空配列）は外交スナップショットに残っていても空配列を返す
    expect(resolveTimelapseRankingAlliances(history, diplomacy, 10)).toEqual([]);
    // 旧録画（履歴なし・外交なし、または alliances フィールド未記録）は null を返す
    expect(resolveTimelapseRankingAlliances([], [], 1)).toBeNull();
    expect(resolveTimelapseRankingAlliances([], [{ from_frame_id: 1, state: {} }], 1)).toBeNull();
    expect(resolveTimelapseRankingAlliances(history, diplomacy, null)).toBeNull();
  });

  it('buildStandaloneTimelapseHtml で showLeaderboard 初期設定が埋め込まれる', async () => {
    const payload = new Uint8Array([0x1f, 0x8b, 0x08, 0x00, 0xaa]);
    const parsed = parseTimelapseBundle(
      encodeBundle(
        {
          version: 2,
          season_id: 3,
          exported_at: '2026-12-08T00:00:00Z',
          max_layers: 10,
          assimilation_required_ticks: 10,
          factions: [],
          frames: [{ id: 1, tick_number: 0, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't1', gz_len: payload.length }],
        },
        [payload]
      )
    );
    const blob = buildStandaloneTimelapseHtml(parsed, 'console.log(1);', {
      overlayMode: 0,
      showFactionNames: true,
      showLeaderboard: false,
    });
    const html = await blob.text();
    const metaMatch = html.match(
      /<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/
    );
    const frameElements = extractStandaloneFrameElements(html);
    const embedded = parseStandaloneTimelapseEmbedded(metaMatch![1], frameElements);
    expect(embedded.meta.initial_settings.showLeaderboard).toBe(false);
  });

  it.each([false, true, undefined])('buildStandaloneTimelapseHtml は showBorders=%s を initial_settings へ引き継ぐ', async (showBorders) => {
    const payload = new Uint8Array([0x1f, 0x8b, 0x08, 0x00]);
    const parsed = parseTimelapseBundle(
      encodeBundle(
        {
          version: 2,
          season_id: 3,
          exported_at: '2026-12-30T00:00:00Z',
          max_layers: 10,
          assimilation_required_ticks: 10,
          factions: [],
          frames: [{ id: 1, tick_number: 0, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't1', gz_len: payload.length }],
        },
        [payload]
      )
    );
    const html = await buildStandaloneTimelapseHtml(parsed, 'console.log(1);', {
      overlayMode: 0,
      showFactionNames: true,
      ...(showBorders !== undefined ? { showBorders } : {}),
    }).text();
    const metaMatch = html.match(
      /<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/
    );
    const frameElements = extractStandaloneFrameElements(html);
    const embedded = parseStandaloneTimelapseEmbedded(metaMatch![1], frameElements);
    if (showBorders === undefined) {
      expect('showBorders' in embedded.meta.initial_settings).toBe(false);
    } else {
      expect(embedded.meta.initial_settings.showBorders).toBe(showBorders);
    }
  });

  it('resolveTimelapseLeaderboardState が LRU キャッシュと前フレーム参照を正しく維持する', () => {
    const makeGpu = (fid: number) => {
      const g = new Uint8Array(4);
      g[2] = fid & 0xff;
      g[3] = (fid >> 8) & 0xff;
      return g;
    };
    const cache = new Map<number, TimelapseLeaderboardSnapshot>();
    const frames = [
      { id: 10, tick_number: 1 },
      { id: 20, tick_number: 2 },
      { id: 30, tick_number: 3 },
    ];

    const s0 = resolveTimelapseLeaderboardState(cache, frames, 0, makeGpu(1), 1, 1, 2);
    expect(s0?.frameId).toBe(10);
    expect(s0?.tickNumber).toBe(1);
    expect(s0?.prev).toBeNull();

    const s1 = resolveTimelapseLeaderboardState(cache, frames, 1, makeGpu(2), 1, 1, 2);
    expect(s1?.frameId).toBe(20);
    expect(s1?.tickNumber).toBe(2);
    expect(s1?.prev?.entries).toEqual([{ factionId: 1, territoryCount: 1 }]);

    // 上限2なので frame 30 追加時に最古の frame 10 が追い出される
    const s2 = resolveTimelapseLeaderboardState(cache, frames, 2, makeGpu(3), 1, 1, 2);
    expect(s2?.frameId).toBe(30);
    expect(s2?.prev?.entries).toEqual([{ factionId: 2, territoryCount: 1 }]);
    expect(cache.has(10)).toBe(false);
    expect(cache.size).toBe(2);
  });

  it('resolveTimelapseLeaderboardState が横長・縦長の長方形盤面を正しく集計する', () => {
    // 4x2（横長）盤面: 全8マスを勢力1が領有
    const wideGpu = new Uint8Array(4 * 2 * 4);
    for (let i = 0; i < 8; i++) {
      wideGpu[i * 4 + 2] = 1;
    }
    const wideCache = new Map<number, TimelapseLeaderboardSnapshot>();
    const wideFrames = [{ id: 1, tick_number: 1 }];
    const wideState = resolveTimelapseLeaderboardState(wideCache, wideFrames, 0, wideGpu, 4, 2);
    expect(wideState?.current.totalLandCells).toBe(8);
    expect(wideState?.current.occupiedCells).toBe(8);
    expect(wideState?.current.entries).toEqual([{ factionId: 1, territoryCount: 8 }]);

    // 2x4（縦長）盤面: 下段（y >= 2）の4マスも含め勢力2が全8マスを領有
    const tallGpu = new Uint8Array(2 * 4 * 4);
    for (let i = 0; i < 8; i++) {
      tallGpu[i * 4 + 2] = 2;
    }
    const tallCache = new Map<number, TimelapseLeaderboardSnapshot>();
    const tallFrames = [{ id: 2, tick_number: 1 }];
    const tallState = resolveTimelapseLeaderboardState(tallCache, tallFrames, 0, tallGpu, 2, 4);
    expect(tallState?.current.totalLandCells).toBe(8);
    expect(tallState?.current.occupiedCells).toBe(8);
    expect(tallState?.current.entries).toEqual([{ factionId: 2, territoryCount: 8 }]);
  });

  it('stepTimelapseSpeed が境界値と想定外値を含め速度段階を正しく増減する', () => {
    expect(stepTimelapseSpeed(1, -1)).toBe(1);
    expect(stepTimelapseSpeed(1, 1)).toBe(2);
    expect(stepTimelapseSpeed(2, 1)).toBe(4);
    expect(stepTimelapseSpeed(4, 1)).toBe(8);
    expect(stepTimelapseSpeed(8, 1)).toBe(8);
    expect(stepTimelapseSpeed(8, -1)).toBe(4);
    // 想定外値は最も近い速度から段階移動する
    expect(stepTimelapseSpeed(3, 1)).toBe(4);
    expect(stepTimelapseSpeed(100, -1)).toBe(4);
  });

  it('resolveTimelapseKeyAction がアプリ内とスタンドアロン版のキーを仕様通り解決する', () => {
    const keyEvent = (
      key: string,
      mods: Partial<{ shiftKey: boolean; ctrlKey: boolean; metaKey: boolean; altKey: boolean }> = {}
    ) => ({
      key,
      shiftKey: mods.shiftKey ?? false,
      ctrlKey: mods.ctrlKey ?? false,
      metaKey: mods.metaKey ?? false,
      altKey: mods.altKey ?? false,
    });

    // 再生・シーク
    expect(resolveTimelapseKeyAction(keyEvent(' '), { standaloneMode: false })).toEqual({
      type: 'togglePlay',
    });
    expect(resolveTimelapseKeyAction(keyEvent('ArrowLeft'), { standaloneMode: false })).toEqual({
      type: 'stepFrame',
      delta: -1,
    });
    expect(
      resolveTimelapseKeyAction(keyEvent('ArrowRight', { shiftKey: true }), {
        standaloneMode: false,
      })
    ).toEqual({
      type: 'stepFrame',
      delta: TIMELAPSE_SKIP_STEP,
    });
    expect(resolveTimelapseKeyAction(keyEvent('Home'), { standaloneMode: true })).toEqual({
      type: 'jumpStart',
    });
    expect(resolveTimelapseKeyAction(keyEvent('End'), { standaloneMode: true })).toEqual({
      type: 'jumpEnd',
    });

    // 速度変更
    expect(resolveTimelapseKeyAction(keyEvent('['), { standaloneMode: false })).toEqual({
      type: 'stepSpeed',
      delta: -1,
    });
    expect(resolveTimelapseKeyAction(keyEvent('<', { shiftKey: true }), { standaloneMode: true })).toEqual({
      type: 'stepSpeed',
      delta: -1,
    });
    expect(resolveTimelapseKeyAction(keyEvent(']'), { standaloneMode: false })).toEqual({
      type: 'stepSpeed',
      delta: 1,
    });
    expect(resolveTimelapseKeyAction(keyEvent('>', { shiftKey: true }), { standaloneMode: true })).toEqual({
      type: 'stepSpeed',
      delta: 1,
    });

    // 表示トグル・カメラ
    expect(resolveTimelapseKeyAction(keyEvent('l'), { standaloneMode: false })).toEqual({
      type: 'toggleLeaderboard',
    });
    expect(resolveTimelapseKeyAction(keyEvent('L', { shiftKey: true }), { standaloneMode: true })).toEqual({
      type: 'toggleLeaderboard',
    });
    expect(resolveTimelapseKeyAction(keyEvent('n'), { standaloneMode: false })).toEqual({
      type: 'toggleFactionNames',
    });
    expect(
      resolveTimelapseKeyAction(keyEvent('B', { shiftKey: true }), { standaloneMode: false })
    ).toEqual({
      type: 'toggleBorders',
    });
    expect(
      resolveTimelapseKeyAction(
        { ...keyEvent('B', { shiftKey: true }), repeat: true },
        { standaloneMode: false }
      )
    ).toBeNull();
    expect(resolveTimelapseKeyAction(keyEvent('b'), { standaloneMode: false })).toBeNull();
    expect(
      resolveTimelapseKeyAction(keyEvent('B', { shiftKey: true }), { standaloneMode: true })
    ).toBeNull();
    expect(resolveTimelapseKeyAction(keyEvent('t'), { standaloneMode: false })).toEqual({
      type: 'closeTimelapse',
    });
    expect(resolveTimelapseKeyAction(keyEvent('t'), { standaloneMode: true })).toBeNull();
    expect(
      resolveTimelapseKeyAction(keyEvent('T', { shiftKey: true }), { standaloneMode: false })
    ).toBeNull();
    expect(resolveTimelapseKeyAction(keyEvent('F', { shiftKey: true }), { standaloneMode: false })).toEqual({
      type: 'fitBoard',
    });
    expect(resolveTimelapseKeyAction(keyEvent('0'), { standaloneMode: false })).toEqual({
      type: 'fitBoard',
    });
    expect(resolveTimelapseKeyAction(keyEvent('0'), { standaloneMode: true })).toEqual({
      type: 'fitBoard',
    });
    expect(
      resolveTimelapseKeyAction(keyEvent('0', { shiftKey: true }), { standaloneMode: false })
    ).toBeNull();
    expect(resolveTimelapseKeyAction(keyEvent('+'), { standaloneMode: false })).toEqual({
      type: 'zoom',
      factor: 1.25,
    });
    expect(resolveTimelapseKeyAction(keyEvent('-'), { standaloneMode: true })).toEqual({
      type: 'zoom',
      factor: 1 / 1.25,
    });

    // 表示モード切替（アプリ内は 1〜4、スタンドアロンは 1〜3、5 は両方無視）
    expect(resolveTimelapseKeyAction(keyEvent('1'), { standaloneMode: true })).toEqual({
      type: 'selectOverlayMode',
      mode: 0,
    });
    expect(resolveTimelapseKeyAction(keyEvent('2'), { standaloneMode: true })).toEqual({
      type: 'selectOverlayMode',
      mode: 1,
    });
    expect(resolveTimelapseKeyAction(keyEvent('3'), { standaloneMode: true })).toEqual({
      type: 'selectOverlayMode',
      mode: 2,
    });
    expect(resolveTimelapseKeyAction(keyEvent('4'), { standaloneMode: true })).toBeNull();
    expect(resolveTimelapseKeyAction(keyEvent('3'), { standaloneMode: false })).toEqual({
      type: 'selectOverlayMode',
      mode: 2,
    });
    expect(resolveTimelapseKeyAction(keyEvent('4'), { standaloneMode: false })).toEqual({
      type: 'selectOverlayMode',
      mode: 3,
    });
    expect(resolveTimelapseKeyAction(keyEvent('5'), { standaloneMode: false })).toBeNull();
    expect(resolveTimelapseKeyAction(keyEvent('6'), { standaloneMode: false })).toEqual({
      type: 'selectOverlayMode',
      mode: 4,
    });
    expect(resolveTimelapseKeyAction(keyEvent('6'), { standaloneMode: true })).toEqual({
      type: 'selectOverlayMode',
      mode: 4,
    });

    // Ctrl / Meta / Alt 併用は無視
    expect(resolveTimelapseKeyAction(keyEvent('l', { ctrlKey: true }), { standaloneMode: false })).toBeNull();
    expect(resolveTimelapseKeyAction(keyEvent('f', { metaKey: true }), { standaloneMode: false })).toBeNull();
    expect(resolveTimelapseKeyAction(keyEvent(']', { altKey: true }), { standaloneMode: true })).toBeNull();

    // ショートカット一覧トグル
    expect(resolveTimelapseKeyAction(keyEvent('?', { shiftKey: true }), { standaloneMode: false })).toEqual({
      type: 'toggleShortcuts',
    });
    expect(resolveTimelapseKeyAction(keyEvent('?'), { standaloneMode: true })).toEqual({
      type: 'toggleShortcuts',
    });
  });

  it('getTimelapseShortcutGuide がアプリ内とスタンドアロン版で表示モード等を適切に出し分ける', () => {
    const appGuide = getTimelapseShortcutGuide(false);
    const standaloneGuide = getTimelapseShortcutGuide(true);

    expect(appGuide.some((item) => item.keys.includes('1〜4'))).toBe(true);
    expect(standaloneGuide.some((item) => item.keys.includes('1〜3'))).toBe(true);
    expect(appGuide.some((item) => item.keys.includes('Shift+B'))).toBe(true);
    expect(standaloneGuide.some((item) => item.keys.includes('Shift+B'))).toBe(false);
    expect(appGuide.some((item) => item.keys.includes('?'))).toBe(true);
    expect(standaloneGuide.some((item) => item.keys.includes('?'))).toBe(true);
  });

  it('buildStandaloneTimelapseHtmlFromStream が任意チャンク分割でも既存出力と完全一致する', async () => {
    const f0 = new Uint8Array([0x1f, 0x8b, 0x08, 0x00, 0x01, 0x02, 0x03]);
    const f1 = new Uint8Array([0x1f, 0x8b, 0x08, 0x00, 0x10, 0x20, 0x30, 0x40, 0x50]);
    const header: TimelapseBundleHeader = {
      version: 2,
      season_id: 9,
      season_number: 3,
      exported_at: '2026-12-10T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [{ id: 1, name: '勢力A', color_id: 1 }],
      frames: [
        { id: 100, tick_number: 0, board_width: 4, board_height: 4, created_at: 't0', gz_len: f0.length, encoding: 0 },
        {
          id: 101,
          tick_number: 1,
          board_width: 4, board_height: 4,
          created_at: 't1',
          gz_len: f1.length,
          encoding: 1,
          keyframe_id: 100,
        },
      ],
    };
    const rawBuf = encodeBundle(header, [f0, f1]);
    const rawBytes = new Uint8Array(rawBuf);
    const settings = { overlayMode: 1 as const, showFactionNames: true, showLeaderboard: false };
    const expectedHtml = await buildStandaloneTimelapseHtml(
      parseTimelapseBundle(rawBuf),
      'console.log("viewer");',
      settings
    ).text();

    // 1バイト境界 + 空チャンク混入でストリーミング供給
    const progressValues: Array<number | null> = [];
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        for (let i = 0; i < rawBytes.byteLength; i++) {
          if (i % 7 === 0) controller.enqueue(new Uint8Array(0));
          controller.enqueue(rawBytes.subarray(i, i + 1));
        }
        controller.close();
      },
    });

    const streamed = await buildStandaloneTimelapseHtmlFromStream(
      stream,
      'console.log("viewer");',
      settings,
      {
        totalBytes: rawBytes.byteLength,
        onProgress: (pct) => progressValues.push(pct),
      }
    );

    expect(streamed.header.season_id).toBe(9);
    expect(expectedHtml).toContain('Season #3');
    expect(await streamed.blob.text()).toBe(expectedHtml);
    expect(progressValues.at(-1)).toBe(100);
  });

  it('buildStandaloneTimelapseHtmlFromStream が破損・余剰バイト・AbortSignal を適切に処理する', async () => {
    const f0 = new Uint8Array([0x1f, 0x8b, 0x08, 0x00, 0xaa]);
    const header: TimelapseBundleHeader = {
      version: 2,
      season_id: 1,
      exported_at: '2026-12-10T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames: [{ id: 1, tick_number: 0, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't0', gz_len: f0.length }],
    };
    const validBytes = new Uint8Array(encodeBundle(header, [f0]));

    const toStream = (bytes: Uint8Array) =>
      new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(bytes);
          controller.close();
        },
      });

    const settings = { overlayMode: 0 as const, showFactionNames: false };
    expect(() => parseTimelapseBundle(validBytes.buffer, 2)).toThrow(/シーズン/);
    await expect(buildStandaloneTimelapseHtmlFromStream(
      toStream(validBytes), '', settings, { expectedSeasonId: 2 }
    )).rejects.toThrow(/シーズン/);

    // ストリームの先頭・末尾で応答が止まり、転送元の cancel も完了しない場合。
    for (const prefix of [null, validBytes]) {
      const cancel = new AbortController();
      let cancelled = false;
      const stalled = new ReadableStream<Uint8Array>({
        start(controller) { if (prefix) controller.enqueue(prefix); },
        pull() { queueMicrotask(() => cancel.abort()); },
        cancel() { cancelled = true; return new Promise<void>(() => {}); },
      }, { highWaterMark: 0 });
      await expect(buildStandaloneTimelapseHtmlFromStream(stalled, '', settings, {
        signal: cancel.signal,
      })).rejects.toMatchObject({ name: 'AbortError' });
      expect(cancelled).toBe(true);
      expect(stalled.locked).toBe(false);
    }

    // トランケート
    await expect(
      buildStandaloneTimelapseHtmlFromStream(
        toStream(validBytes.subarray(0, validBytes.byteLength - 1)),
        '',
        { overlayMode: 0, showFactionNames: true }
      )
    ).rejects.toThrow();

    // 余剰バイト
    const trailing = new Uint8Array(validBytes.byteLength + 2);
    trailing.set(validBytes, 0);
    await expect(
      buildStandaloneTimelapseHtmlFromStream(toStream(trailing), '', {
        overlayMode: 0,
        showFactionNames: true,
      })
    ).rejects.toThrow('総データ長');

    // AbortSignal による中断
    const ac = new AbortController();
    ac.abort();
    await expect(
      buildStandaloneTimelapseHtmlFromStream(toStream(validBytes), '', {
        overlayMode: 0,
        showFactionNames: true,
      }, { signal: ac.signal })
    ).rejects.toMatchObject({ name: 'AbortError' });
  });

  it('parseStandaloneTimelapseEmbedded が CRLF・空行・前後空白・末尾改行なしを正しく解析する', () => {
    const metaJson = JSON.stringify({
      version: 2,
      season_id: 2,
      exported_at: '2026-12-10T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames: [
        { id: 1, tick_number: 0, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't0' },
        { id: 2, tick_number: 1, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't1' },
      ],
      initial_settings: { overlayMode: 0, showFactionNames: true },
    });
    const framesText = '\r\n  AAAA  \r\n\n\tBBBB\t';
    const parsed = parseStandaloneTimelapseEmbedded(metaJson, framesText);
    expect(parsed.frameBase64List).toEqual(['AAAA', 'BBBB']);
  });

  it('buildStandaloneTimelapseHtml がカスタム gameTitle を HTML エスケープして <title> へ反映する', async () => {
    const gz = new Uint8Array([0x1f, 0x8b, 0x08, 0x00]);
    const blob = buildStandaloneTimelapseHtml(
      {
        header: {
          version: 2,
          season_id: 7,
          exported_at: '2026-12-10T00:00:00Z',
          max_layers: 10,
          assimilation_required_ticks: 10,
          factions: [],
          frames: [{ id: 1, tick_number: 0, board_width: 4, board_height: 4, created_at: 't0', gz_len: gz.length, encoding: 0 }],
        },
        frameGzList: [gz],
      },
      'console.log("ok");',
      {
        overlayMode: 0,
        showFactionNames: true,
        gameTitle: '新<勢力図>&"2026"',
      }
    );
    const html = await blob.text();
    expect(html).toContain('<title>新&lt;勢力図&gt;&amp;&quot;2026&quot; タイムラプス (Season #7)</title>');
  });

  it('長方形盤面 (12x6) でキャッシュ上限・差分適用・GPUランキング集計が正しく動作する', () => {
    expect(getTimelapseCacheLimit(1000, 500)).toBe(8);
    expect(getTimelapseCacheLimit(1000, 1000)).toBe(4);

    const bw = 12;
    const bh = 6;
    const raw = new Uint8Array(bw * bh * CELL_BYTES);
    const targetIdx = 5 * bw + 10; // (10, 5)
    const delta = new Uint8Array(8 + 4 + CELL_BYTES);
    delta.set([0x54, 0x4c, 0x44, 0x31], 0); // TLD1
    const dv = new DataView(delta.buffer);
    dv.setUint32(4, 1, true);
    dv.setUint32(8, targetIdx, true);
    delta.set([1, 7, 2, 1, 3, 0, 0, 0], 12);

    applyTimelapseDelta(raw, delta, bw, bh);
    expect(Array.from(raw.subarray(targetIdx * CELL_BYTES, (targetIdx + 1) * CELL_BYTES))).toEqual([
      1, 7, 2, 1, 3, 0, 0, 0,
    ]);

    const gpu = new Uint8Array(bw * bh * 4);
    for (let i = 0; i < bw * bh; i++) {
      gpu[i * 4 + 2] = 0xff;
      gpu[i * 4 + 3] = 0xff;
    }
    gpu[targetIdx * 4 + 2] = 3;
    gpu[targetIdx * 4 + 3] = 0;
    const snap = computeTimelapseLeaderboardFromGpu(gpu, bw, bh);
    expect(snap.totalLandCells).toBe(1);
    expect(snap.occupiedCells).toBe(1);
    expect(snap.entries).toEqual([{ factionId: 3, territoryCount: 1 }]);
  });

  it('loadStandaloneTimelapseFromDocument が新形式（分割要素）と旧形式（単一要素）を読み込みDOMテキストを解放する', () => {
    const metaJson = JSON.stringify({
      version: 2,
      season_id: 4,
      exported_at: '2026-12-16T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames: [
        { id: 1, tick_number: 0, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't0' },
        { id: 2, tick_number: 1, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't1' },
      ],
      initial_settings: { overlayMode: 0, showFactionNames: true },
    });

    // 新形式: フレーム単位に分割された要素を連結せず個別に読み取る
    const newFrameEls = [{ textContent: 'AAAA' }, { textContent: 'BBBB' }];
    const newDoc = {
      getElementById: (id: string) =>
        id === 'seiryokuzu-timelapse-meta' ? { textContent: metaJson } : null,
      querySelectorAll: (selector: string) =>
        selector === 'script.seiryokuzu-timelapse-frame' ? newFrameEls : [],
    };
    const newParsed = loadStandaloneTimelapseFromDocument(newDoc);
    expect(newParsed.frameBase64List).toEqual(['AAAA', 'BBBB']);
    expect(newFrameEls[0].textContent).toBe('');
    expect(newFrameEls[1].textContent).toBe('');

    // 旧形式: 単一の seiryokuzu-timelapse-frames 要素を引き続き読み込む
    const legacyFramesEl = { textContent: '\nAAAA\nBBBB\n' };
    const legacyDoc = {
      getElementById: (id: string) => {
        if (id === 'seiryokuzu-timelapse-meta') return { textContent: metaJson };
        if (id === 'seiryokuzu-timelapse-frames') return legacyFramesEl;
        return null;
      },
      querySelectorAll: () => [],
    };
    const legacyParsed = loadStandaloneTimelapseFromDocument(legacyDoc);
    expect(legacyParsed.frameBase64List).toEqual(['AAAA', 'BBBB']);
    expect(legacyFramesEl.textContent).toBe('');
  });

  it('512 MiB 上限付近の HTML 書き出しが単一文字列上限を超えても成功し先頭と末尾を読み戻せる', async () => {
    const frameBytesLen = 1024 * 1024; // 1 MiB / frame
    const frameCount = 512; // 合計 512 MiB (Base64 約 683 MiB > V8 単一文字列長上限 ~512M 文字)
    const firstFrame = new Uint8Array(frameBytesLen);
    firstFrame.set([0x1f, 0x8b, 0x08, 0x00, 0x11, 0x22, 0x33, 0x44], 0);
    firstFrame[frameBytesLen - 1] = 0x55;
    const middleFrame = new Uint8Array(frameBytesLen);
    middleFrame.fill(0x2a);
    const lastFrame = new Uint8Array(frameBytesLen);
    lastFrame.set([0x1f, 0x8b, 0x08, 0x00, 0xaa, 0xbb, 0xcc, 0xdd], 0);
    lastFrame[frameBytesLen - 1] = 0xee;

    const header: TimelapseBundleHeader = {
      version: 2,
      season_id: 99,
      season_number: 99,
      exported_at: '2026-12-16T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames: Array.from({ length: frameCount }, (_, i) => ({
        id: i + 1,
        tick_number: i,
        board_width: 4,
        board_height: 4,
        created_at: `t${i}`,
        gz_len: frameBytesLen,
        encoding: 0 as const,
      })),
    };
    const headerBytes = new TextEncoder().encode(JSON.stringify(header));
    const prefix = new Uint8Array(8);
    prefix.set([0x54, 0x4c, 0x42, 0x31], 0);
    new DataView(prefix.buffer).setUint32(4, headerBytes.byteLength, true);

    let step = -2;
    const stream = new ReadableStream<Uint8Array>({
      pull(controller) {
        if (step === -2) {
          controller.enqueue(prefix);
          step = -1;
        } else if (step === -1) {
          controller.enqueue(headerBytes);
          step = 0;
        } else if (step < frameCount) {
          if (step === 0) {
            controller.enqueue(firstFrame);
          } else if (step === frameCount - 1) {
            controller.enqueue(lastFrame);
          } else {
            controller.enqueue(middleFrame);
          }
          step++;
        } else {
          controller.close();
        }
      },
    });

    const { blob } = await buildStandaloneTimelapseHtmlFromStream(
      stream,
      'console.log("large-ok");',
      { overlayMode: 0, showFactionNames: true }
    );

    // 512 MiB の Base64 出力は V8 単一文字列長上限 (約 536 MiB) を超える
    expect(blob.size).toBeGreaterThan(600 * 1024 * 1024);

    // 先頭チャンクからメタデータと先頭フレーム要素を個別に読み戻せること
    const expectedFirstB64 = uint8ArrayToBase64(firstFrame);
    const expectedLastB64 = uint8ArrayToBase64(lastFrame);
    const headText = await blob.slice(0, expectedFirstB64.length + 128 * 1024).text();
    const tailText = await blob.slice(blob.size - (expectedLastB64.length + 4096)).text();

    const headFrames = extractStandaloneFrameElements(headText);
    const tailFrames = extractStandaloneFrameElements(tailText);
    expect(headFrames.length).toBeGreaterThanOrEqual(1);
    expect(tailFrames.length).toBeGreaterThanOrEqual(1);
    expect(headFrames[0]).toBe(expectedFirstB64);
    expect(tailFrames[tailFrames.length - 1]).toBe(expectedLastB64);
    expect(tailText).toContain('console.log("large-ok");');

    // 先頭・末尾のフレームバイト列が欠損なく復号できること
    const decodedFirst = base64ToUint8Array(headFrames[0]);
    const decodedLast = base64ToUint8Array(tailFrames[tailFrames.length - 1]);
    expect(decodedFirst.byteLength).toBe(frameBytesLen);
    expect(Array.from(decodedFirst.subarray(0, 8))).toEqual([0x1f, 0x8b, 0x08, 0x00, 0x11, 0x22, 0x33, 0x44]);
    expect(decodedFirst[frameBytesLen - 1]).toBe(0x55);
    expect(decodedLast.byteLength).toBe(frameBytesLen);
    expect(Array.from(decodedLast.subarray(0, 8))).toEqual([0x1f, 0x8b, 0x08, 0x00, 0xaa, 0xbb, 0xcc, 0xdd]);
    expect(decodedLast[frameBytesLen - 1]).toBe(0xee);
  }, 90_000);

  it('途中変更された勢力色と描画ルールをフレーム単位で復元し旧録画は従来値で読める', async () => {
    const faction = {
      id: 1,
      name: '勢力A',
      color_id: 12,
      color_history: [
        { from_frame_id: 1, color_id: 3 },
        { from_frame_id: 2, color_id: 12 },
      ],
    };
    expect(resolveTimelapseFactionColorId(faction, 1)).toBe(3);
    expect(resolveTimelapseFactionColorId(faction, 2)).toBe(12);
    // 旧録画（color_history なし）は現行 color_id にフォールバック
    expect(resolveTimelapseFactionColorId({ id: 2, name: '旧勢力', color_id: 7 }, 1)).toBe(7);

    // リーダーボードもフレーム時点の代表色を使用する
    const snap = { totalLandCells: 10, occupiedCells: 5, entries: [{ factionId: 1, territoryCount: 5 }] };
    const factionMap = new Map([[1, faction]]);
    expect(buildTimelapseLeaderboardRows(snap, null, factionMap, 1)[0].colorId).toBe(3);
    expect(buildTimelapseLeaderboardRows(snap, null, factionMap, 2)[0].colorId).toBe(12);

    // 描画ルール（max_layers / assimilation_required_ticks）の途中変更前後で量子化結果が変わる
    const fallback = { max_layers: 30, assimilation_required_ticks: 20 };
    const beforeRules = resolveTimelapseFrameRenderRules(
      { max_layers: 10, assimilation_required_ticks: 6 },
      fallback
    );
    const afterRules = resolveTimelapseFrameRenderRules(
      { max_layers: 30, assimilation_required_ticks: 20 },
      fallback
    );
    const legacyRules = resolveTimelapseFrameRenderRules({}, fallback);
    expect(beforeRules).toEqual({ maxLayers: 10, assimilationRequiredTicks: 6 });
    expect(afterRules).toEqual({ maxLayers: 30, assimilationRequiredTicks: 20 });
    expect(legacyRules).toEqual({ maxLayers: 30, assimilationRequiredTicks: 20 });

    // 同じ生セル（layers=5, assimilation=3）でも撮影当時のルールで別々にパックされる
    const raw = new Uint8Array(CELL_BYTES);
    raw[0] = 1; // land
    raw[1] = 3; // color
    raw[2] = 5; // layers
    raw[3] = 3 << 1; // assimilation=3, isCore=false
    raw[4] = 1; // faction_id=1
    const gpuBefore = new Uint8Array(4);
    const gpuAfter = new Uint8Array(4);
    packAllCellsToRgba8ui(raw, gpuBefore, 1, beforeRules.assimilationRequiredTicks, beforeRules.maxLayers, 1);
    packAllCellsToRgba8ui(raw, gpuAfter, 1, afterRules.assimilationRequiredTicks, afterRules.maxLayers, 1);
    expect(gpuBefore[1]).not.toBe(gpuAfter[1]);

    // スタンドアロン HTML 書き出しでもフレーム単位の描画ルールと color_history が保持される
    const gz = new Uint8Array([0x1f, 0x8b, 0x08, 0x00]);
    const html = await buildStandaloneTimelapseHtml(
      {
        header: {
          version: 2,
          season_id: 1,
          exported_at: '2026-12-16T00:00:00Z',
          max_layers: 30,
          assimilation_required_ticks: 20,
          factions: [faction],
          frames: [
            { id: 1, tick_number: 0, encoding: 0, board_width: 4, board_height: 4, created_at: 't0', gz_len: gz.length, max_layers: 10, assimilation_required_ticks: 6 },
            { id: 2, tick_number: 1, encoding: 0, board_width: 4, board_height: 4, created_at: 't1', gz_len: gz.length, max_layers: 30, assimilation_required_ticks: 20 },
          ],
        },
        frameGzList: [gz, gz],
      },
      'console.log("ok");',
      { overlayMode: 0, showFactionNames: true }
    ).text();
    const metaMatch = html.match(/<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/);
    const embedded = parseStandaloneTimelapseEmbedded(metaMatch![1], extractStandaloneFrameElements(html));
    expect(embedded.meta.frames[0].max_layers).toBe(10);
    expect(embedded.meta.frames[1].max_layers).toBe(30);
    expect(resolveTimelapseFactionColorId(embedded.meta.factions[0], 1)).toBe(3);
    expect(resolveTimelapseFactionColorId(embedded.meta.factions[0], 2)).toBe(12);
  });

  it('HTMLに引き継いだ保存時の識別子で、正しい長さの別盤面と差分の入れ替わりを検出する', async () => {
    const gzip = async (input: Uint8Array<ArrayBuffer>) => new Uint8Array(await new Response(
      new Blob([input]).stream().pipeThrough(new CompressionStream('gzip'))
    ).arrayBuffer());
    const board = new Uint8Array(4 * 2 * CELL_BYTES);
    const changed = board.slice();
    changed[0] = 1;
    const emptyDelta = new Uint8Array([84, 76, 68, 49, 0, 0, 0, 0]);
    const frameGzList = await Promise.all([board, emptyDelta, changed, changed].map(gzip));
    const full = {
      id: 1, tick_number: 0, board_width: 4, board_height: 2, encoding: 0 as const, created_at: 't',
      content_hash: 'r1:09bcb0c5a753f4f6788d075d4810bd10', gz_len: frameGzList[0].length,
    };
    const changedHash = 'r1:acf199502fbff9260ef57f3845a9ac9b';
    const header: TimelapseBundleHeader = {
      version: 2, season_id: 1, exported_at: 't', max_layers: 10, assimilation_required_ticks: 10, factions: [],
      frames: [
        full,
        { ...full, id: 2, encoding: 1, keyframe_id: 1, gz_len: frameGzList[1].length, content_hash: changedHash },
        { ...full, id: 3, gz_len: frameGzList[2].length },
        { ...full, id: 4, gz_len: frameGzList[3].length, content_hash: changedHash },
      ],
    };
    const html = await buildStandaloneTimelapseHtml({ header, frameGzList }, '', {
      overlayMode: 0, showFactionNames: false,
    }).text();
    const metadata = html.match(/<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/);
    const embedded = parseStandaloneTimelapseEmbedded(metadata![1], extractStandaloneFrameElements(html));
    expect(embedded.meta.frames[0].content_hash).toBe(full.content_hash);
    const replay = new TimelapseFrameReconstructor(embedded.meta.frames, embedded.frameBase64List);
    expect(await replay.reconstructAt(0)).toEqual(board);
    await expect(replay.reconstructAt(1)).rejects.toThrow(/#2.*一致/);
    expect(replay.getCurrent()).toBeNull();
    await expect(replay.reconstructAt(2)).rejects.toThrow(/#3.*一致/);
    expect(await replay.reconstructAt(3)).toEqual(changed);
  });

  it('途中の破損フレームを挟んでも次の全量フレームを検索して復元を継続できる', async () => {
    const compressGzip = async (raw: Uint8Array<ArrayBuffer>): Promise<Uint8Array<ArrayBuffer>> => {
      const cs = new CompressionStream('gzip');
      const stream = new Blob([raw]).stream().pipeThrough(cs);
      return new Uint8Array(await new Response(stream).arrayBuffer());
    };
    const raw0 = new Uint8Array(4 * 4 * CELL_BYTES);
    raw0[0] = 1;
    const raw2 = new Uint8Array(4 * 4 * CELL_BYTES);
    raw2[0] = 1;
    raw2[4] = 5;
    const gz0 = await compressGzip(raw0);
    const gz2 = await compressGzip(raw2);

    const frames = [
      { id: 1, tick_number: 0, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't0' },
      { id: 2, tick_number: 1, encoding: 1 as const, keyframe_id: 1, board_width: 4, board_height: 4, created_at: 't1' },
      { id: 3, tick_number: 2, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't2' },
    ];
    const b64List = [uint8ArrayToBase64(gz0), 'INVALID_CORRUPTED_BASE64!!!', uint8ArrayToBase64(gz2)];
    const reconstructor = new TimelapseFrameReconstructor(frames, b64List);

    // 破損したフレーム 1 では失敗する
    await expect(reconstructor.reconstructAt(1)).rejects.toThrow();

    // 次の全量フレーム (index 2) を見つけて移動すれば正常に回復できる
    const nextKf = findNextKeyframeIndex(frames, 1);
    expect(nextKf).toBe(2);
    expect(findNextKeyframeIndex(frames, 2)).toBeNull();
    const recovered = await reconstructor.reconstructAt(nextKf!);
    expect(recovered?.[4]).toBe(5);
  });

  it('長さ0フレームを parseTimelapseBundle・HTML生成で拒否し、旧HTMLの欠損位置をエラーで示す', async () => {
    const emptyGz = new Uint8Array(0);
    const zeroHeader: TimelapseBundleHeader = {
      version: 2,
      season_id: 1,
      exported_at: '2026-12-16T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames: [
        { id: 1, tick_number: 0, encoding: 0, board_width: 4, board_height: 4, created_at: 't0', gz_len: 0 },
      ],
    };
    const zeroBuf = encodeBundle(zeroHeader, [emptyGz]);
    expect(() => parseTimelapseBundle(zeroBuf)).toThrow('#1');
    expect(() =>
      buildStandaloneTimelapseHtml(
        { header: zeroHeader, frameGzList: [emptyGz] },
        '',
        { overlayMode: 0, showFactionNames: true }
      )
    ).toThrow('#1');
    await expect(
      buildStandaloneTimelapseHtmlFromStream(
        new ReadableStream({
          start(c) {
            c.enqueue(new Uint8Array(zeroBuf));
            c.close();
          },
        }),
        '',
        { overlayMode: 0, showFactionNames: true }
      )
    ).rejects.toThrow('#1');

    // 旧形式 HTML でフレーム数が欠けている場合は欠損位置 (#2) を明示する
    const metaJson = JSON.stringify({
      version: 2,
      season_id: 1,
      exported_at: '2026-12-16T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames: [
        { id: 1, tick_number: 0, encoding: 0, board_width: 4, board_height: 4, created_at: 't0' },
        { id: 2, tick_number: 1, encoding: 0, board_width: 4, board_height: 4, created_at: 't1' },
      ],
      initial_settings: { overlayMode: 0, showFactionNames: true },
    });
    expect(() => parseStandaloneTimelapseEmbedded(metaJson, 'AAAA\n')).toThrow('#2');
  });

  it('TLD2 連番付き差分で途中の欠損を検出し次の正常な全量フレームから再開でき、TLD1 旧形式も読める', async () => {
    const compressGzip = async (raw: Uint8Array<ArrayBuffer>): Promise<Uint8Array<ArrayBuffer>> => {
      const cs = new CompressionStream('gzip');
      const stream = new Blob([raw]).stream().pipeThrough(cs);
      return new Uint8Array(await new Response(stream).arrayBuffer());
    };
    const encodeTld2 = (
      seq: number,
      entries: Array<{ idx: number; cell: number[] }>
    ): Uint8Array<ArrayBuffer> => {
      const buf = new ArrayBuffer(12 + entries.length * 12);
      const out = new Uint8Array(buf);
      out.set([0x54, 0x4c, 0x44, 0x32], 0); // TLD2
      const dv = new DataView(buf);
      dv.setUint32(4, seq, true);
      dv.setUint32(8, entries.length, true);
      let prev = 0;
      for (let i = 0; i < entries.length; i++) {
        const delta = i === 0 ? entries[i].idx : entries[i].idx - prev;
        dv.setUint32(12 + i * 4, delta, true);
        prev = entries[i].idx;
      }
      const cellsOff = 12 + entries.length * 4;
      for (let i = 0; i < entries.length; i++) {
        out.set(entries[i].cell, cellsOff + i * CELL_BYTES);
      }
      return out;
    };

    const raw0 = new Uint8Array(4 * 4 * CELL_BYTES);
    raw0[0] = 1;
    const rawKf2 = new Uint8Array(4 * 4 * CELL_BYTES);
    rawKf2[0] = 1;
    rawKf2[4] = 9;

    const gz0 = await compressGzip(raw0);
    const gzD1 = await compressGzip(encodeTld2(1, [{ idx: 1, cell: [1, 2, 1, 0, 1, 0, 0, 0] }]));
    // 途中 (seq=2) が欠けて seq=3 が並んでいる状態
    const gzD3Missing = await compressGzip(encodeTld2(3, [{ idx: 2, cell: [1, 3, 1, 0, 2, 0, 0, 0] }]));
    const gzKf2 = await compressGzip(rawKf2);

    const frames = [
      { id: 1, tick_number: 0, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't0' },
      { id: 2, tick_number: 1, encoding: 1 as const, keyframe_id: 1, board_width: 4, board_height: 4, created_at: 't1' },
      { id: 3, tick_number: 3, encoding: 1 as const, keyframe_id: 1, board_width: 4, board_height: 4, created_at: 't3' },
      { id: 4, tick_number: 4, encoding: 0 as const, board_width: 4, board_height: 4, created_at: 't4' },
    ];
    const reconstructor = new TimelapseFrameReconstructor(frames, [
      uint8ArrayToBase64(gz0),
      uint8ArrayToBase64(gzD1),
      uint8ArrayToBase64(gzD3Missing),
      uint8ArrayToBase64(gzKf2),
    ]);

    // seq=1 は正常に復元できる
    const r1 = await reconstructor.reconstructAt(1);
    expect(r1?.[8 + 4]).toBe(1);

    // 途中の seq=2 が欠けた index 2 (seq=3) は欠損検出でエラーになる
    await expect(reconstructor.reconstructAt(2)).rejects.toThrow('欠損');

    // 次の正常な全量フレーム (index 3) から問題なく再開できる
    const r3 = await reconstructor.reconstructAt(3);
    expect(r3?.[4]).toBe(9);
  });

  it('更新混在で旧ビューアが返った場合は互換形式へ切り替え、上限超過時は保存を拒否する', async () => {
    // 旧ビューアは seiryokuzu-timelapse-frames のみ持ち、新形式マーカーを持たない
    const legacyViewer = 'document.getElementById("seiryokuzu-timelapse-frames");';
    const newViewer = `/* ${STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER} */ document.querySelectorAll(".seiryokuzu-timelapse-frame");`;
    expect(viewerSupportsSplitTimelapseFormat(legacyViewer)).toBe(false);
    expect(viewerSupportsSplitTimelapseFormat(newViewer)).toBe(true);

    const payload0 = new Uint8Array([0x1f, 0x8b, 1, 2, 3, 4]);
    const payload1 = new Uint8Array([0x1f, 0x8b, 5, 6, 7, 8]);
    const header: TimelapseBundleHeader = {
      version: 2,
      season_id: 1,
      season_number: 1,
      exported_at: '2026-12-16T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [],
      frames: [
        { id: 1, tick_number: 0, board_width: 4, board_height: 4, created_at: 't0', encoding: 0, gz_len: payload0.byteLength },
        { id: 2, tick_number: 1, board_width: 4, board_height: 4, created_at: 't1', encoding: 0, gz_len: payload1.byteLength },
      ],
    };
    const bundleBytes = new Uint8Array(encodeBundle(header, [payload0, payload1]));
    const parsed = parseTimelapseBundle(bundleBytes.buffer);

    // 旧ビューア互換モード (legacy): 単一 #seiryokuzu-timelapse-frames 要素で出力され、旧形式読込で復元可能
    const legacyBlob = buildStandaloneTimelapseHtml(parsed, legacyViewer, {
      overlayMode: 0,
      showFactionNames: true,
    }, { format: 'legacy' });
    const legacyHtml = await legacyBlob.text();
    expect(legacyHtml).toContain('<script id="seiryokuzu-timelapse-frames" type="text/plain">');
    expect(legacyHtml).not.toContain('class="seiryokuzu-timelapse-frame"');

    const toStream = (bytes: Uint8Array) =>
      new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(bytes);
          controller.close();
        },
      });
    const streamedLegacy = await buildStandaloneTimelapseHtmlFromStream(
      toStream(bundleBytes),
      legacyViewer,
      { overlayMode: 0, showFactionNames: true },
      { format: 'legacy' }
    );
    expect(await streamedLegacy.blob.text()).toBe(legacyHtml);

    // 互換形式の出力を loadStandaloneTimelapseFromDocument で読み戻せる
    const metaMatch = legacyHtml.match(/<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/);
    const framesMatch = legacyHtml.match(/<script id="seiryokuzu-timelapse-frames" type="text\/plain">([\s\S]*?)<\/script>/);
    const loaded = loadStandaloneTimelapseFromDocument({
      getElementById(id: string) {
        if (id === 'seiryokuzu-timelapse-meta') return { textContent: metaMatch?.[1] ?? '' };
        if (id === 'seiryokuzu-timelapse-frames') return { textContent: framesMatch?.[1] ?? '' };
        return null;
      },
      querySelectorAll() {
        return [];
      },
    });
    expect(loaded.frameBase64List).toEqual([
      uint8ArrayToBase64(payload0),
      uint8ArrayToBase64(payload1),
    ]);

    // 旧ビューア互換上限を超える場合は保存を拒否する（開けないHTMLを作らない）
    expect(() =>
      buildStandaloneTimelapseHtml(parsed, legacyViewer, { overlayMode: 0, showFactionNames: true }, {
        format: 'legacy',
        maxLegacyFramesChars: 10,
      })
    ).toThrow('旧版');
    await expect(
      buildStandaloneTimelapseHtmlFromStream(
        toStream(bundleBytes),
        legacyViewer,
        { overlayMode: 0, showFactionNames: true },
        { format: 'legacy', maxLegacyFramesChars: 10 }
      )
    ).rejects.toThrow('旧版');
  });

  it('resolveTimelapseAlliancesForFrame resolves alliance snapshots by frame id', () => {
    const history = [
      {
        from_frame_id: 10,
        alliances: [{ id: 1, name: '北盟', color_id: 3, members: [1, 2] }],
      },
      {
        from_frame_id: 25,
        alliances: [{ id: 1, name: '北盟', color_id: 4, members: [1, 2, 3] }],
      },
      {
        from_frame_id: 40,
        alliances: [],
      },
    ];
    expect(resolveTimelapseAlliancesForFrame(undefined, 10)).toEqual([]);
    expect(resolveTimelapseAlliancesForFrame(history, 9)).toEqual([]);
    expect(resolveTimelapseAlliancesForFrame(history, 10)).toEqual(history[0].alliances);
    expect(resolveTimelapseAlliancesForFrame(history, 24)).toEqual(history[0].alliances);
    expect(resolveTimelapseAlliancesForFrame(history, 25)).toEqual(history[1].alliances);
    expect(resolveTimelapseAlliancesForFrame(history, 40)).toEqual([]);

    // 履歴がない／適用前のフレームでは外交スナップショットの同盟へフォールバックし、明示的な解散は空配列を保つ
    const diplomacy = [
      {
        from_frame_id: 5,
        state: { alliances: [{ id: 2, name: '外交盟', color_id: 6, members: [4, 5] }] },
      },
      {
        from_frame_id: 40,
        state: { alliances: [{ id: 2, name: '外交残存', color_id: 6, members: [4, 5] }] },
      },
    ];
    expect(resolveTimelapseAlliancesForFrame(undefined, 5, diplomacy)).toEqual(
      diplomacy[0].state.alliances
    );
    expect(resolveTimelapseAlliancesForFrame(history, 9, diplomacy)).toEqual(
      diplomacy[0].state.alliances
    );
    expect(resolveTimelapseAlliancesForFrame(history, 10, diplomacy)).toEqual(history[0].alliances);
    expect(resolveTimelapseAlliancesForFrame(history, 40, diplomacy)).toEqual([]);
  });

  it('resolveStandaloneOverlayMode preserves supported modes including alliance and falls back unsupported modes', () => {
    expect(resolveStandaloneOverlayMode(0)).toBe(0);
    expect(resolveStandaloneOverlayMode(1)).toBe(1);
    expect(resolveStandaloneOverlayMode(2)).toBe(2);
    expect(resolveStandaloneOverlayMode(4)).toBe(4);
    expect(resolveStandaloneOverlayMode(6)).toBe(6);
    expect(resolveStandaloneOverlayMode(3)).toBe(0);
    expect(resolveStandaloneOverlayMode(5)).toBe(0);
    expect(resolveStandaloneOverlayMode(7)).toBe(0);
    expect(resolveStandaloneOverlayMode(undefined)).toBe(0);
  });

  it('buildStandaloneTimelapseHtml and stream variant preserve alliance overlayMode in initial_settings', async () => {
    const payload = new Uint8Array([0x1f, 0x8b, 0x08, 0x00]);
    const expiry = {
      id: 1, tick_number: 0, kind: 'truce_expired', faction_a: 1, faction_b: 3, created_at: 't1',
      payload: { a: 1, b: 3, remaining_ticks: 20, resumed_war: false, defender: null, joining: false },
    };
    const header: TimelapseBundleHeader = {
      events: [expiry],
      diplomacy_snapshots: [{ from_frame_id: 1, state: {
        wars: [{ a: 1, b: 3, a_captures: 5, b_captures: 1, war_id: 2 }],
        campaigns: [1, 2].map(id => ({ id, parent_id: 1, parent_defense_name: 'BC', archived: id === 1,
          origin: 1, target: id + 1, members: [
            { fid: 1, attacking: true, joined: true, alive: true, captured: id, lost: 1 },
            { fid: id + 1, attacking: false, joined: true, alive: true, captured: 1, lost: id },
          ] })),
      } }],
      version: 2,
      season_id: 7,
      exported_at: '2026-12-20T00:00:00Z',
      max_layers: 10,
      assimilation_required_ticks: 10,
      factions: [{ id: 1, name: 'F1', color_id: 2 }],
      alliance_history: [
        { from_frame_id: 1, alliances: [{ id: 1, name: '北盟', color_id: 3, members: [1] }] },
      ],
      frames: [
        {
          id: 1,
          tick_number: 0,
          board_width: 2,
          board_height: 2,
          created_at: '2026-12-20T00:00:00Z',
          encoding: 0,
          gz_len: payload.byteLength,
        },
      ],
    };
    const headerBytes = new TextEncoder().encode(JSON.stringify(header));
    const bundleBytes = new Uint8Array(8 + headerBytes.byteLength + payload.byteLength);
    bundleBytes.set([0x54, 0x4c, 0x42, 0x31], 0);
    new DataView(bundleBytes.buffer).setUint32(4, headerBytes.byteLength, true);
    bundleBytes.set(headerBytes, 8);
    bundleBytes.set(payload, 8 + headerBytes.byteLength);
    const parsed = parseTimelapseBundle(bundleBytes.buffer, 7);
    const viewerScript = `/* ${STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER} */`;

    const htmlBlob = buildStandaloneTimelapseHtml(parsed, viewerScript, {
      overlayMode: 4,
      showFactionNames: true,
    });
    const html = await htmlBlob.text();
    const metaMatch = html.match(/<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/);
    expect(metaMatch).not.toBeNull();
    const meta = JSON.parse(metaMatch![1]);
    expect(meta.initial_settings.overlayMode).toBe(4);
    expect(meta.alliance_history).toEqual(header.alliance_history);
    expect(meta.events).toEqual([expiry]);
    const { recordedCampaigns } = await import('./timelapse/leaderboard');
    expect(meta.diplomacy_snapshots).toEqual(header.diplomacy_snapshots);
    const state = meta.diplomacy_snapshots[0].state;
    const groups = recordedCampaigns(state.campaigns, new Map([[2, state.wars]]));
    expect(groups).toHaveLength(1);
    expect(groups[0].sources.map(s => s.id)).toEqual([1, 2]);
    expect(groups[0].scores.get(1)).toEqual({ captured: 8, lost: 3 });
    expect(groups[0].scores.get(3)).toEqual({ captured: 2, lost: 7 });
    expect(recordedCampaigns(groups[0].sources.map(s => ({ ...s, parent_id: undefined })))).toHaveLength(2);
    const summary = formatTimelapseEventSummary(expiry, new Map(), 1);
    expect(summary.text).toContain('再設定後の残り20Tick');
    expect(summary.tone).toBe('peace');
    expect(formatTimelapseEventSummary(meta.events[0], new Map(), 1)).toEqual(summary);

    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(bundleBytes);
        controller.close();
      },
    });
    const streamed = await buildStandaloneTimelapseHtmlFromStream(stream, viewerScript, {
      overlayMode: 4,
      showFactionNames: true,
    });
    const streamedHtml = await streamed.blob.text();
    const streamedMatch = streamedHtml.match(/<script id="seiryokuzu-timelapse-meta" type="application\/json">([\s\S]*?)<\/script>/);
    expect(streamedMatch).not.toBeNull();
    const streamedMeta = JSON.parse(streamedMatch![1]);
    expect(streamedMeta.initial_settings.overlayMode).toBe(4);
    expect(streamedMeta.alliance_history).toEqual(header.alliance_history);
    expect(streamedMeta.diplomacy_snapshots).toEqual(header.diplomacy_snapshots);
    expect(streamedMeta.events).toEqual([expiry]);
  });

  it('resolveTimelapseDiplomacyState が二分探索で各フレーム時点の外交状態を解決する', () => {
    const snapshots = [
      { from_frame_id: 2, state: { wars: [{ a: 1, b: 2, a_captures: 0, b_captures: 0 }] } },
      { from_frame_id: 5, state: { wars: [{ a: 1, b: 2, a_captures: 4, b_captures: 1 }] } },
      { from_frame_id: 9, state: { wars: [] } },
    ];
    expect(resolveTimelapseDiplomacyState(undefined, 2)).toBeNull();
    expect(resolveTimelapseDiplomacyState(snapshots, 1)).toBeNull();
    expect(resolveTimelapseDiplomacyState(snapshots, 2)?.wars?.[0]?.a_captures).toBe(0);
    expect(resolveTimelapseDiplomacyState(snapshots, 4)?.wars?.[0]?.a_captures).toBe(0);
    expect(resolveTimelapseDiplomacyState(snapshots, 5)?.wars?.[0]?.a_captures).toBe(4);
    expect(resolveTimelapseDiplomacyState(snapshots, 10)?.wars).toEqual([]);
  });

  it('resolveTimelapseFrameEvents・findFrameIndexForEvent・buildTimelapseSeekbarEventMarkers が同一Tick内開戦→停戦を含む区間を正しく解決する', () => {
    const frames = [
      { id: 1, last_event_id: 0 },
      { id: 2, last_event_id: 2 },
      { id: 3, last_event_id: 2 },
      { id: 4, last_event_id: 3 },
    ];
    const events = [
      { id: 1, tick_number: 1, kind: 'war_declared', faction_a: 1, faction_b: 2, payload: { attacker: 1, defender: 2 }, created_at: 't1' },
      { id: 2, tick_number: 1, kind: 'war_ended', faction_a: 1, faction_b: 2, payload: { a: 1, b: 2, a_captures: 5, b_captures: 2, reason: 'ceasefire' }, created_at: 't2' },
      { id: 3, tick_number: 3, kind: 'faction_extinct', faction_a: 2, payload: { faction_id: 2, reason: 'annihilated' }, created_at: 't3' },
    ];

    const f1 = resolveTimelapseFrameEvents(events, frames, 1);
    expect(f1.frameEvents.map((e) => e.id)).toEqual([1, 2]);
    expect(f1.cumulativeEvents.map((e) => e.id)).toEqual([1, 2]);

    const f2 = resolveTimelapseFrameEvents(events, frames, 2);
    expect(f2.frameEvents).toEqual([]);
    expect(f2.cumulativeEvents.map((e) => e.id)).toEqual([1, 2]);

    expect(findFrameIndexForEvent(frames, 1)).toBe(1);
    expect(findFrameIndexForEvent(frames, 3)).toBe(3);
    expect(findFrameIndexForEvent(frames, 99)).toBeNull();

    expect(buildTimelapseSeekbarEventMarkers(events, frames)).toEqual([
      { index: 1, kind: 'war' },
      { index: 3, kind: 'extinct' },
    ]);

    const fmap = new Map([
      [1, { id: 1, name: '赤国', color_id: 1 }],
      [2, { id: 2, name: '青国', color_id: 2 }],
    ]);
    const resumed = { ...events[0], faction_a: 2, faction_b: 1, kind: 'war_joined',
      payload: { faction_id: 2, reason: 'truce_expired', targets: [1] } };
    expect(formatTimelapseEventSummary(resumed, fmap, 2).text).toBe('青国 が不可侵満了で自動参戦');
    expect(formatTimelapseEventSummary({ ...resumed, kind: 'war_pair_started' }, fmap, 2).text)
      .toBe('青国 と 赤国 が不可侵満了で交戦開始');
    expect(formatTimelapseEventSummary({ ...resumed, kind: 'truce_expired',
      payload: { a:1, b:2, resumed_war:true } }, fmap, 2).text).toBe('赤国・青国 の不可侵期間が終了');
    for (const [reason, label] of [['dissolved', '自主解散'], ['admin_deleted', '管理者による削除'],
      ['leader_deleted', '勢力主の削除'], ['annexed', '併合'], ['extinct', '滅亡']]) {
      const summary = formatTimelapseEventSummary({ ...events[1], payload: { reason } }, fmap, 2);
      expect(summary.badge).toBe('終戦');
      expect(summary.text).toContain(label + 'により終戦');
    }
    const endedSummary = formatTimelapseEventSummary(events[1], fmap, 2);
    expect(endedSummary.badge).toBe('停戦');
    expect(endedSummary.text).toContain('戦績 5-2');
  });

  it('W キーで交戦線トグルアクションを解決し、ショートカット一覧にも含まれる', () => {
    expect(
      resolveTimelapseKeyAction(
        { key: 'w', shiftKey: false, ctrlKey: false, metaKey: false, altKey: false },
        { standaloneMode: false }
      )
    ).toEqual({ type: 'toggleWarLines' });
    expect(getTimelapseShortcutGuide(false).some((item) => item.keys.includes('W'))).toBe(true);
  });

  it('建国・独立・勢力解散・攻撃元付き滅亡を整形できる', () => {
    const fmap = new Map([
      [1, { id: 1, name: '本国', color_id: 1 }],
      [2, { id: 2, name: '新興国', color_id: 2 }],
    ]);

    expect(
      formatTimelapseEventSummary(
        { id: 1, tick_number: 1, kind: 'faction_created', faction_a: 1, payload: { faction_id: 1, name: '本国' }, created_at: 't1' },
        fmap,
        1
      )
    ).toEqual({ badge: '建国', tone: 'faction', text: '本国 が建国' });

    expect(
      formatTimelapseEventSummary(
        {
          id: 2,
          tick_number: 2,
          kind: 'faction_seceded',
          faction_a: 2,
          faction_b: 1,
          payload: { faction_id: 2, origin_faction_id: 1, name: '新興国', origin_name: '本国', seceded_cells: 120 },
          created_at: 't2',
        },
        fmap,
        2
      )
    ).toEqual({ badge: '独立', tone: 'faction', text: '新興国 が 本国 から独立（120マス）' });

    expect(
      formatTimelapseEventSummary(
        { id: 3, tick_number: 3, kind: 'faction_dissolved', faction_a: 2, payload: { faction_id: 2, reason: 'leader' }, created_at: 't3' },
        fmap,
        3
      )
    ).toEqual({ badge: '解散', tone: 'extinct', text: '新興国 が解散' });

    expect(
      formatTimelapseEventSummary(
        { id: 4, tick_number: 4, kind: 'faction_dissolved', faction_a: 2, payload: { faction_id: 2, reason: 'empty_faction' }, created_at: 't4' },
        fmap,
        4
      )
    ).toEqual({ badge: '解散', tone: 'extinct', text: '新興国 が無人・無領土のため解散' });

    expect(
      formatTimelapseEventSummary(
        { id: 5, tick_number: 5, kind: 'faction_extinct', faction_a: 2, faction_b: 1, payload: { faction_id: 2, attacker_id: 1, reason: 'no_territory' }, created_at: 't5' },
        fmap,
        5
      )
    ).toEqual({ badge: '滅亡', tone: 'extinct', text: '新興国 が 本国 に滅ぼされた' });
  });

  it('建国・独立・解散は保存済み当時名を優先し、他イベントは初回確定フレーム名で改名前後を固定する', () => {
    const frames = [
      { id: 10, last_event_id: 2 },
      { id: 20, last_event_id: 3 },
    ];
    const events = [
      {
        id: 1,
        tick_number: 1,
        kind: 'faction_created',
        faction_a: 1,
        payload: { faction_id: 1, name: '初代帝国' },
        created_at: 't1',
      },
      {
        id: 2,
        tick_number: 1,
        kind: 'war_declared',
        faction_a: 1,
        faction_b: 2,
        payload: { attacker: 1, defender: 2 },
        created_at: 't2',
      },
      {
        id: 3,
        tick_number: 2,
        kind: 'war_ended',
        faction_a: 1,
        faction_b: 2,
        payload: { a: 1, b: 2, a_captures: 3, b_captures: 1, reason: 'ceasefire' },
        created_at: 't3',
      },
    ];
    const factionMap = new Map([
      [
        1,
        {
          id: 1,
          name: '新帝国',
          color_id: 1,
          name_history: [
            { from_frame_id: 10, name: '旧帝国' },
            { from_frame_id: 20, name: '新帝国' },
          ],
        },
      ],
      [2, { id: 2, name: '青国', color_id: 2 }],
    ]);

    const map = buildTimelapseEventFrameIdMap(events, frames);
    expect(map.get(1)).toBe(10);
    expect(map.get(2)).toBe(10);
    expect(map.get(3)).toBe(20);

    // 改名後フレーム (20) で表示しても、保存済み当時名・初回確定フレーム名が維持される
    expect(formatTimelapseEventSummary(events[0], factionMap, map.get(1) ?? 20).text).toBe('初代帝国 が建国');
    expect(formatTimelapseEventSummary(events[1], factionMap, map.get(2) ?? 20).text).toBe('旧帝国 が 青国 へ宣戦布告');
    expect(formatTimelapseEventSummary(events[2], factionMap, map.get(3) ?? 20).text).toContain('新帝国 vs 青国');

    for (const [reason, label] of [
      ['extinct', '滅亡'], ['annexed', '併合'], ['dissolved', '自主解散'],
      ['admin_deleted', '管理者による削除'], ['leader_deleted', '勢力主の削除'], ['unknown', '保護解除'],
    ]) {
      const summary = formatTimelapseEventSummary({
        ...events[2], kind: 'protectorate_ended', payload: { reason },
      }, factionMap, 20);
      expect(summary.text).toContain(label);
    }

    // 旧録画 (last_event_id なし) ではマップが空になり既存フォールバックを維持
    const legacyMap = buildTimelapseEventFrameIdMap(events, [{ id: 10 }, { id: 20 }]);
    expect(legacyMap.size).toBe(0);
    expect(formatTimelapseEventSummary(events[1], factionMap, legacyMap.get(2) ?? 20).text).toBe(
      '新帝国 が 青国 へ宣戦布告'
    );
  });

  it('war_joined の同時参戦 entrants を1回ずつ表示し、旧形式も維持する', () => {
    const factionMap = new Map([
      [2, { id: 2, name: '攻撃同盟B', color_id: 2 }],
      [4, { id: 4, name: '防衛同盟D', color_id: 4 }],
    ]);
    const withEntrants = {
      id: 1,
      tick_number: 5,
      kind: 'war_joined' as const,
      faction_a: 2,
      faction_b: 3,
      payload: { faction_id: 2, war_id: 1, reason: 'invited', targets: [3, 4], entrants: [2, 4, 4] },
      created_at: 't1',
    };
    const legacy = {
      id: 2,
      tick_number: 6,
      kind: 'war_joined' as const,
      faction_a: 2,
      faction_b: 3,
      payload: { faction_id: 2, war_id: 1, reason: 'invited', targets: [3] },
      created_at: 't2',
    };
    expect(formatTimelapseEventSummary(withEntrants, factionMap, 10).text).toBe(
      '攻撃同盟B が同盟戦に参戦（同時参戦: 防衛同盟D）'
    );
    expect(formatTimelapseEventSummary(legacy, factionMap, 10).text).toBe(
      '攻撃同盟B が同盟戦に参戦'
    );
  });
});

it('講和割譲の当時名を改名後も表示する', () => {
  const event = { id: 5, tick_number: 10, created_at: '2026-12-28', kind: 'cession', faction_a: 3, faction_b: 4,
    payload: { from_name:'旧国A', to_name:'旧国B', cell_count:3 } } as Parameters<typeof formatTimelapseEventSummary>[0];
  const text = formatTimelapseEventSummary(event, new Map(), 2).text;
  expect(text).toContain('旧国A');
  expect(text).toContain('旧国B');
});
