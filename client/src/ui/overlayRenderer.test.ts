import { afterEach, describe, expect, it, vi } from 'vitest';
import { CELL_BYTES, GPU_SEA_FACTION_ID, packCellToRgba8ui } from '../shared/protocol';
import { SharedBoardBuffers } from '../shared/sab';
import {
  drawAutoPaintDragPreview,
  drawAutoPaintOverlay,
  drawLayerHeatmapValues,
  drawLogHighlightOverlay,
  renderOverlayFrame,
  type OverlayRenderParams,
} from './overlayRenderer';

function createBuffers(boardSize: number, seq: number): SharedBoardBuffers {
  const total = boardSize * boardSize;
  const rawCellsBuffer = new ArrayBuffer(total * CELL_BYTES);
  const gpuTexBuffer = new ArrayBuffer(total * 4);
  const ctrl = new Int32Array(new ArrayBuffer(16));
  ctrl[0] = seq;
  return {
    boardWidth: boardSize, boardHeight: boardSize,
    sabEnabled: true,
    rawCellsBuffer,
    gpuTexBuffer,
    rawCells: new Uint8Array(rawCellsBuffer),
    gpuTex: new Uint8Array(gpuTexBuffer),
    ctrl,
  };
}

function createMockCtx(pattern?: CanvasPattern | null) {
  const strokeCalls: Array<{ strokeStyle: string | CanvasGradient | CanvasPattern; lineWidth: number }> = [];
  const strokeRectCalls: Array<{
    args: [number, number, number, number];
    strokeStyle: string | CanvasGradient | CanvasPattern;
    lineWidth: number;
  }> = [];
  const fillRectCalls: Array<{
    args: [number, number, number, number];
    fillStyle: string | CanvasGradient | CanvasPattern;
    globalAlpha: number;
  }> = [];

  const ctx = {
    clearRect: vi.fn(),
    strokeText: vi.fn(),
    fillText: vi.fn(),
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    setLineDash: vi.fn(),
    createPattern: vi.fn(() => pattern ?? null),
    fillRect: vi.fn(function (this: typeof ctx, x: number, y: number, w: number, h: number) {
      fillRectCalls.push({
        args: [x, y, w, h],
        fillStyle: this.fillStyle,
        globalAlpha: this.globalAlpha,
      });
    }),
    stroke: vi.fn(function (this: typeof ctx) {
      strokeCalls.push({
        strokeStyle: this.strokeStyle,
        lineWidth: this.lineWidth,
      });
    }),
    strokeRect: vi.fn(function (this: typeof ctx, x: number, y: number, w: number, h: number) {
      strokeRectCalls.push({
        args: [x, y, w, h],
        strokeStyle: this.strokeStyle,
        lineWidth: this.lineWidth,
      });
    }),
    textAlign: 'left',
    textBaseline: 'alphabetic',
    lineJoin: 'miter',
    lineCap: 'butt',
    font: '',
    lineWidth: 1,
    globalAlpha: 1,
    strokeStyle: '' as string | CanvasGradient | CanvasPattern,
    fillStyle: '' as string | CanvasGradient | CanvasPattern,
  };

  return {
    ctx: ctx as unknown as CanvasRenderingContext2D,
    strokeCalls,
    strokeRectCalls,
    fillRectCalls,
  };
}

describe('renderOverlayFrame', () => {
  it('同盟モードでは加盟勢力の同盟名だけを描画し、タイムラプスでは勢力名を優先する', () => {
    const { ctx } = createMockCtx();
    const canvas = { width: 800, height: 600 } as HTMLCanvasElement;
    Object.assign(ctx, { canvas, setTransform: vi.fn(), measureText: () => ({ width: 60 }) });
    const faction = {
      color_id: 1, leader_user_id: 1, leader_name: '代表', initial_core_used: 0,
      territory_count: 400, core_count: 0, member_count: 1,
    };
    const params: OverlayRenderParams = {
      canvas, ctx, dpr: 1, cssW: 800, cssH: 600,
      cam: { cx: 50, cy: 50, zoom: 8 }, boardWidth: 100, boardHeight: 100,
      overlayMode: 5, timelapseMode: false, showFactionNames: true,
      factionLabels: [1, 2].map(factionId => ({
        factionId, centerX: factionId === 1 ? 25 : 75, centerY: 50,
        cellCount: 400, spanW: 20, spanH: 20, isPrimary: true,
      })),
      factionMap: new Map([
        [1, { ...faction, id: 1, name: '加盟勢力' }],
        [2, { ...faction, id: 2, name: '未加盟勢力' }],
      ]),
      allianceLabels: new Map([[1, '同盟名']]),
      timelapseFactionMap: new Map([[1, { id: 1, name: '当時の勢力名', color_id: 1 }]]),
      user: null, actionMode: 0, selectedColorId: 0, paintColorId: null, pinnedFactionId: 0,
      showAutoPaintTargets: false, autoPaintEditActive: false, autoPaintDraft: null,
      autoPaintBrushColor: null, autoPaintSelectedRectIndex: null,
      autoPaintRectTransform: null, autoPaintRectDrag: null,
      multiSelectActive: false, multiSelectCells: new Map(), multiSelectPlan: null,
      multiSelectCurrentCell: null, multiSelectRectDrag: null,
      highlightedLogCells: null, reducedMotion: true, buffers: null,
      fxList: [], now: 0, labelDirty: true,
      cache: {
        lastCx: 0, lastCy: 0, lastZoom: 0, lastW: 0, lastH: 0,
        hadActiveFx: false, hadLogHighlight: false, labelWidthCache: new Map(),
      },
    };
    const fillText = vi.mocked(ctx.fillText);
    renderOverlayFrame(params);
    expect(fillText.mock.calls.map(([name]) => name)).toEqual(['同盟名']);

    fillText.mockClear();
    renderOverlayFrame({ ...params, timelapseMode: true });
    expect(fillText.mock.calls.map(([name]) => name).sort()).toEqual(['当時の勢力名', '未加盟勢力']);

    const pulse = { ...params, labelDirty: false, reducedMotion: false, highlightedLogCells: [[1, 1] as [number, number]] };
    renderOverlayFrame({ ...pulse, now: 100 });
    fillText.mockClear();
    renderOverlayFrame({ ...pulse, now: 116 });
    expect(fillText).not.toHaveBeenCalled();
    renderOverlayFrame({ ...pulse, now: 150 });
    expect(fillText).toHaveBeenCalled();
  });
});

describe('drawLayerHeatmapValues', () => {
  it('整合スナップショットが読めた場合は方式3Aの色ID(bit6=0含む)でも可視範囲の層数を描画し海・無所属を除外して false を返す', () => {
    const buf = createBuffers(8, 2);
    // (4,4): colorId=5 (bit6=0), layers=3, fid=5 の陸地セル
    const cellIdx = 4 * 8 + 4;
    const rawOff = cellIdx * CELL_BYTES;
    buf.rawCells[rawOff] = 1; // land
    buf.rawCells[rawOff + 1] = 5; // colorId (0..63)
    buf.rawCells[rawOff + 2] = 3; // layers = 3
    buf.rawCells[rawOff + 4] = 5; // fid = 5
    packCellToRgba8ui(buf.rawCells, cellIdx, buf.gpuTex);

    // (4,5): 16層超の高層セル (layers=30) も rawCells から実数値そのまま描画されること
    const highIdx = 5 * 8 + 4;
    const highRawOff = highIdx * CELL_BYTES;
    buf.rawCells[highRawOff] = 1;
    buf.rawCells[highRawOff + 1] = 8;
    buf.rawCells[highRawOff + 2] = 30;
    buf.rawCells[highRawOff + 4] = 5;
    packCellToRgba8ui(buf.rawCells, highIdx, buf.gpuTex, 10, 30);

    // (3,4): 海マス (terrain=0) は layers / factionId にゴミが入っていても描画されないこと
    const seaRawOff = (4 * 8 + 3) * CELL_BYTES;
    buf.rawCells[seaRawOff] = 0; // sea
    buf.rawCells[seaRawOff + 2] = 4;
    buf.rawCells[seaRawOff + 4] = GPU_SEA_FACTION_ID & 0xff;
    buf.rawCells[seaRawOff + 5] = GPU_SEA_FACTION_ID >> 8;

    // (5,4): 無所属陸地 (fid=0) は描画されないこと
    const neutralRawOff = (4 * 8 + 5) * CELL_BYTES;
    buf.rawCells[neutralRawOff] = 1;
    buf.rawCells[neutralRawOff + 2] = 2;
    buf.rawCells[neutralRawOff + 4] = 0;
    buf.rawCells[neutralRawOff + 5] = 0;

    const { ctx } = createMockCtx();
    const retry = drawLayerHeatmapValues(
      ctx,
      { cx: 4, cy: 4, zoom: 20 },
      200,
      200,
      buf
    );

    expect(retry).toBe(false);
    expect(ctx.strokeText).toHaveBeenCalledTimes(2);
    expect(ctx.fillText).toHaveBeenCalledTimes(2);
    const rendered = (ctx.fillText as ReturnType<typeof vi.fn>).mock.calls.map((c) => c[0]);
    expect(rendered).toEqual(['3', '30']);
    expect(ctx.clearRect).not.toHaveBeenCalled();
  });

  it('SeqLock 競合時は他オーバーレイを守るため clearRect を呼ばずリトライ要求(true)のみ返す', () => {
    const buf = createBuffers(8, 1); // 奇数: 書き込み中
    const off = (4 * 8 + 4) * CELL_BYTES;
    buf.rawCells[off] = 1;
    buf.rawCells[off + 2] = 4;
    buf.rawCells[off + 4] = 2;

    const { ctx } = createMockCtx();
    const retry = drawLayerHeatmapValues(
      ctx,
      { cx: 4, cy: 4, zoom: 20 },
      200,
      200,
      buf
    );

    expect(retry).toBe(true);
    expect(ctx.clearRect).not.toHaveBeenCalled();
    expect(ctx.strokeText).not.toHaveBeenCalled();
    expect(ctx.fillText).not.toHaveBeenCalled();
  });
});

describe('drawLogHighlightOverlay', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('途切れた隣接行と画面端でも露出した境界だけを描く', () => {
    const { ctx } = createMockCtx();
    drawLogHighlightOverlay(ctx, { cx: 4, cy: 4, zoom: 10 }, 80, 80, 8, null,
      [[0, 0, 7], [1, 0, 1], [1, 3, 4], [1, 6, 7]], 0, true, 'default');
    expect(ctx.moveTo).toHaveBeenCalledWith(20, 10);
    expect(ctx.lineTo).toHaveBeenCalledWith(30, 10);
    expect(ctx.moveTo).toHaveBeenCalledWith(50, 10);
    expect(ctx.lineTo).toHaveBeenCalledWith(60, 10);
    expect(ctx.lineTo).toHaveBeenCalledTimes(14);
  });

  it('spans入力＋defaultトーンでシアン半透明塗りと暗色下地付き発光輪郭線を描画する', () => {
    const { ctx, fillRectCalls, strokeCalls } = createMockCtx();
    drawLogHighlightOverlay(
      ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      null,
      [[4, 4, 5]],
      0,
      true,
      'default'
    );

    expect(fillRectCalls).toHaveLength(1);
    expect(fillRectCalls[0]?.fillStyle).toBe('#38bdf8');
    expect(fillRectCalls[0]?.globalAlpha).toBeCloseTo(0.34 + 0.65 * 0.16, 4);
    expect(ctx.globalAlpha).toBe(1);
    expect(strokeCalls).toHaveLength(2);
    expect(strokeCalls[0]?.strokeStyle).toBe('rgba(9, 14, 26, 0.82)');
    expect(strokeCalls[1]?.strokeStyle).toContain('rgba(253, 224, 71');
    expect(strokeCalls[0]!.lineWidth).toBeGreaterThan(strokeCalls[1]!.lineWidth);
  });

  it('広域ズームアウト時(zoom < 3)は暗色下地＋破線バウンディングボックス枠を描画する', () => {
    const { ctx, fillRectCalls, strokeRectCalls } = createMockCtx();
    drawLogHighlightOverlay(
      ctx,
      { cx: 5, cy: 5, zoom: 2 },
      200,
      200,
      16,
      [[4, 4]],
      null,
      0,
      true,
      'danger'
    );

    expect(fillRectCalls).toHaveLength(1);
    expect(fillRectCalls[0]?.fillStyle).toBe('#ef4444');
    expect(ctx.setLineDash).toHaveBeenCalledWith([6, 4]);
    expect(ctx.setLineDash).toHaveBeenCalledWith([]);
    expect(strokeRectCalls).toHaveLength(2);
    expect(strokeRectCalls[0]).toMatchObject({
      strokeStyle: 'rgba(9, 14, 26, 0.82)',
      lineWidth: 4.2,
    });
    expect(strokeRectCalls[1]).toMatchObject({
      strokeStyle: '#f87171',
      lineWidth: 2.2,
    });
  });

  it('空配列または盤面範囲外座標のみの場合は描画せず終了する', () => {
    const { ctx, fillRectCalls, strokeCalls, strokeRectCalls } = createMockCtx();
    drawLogHighlightOverlay(
      ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      [
        [-1, 2],
        [16, 3],
      ],
      [],
      0,
      true,
      'danger'
    );

    expect(fillRectCalls).toHaveLength(0);
    expect(strokeCalls).toHaveLength(0);
    expect(strokeRectCalls).toHaveLength(0);
  });

  it('cells入力＋dangerトーンでスパン集約・赤塗り・白斜線ハッチング・暗色下地付き輪郭線を描画する', () => {
    const fakeHatch = { kind: 'hatch' } as unknown as CanvasPattern;
    const fakeTileCtx = {
      fillStyle: '',
      strokeStyle: '',
      lineWidth: 0,
      fillRect: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      stroke: vi.fn(),
    };
    const fakeTile = {
      width: 0,
      height: 0,
      getContext: vi.fn(() => fakeTileCtx),
    };
    vi.stubGlobal('document', {
      createElement: vi.fn(() => fakeTile),
    });

    const { ctx, fillRectCalls, strokeCalls } = createMockCtx(fakeHatch);
    drawLogHighlightOverlay(
      ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      [
        [4, 4],
        [5, 4],
      ],
      null,
      0,
      true,
      'danger'
    );

    // 連続2マスが1スパンに集約されるため、ベース塗り1回＋斜線ハッチング1回の計2回になる
    expect(fillRectCalls).toHaveLength(2);
    expect(fillRectCalls[0]?.fillStyle).toBe('#ef4444');
    expect(fillRectCalls[1]?.fillStyle).toBe(fakeHatch);
    expect(fillRectCalls[1]?.globalAlpha).toBe(1);
    expect(strokeCalls).toHaveLength(2);
    expect(strokeCalls[0]?.strokeStyle).toBe('rgba(9, 14, 26, 0.82)');
    expect(strokeCalls[1]?.strokeStyle).toContain('rgba(253, 224, 71');
  });

  it('異なるCanvasRenderingContext2D間で斜線パターンキャッシュを共有しない', () => {
    const fakeHatch = { kind: 'hatch' } as unknown as CanvasPattern;
    const fakeTileCtx = {
      fillStyle: '',
      strokeStyle: '',
      lineWidth: 0,
      fillRect: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      stroke: vi.fn(),
    };
    const fakeTile = {
      width: 0,
      height: 0,
      getContext: vi.fn(() => fakeTileCtx),
    };
    vi.stubGlobal('document', {
      createElement: vi.fn(() => fakeTile),
    });

    const first = createMockCtx(fakeHatch);
    drawLogHighlightOverlay(
      first.ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      null,
      [[4, 4, 5]],
      0,
      true,
      'default'
    );
    expect(first.fillRectCalls).toHaveLength(2);
    expect(first.fillRectCalls[1]?.fillStyle).toBe(fakeHatch);

    vi.unstubAllGlobals();
    const second = createMockCtx();
    drawLogHighlightOverlay(
      second.ctx,
      { cx: 5, cy: 5, zoom: 10 },
      200,
      200,
      16,
      null,
      [[4, 4, 5]],
      0,
      true,
      'default'
    );
    expect(second.fillRectCalls).toHaveLength(1);
    expect(second.fillRectCalls[0]?.fillStyle).toBe('#38bdf8');
  });
});

describe('drawAutoPaintDragPreview', () => {
  it('盤面外のみのドラッグ座標ではプレビューを描画しない', () => {
    const { ctx, fillRectCalls, strokeRectCalls } = createMockCtx();
    drawAutoPaintDragPreview(
      ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: -5, startY: -5, curX: -1, curY: -1 },
      null,
      null,
      null,
      1,
      8
    );
    expect(fillRectCalls).toHaveLength(0);
    expect(strokeRectCalls).toHaveLength(0);
  });

  it('キャプチャプレビューで boardSize 不一致時は走査せず、一致時は同一 seq でキャッシュを使い seq 更新で再集計する', () => {
    const buf = createBuffers(8, 2);
    const setOwned = (x: number, y: number, fid: number) => {
      const off = (y * 8 + x) * CELL_BYTES;
      buf.rawCells[off] = 1;
      buf.rawCells[off + 4] = fid & 0xff;
      buf.rawCells[off + 5] = (fid >> 8) & 0xff;
    };
    setOwned(1, 1, 3);
    setOwned(2, 1, 3);

    // boardSize 不一致時はカウントせずラベルに自領土数が出ない
    const mismatch = createMockCtx();
    drawAutoPaintDragPreview(
      mismatch.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 3, curY: 3 },
      null,
      null,
      buf,
      3,
      16
    );
    expect((mismatch.ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 4×4'
    );

    // 初回集計: 2マス
    const first = createMockCtx();
    drawAutoPaintDragPreview(
      first.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 3, curY: 3 },
      null,
      null,
      buf,
      3,
      8
    );
    expect((first.ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 4×4 (自領土 2マス)'
    );

    // rawCells を増やしても seq が同じならキャッシュ値(2マス)が返る
    setOwned(3, 1, 3);
    const cached = createMockCtx();
    drawAutoPaintDragPreview(
      cached.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 3, curY: 3 },
      null,
      null,
      buf,
      3,
      8
    );
    expect((cached.ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 4×4 (自領土 2マス)'
    );

    // seq 更新後は再集計され 3マスになる
    buf.ctrl![0] = 4;
    const refreshed = createMockCtx();
    drawAutoPaintDragPreview(
      refreshed.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 3, curY: 3 },
      null,
      null,
      buf,
      3,
      8
    );
    expect((refreshed.ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 4×4 (自領土 3マス)'
    );
  });

  it('広域(50,000マス超)のキャプチャプレビュー時は集計省略ラベルを表示する', () => {
    const { ctx } = createMockCtx();
    drawAutoPaintDragPreview(
      ctx,
      { cx: 200, cy: 200, zoom: 1 },
      400,
      400,
      { active: true, kind: 'capture', startX: 0, startY: 0, curX: 299, curY: 299 },
      null,
      null,
      null,
      1,
      512
    );
    expect((ctx.fillText as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toBe(
      'キャプチャ 300×300 (広域のため集計省略)'
    );
  });
});

describe('drawAutoPaintOverlay', () => {
  it('選択中矩形の四隅リサイズハンドルは showResizeHandles=true の時のみ描画する', () => {
    const targets = {
      rects: [{ x1: 2, y1: 2, x2: 5, y2: 5 }],
      cells: [],
    };

    const withHandles = createMockCtx();
    drawAutoPaintOverlay(
      withHandles.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      targets,
      true,
      false,
      null,
      0,
      true
    );
    const whiteHandlesOn = withHandles.fillRectCalls.filter(
      (c) => c.fillStyle === '#ffffff' && c.args[2] === 8 && c.args[3] === 8
    );
    expect(whiteHandlesOn).toHaveLength(4);
    expect(withHandles.strokeRectCalls.some((c) => c.strokeStyle === '#facc15')).toBe(true);

    const withoutHandles = createMockCtx();
    drawAutoPaintOverlay(
      withoutHandles.ctx,
      { cx: 4, cy: 4, zoom: 10 },
      200,
      200,
      targets,
      true,
      false,
      null,
      0,
      false
    );
    const whiteHandlesOff = withoutHandles.fillRectCalls.filter(
      (c) => c.fillStyle === '#ffffff' && c.args[2] === 8 && c.args[3] === 8
    );
    expect(whiteHandlesOff).toHaveLength(0);
    expect(withoutHandles.strokeRectCalls.some((c) => c.strokeStyle === '#facc15')).toBe(true);
  });

  it('非正方形盤面 (1000×500) のログハイライトで y>=500 の範囲外セルを除外する', () => {
    const { ctx, fillRectCalls, strokeCalls, strokeRectCalls } = createMockCtx();
    drawLogHighlightOverlay(
      ctx,
      { cx: 500, cy: 250, zoom: 10 },
      400,
      400,
      1000,
      [
        [100, 500],
        [100, 750],
      ],
      null,
      0,
      true,
      'default',
      500
    );

    expect(fillRectCalls).toHaveLength(0);
    expect(strokeCalls).toHaveLength(0);
    expect(strokeRectCalls).toHaveLength(0);
  });

  it('層数表示はWebGL確定済みSAB世代と不一致または保留中のとき描画せず再試行を要求する', () => {
    const rawCells = new Uint8Array(4 * 4 * 8);
    // (1, 1): land, layers=5, faction=1
    const off = (1 * 4 + 1) * 8;
    rawCells[off] = 1;
    rawCells[off + 2] = 5;
    rawCells[off + 4] = 1;
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 4);
    const buf = {
      boardWidth: 4,
      boardHeight: 4,
      sabEnabled: true,
      rawCellsBuffer: rawCells.buffer,
      gpuTexBuffer: new ArrayBuffer(4 * 4 * 4),
      rawCells,
      gpuTex: new Uint8Array(4 * 4 * 4),
      ctrl,
    };

    const mismatch = createMockCtx();
    // WebGL は世代 2 のまま、SAB は世代 4 → 描画せず retry
    expect(drawLayerHeatmapValues(mismatch.ctx, { cx: 1.5, cy: 1.5, zoom: 32 }, 200, 200, buf, 2, false)).toBe(true);
    expect(mismatch.ctx.fillText).not.toHaveBeenCalled();

    // 保留アップロード中 → 世代一致でも描画せず retry
    const pending = createMockCtx();
    expect(drawLayerHeatmapValues(pending.ctx, { cx: 1.5, cy: 1.5, zoom: 32 }, 200, 200, buf, 4, true)).toBe(true);
    expect(pending.ctx.fillText).not.toHaveBeenCalled();

    // 確定世代が一致すれば描画して retry なし
    const matched = createMockCtx();
    expect(drawLayerHeatmapValues(matched.ctx, { cx: 1.5, cy: 1.5, zoom: 32 }, 200, 200, buf, 4, false)).toBe(false);
    expect(matched.ctx.fillText).toHaveBeenCalled();
  });

  it('キャプチャ範囲の自領土件数は検証済みseqでキャッシュし、読取直後に進んだseqへ古い件数を紐づけない', () => {
    const rawCells = new Uint8Array(4 * 4 * 8);
    // 初期状態 (seq=2): (0,0) の1マスだけ自領土 (faction=1)
    rawCells[0] = 1;
    rawCells[4] = 1;
    const ctrl = new Int32Array(2);
    Atomics.store(ctrl, 0, 2);
    const buf = {
      boardWidth: 4,
      boardHeight: 4,
      sabEnabled: true,
      rawCellsBuffer: rawCells.buffer,
      gpuTexBuffer: new ArrayBuffer(4 * 4 * 4),
      rawCells,
      gpuTex: new Uint8Array(4 * 4 * 4),
      ctrl,
      terrainRev: 0,
      fallbackRev: 0,
    };
    const drag = { active: true, kind: 'capture' as const, startX: 0, startY: 0, curX: 1, curY: 1 };

    // sabTrySnapshotReadWithSeq の終端検証 (Atomics.add) の直後に別スレッドが seq=4 へ更新した状況を再現
    const origAdd = Atomics.add;
    let simulatedRace = false;
    const addSpy = vi.spyOn(Atomics, 'add').mockImplementation((arr, idx, val) => {
      const prev = origAdd(arr, idx, val);
      if (!simulatedRace && (arr as unknown) === ctrl && idx === 0 && (val as unknown) === 0) {
        simulatedRace = true;
        // (1,0) も自領土になり seq=4 へ進む
        rawCells[8] = 1;
        rawCells[12] = 1;
        Atomics.store(ctrl, 0, 4);
      }
      return prev;
    });

    try {
      const first = createMockCtx();
      drawAutoPaintDragPreview(first.ctx, { cx: 1, cy: 1, zoom: 20 }, 200, 200, drag, null, null, buf, 1, 4, 4);
      expect(first.ctx.fillText).toHaveBeenCalledWith(expect.stringContaining('自領土 1マス'), expect.any(Number), expect.any(Number));

      // 次回描画 (seq=4) では古い件数 (1マス) が seq=4 に誤キャッシュされておらず 2マスへ更新される
      const second = createMockCtx();
      drawAutoPaintDragPreview(second.ctx, { cx: 1, cy: 1, zoom: 20 }, 200, 200, drag, null, null, buf, 1, 4, 4);
      expect(second.ctx.fillText).toHaveBeenCalledWith(expect.stringContaining('自領土 2マス'), expect.any(Number), expect.any(Number));
    } finally {
      addSpy.mockRestore();
    }
  });

  it('上限いっぱいの同一座標矩形を上書き・統合するプレビューでは上限超過と表示しない', () => {
    // 1) 新規ドラッグで既存の 50,000 マス矩形と同一座標をなぞる（色だけ変更するケース）
    const fullDraft = {
      enabled: true,
      mode: 'targeted' as const,
      targets: {
        rects: [{ x1: 0, y1: 0, x2: 249, y2: 199, color_id: 1 }],
        cells: [],
      },
    } as unknown as Parameters<typeof drawAutoPaintDragPreview>[5];
    const dragSame = { active: true, kind: 'rect' as const, startX: 0, startY: 0, curX: 249, curY: 199 };
    const sameMock = createMockCtx();
    drawAutoPaintDragPreview(
      sameMock.ctx,
      { cx: 125, cy: 100, zoom: 1 },
      400,
      300,
      dragSame,
      fullDraft,
      2,
      null,
      1,
      300,
      300
    );
    expect(sameMock.strokeRectCalls.some((c) => c.strokeStyle === '#ef4444')).toBe(false);
    expect(sameMock.ctx.fillText).not.toHaveBeenCalledWith(
      expect.stringContaining('上限超過'),
      expect.any(Number),
      expect.any(Number)
    );

    // 2) 変形プレビューで別矩形と同一座標に重なって統合される場合は二重加算しない
    const mergeTargets = {
      rects: [
        { x1: 0, y1: 0, x2: 199, y2: 199, color_id: 1 }, // 40,000
        { x1: 200, y1: 0, x2: 299, y2: 99, color_id: 2 }, // 10,000
      ],
      cells: [],
    };
    const transformMock = createMockCtx();
    drawAutoPaintOverlay(
      transformMock.ctx,
      { cx: 150, cy: 100, zoom: 1 },
      400,
      300,
      mergeTargets,
      true,
      false,
      {
        active: true,
        rectIndex: 1,
        mode: 'move',
        curRect: { x1: 0, y1: 0, x2: 199, y2: 199, color_id: 2 },
      },
      1,
      true
    );
    expect(transformMock.strokeRectCalls.some((c) => c.strokeStyle === '#ef4444')).toBe(false);
  });
});
