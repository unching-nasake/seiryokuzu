import { describe, expect, it } from 'vitest';
import {
  type AutoPaintCaptureColorMode,
  type AutoPaintCaptureMergeMode,
  type CaptureAutoPaintTargetsResult,
  type OwnedColorGridSnapshot,
  applyAutoPaintSyncToUser,
  autoPaintPatchVersions,
  resumeAutoPaintDraft,
  autoPaintTargetsIntersectDirtyRects,
  areAutoPaintDraftsEqual,
  buildAutoPaintDraftFromUser,
  buildOwnedColorGridFromClusterScan,
  calcAutoPaintRectArea,
  calcAutoPaintRectsArea,
  captureAutoPaintTargetsFromSnapshot,
  countOwnedCellsInRect,
  eraseAutoPaintTargetAt,
  findTopAutoPaintRectAt,
  formatAutoPaintApSummary,
  getAutoPaintPctLabel,
  normalizeAutoPaintPct,
  normalizeAutoPaintReserveAp,
  pushAutoPaintUndo,
  rasterizeLine,
  reorderAutoPaintRect,
  resolveAutoPaintStrategy,
  scanOwnedClusterCells,
  scanOwnedColorsInRect,
  summarizeAutoPaintTargets,
  trimOwnedColorGrid,
  upsertAutoPaintRect,
} from './autoPaint';

interface CaptureAutoPaintTargetsParams {
  existingTargets: AutoPaintTargets;
  rawCells: Uint8Array;
  boardWidth: number;
  boardHeight: number;
  myFactionId: number;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  colorMode?: AutoPaintCaptureColorMode;
  mergeMode?: AutoPaintCaptureMergeMode;
  replaceBounds?: { x1: number; y1: number; x2: number; y2: number } | null;
  maxRects?: number;
  maxTotalCells?: number;
  maxCells?: number;
}

function extractOwnedColorGridFromRect(
  rawCells: Uint8Array,
  boardWidth: number,
  boardHeight: number,
  myFactionId: number,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  colorMode: AutoPaintCaptureColorMode = 'colors'
): OwnedColorGridSnapshot | null {
  return trimOwnedColorGrid(
    scanOwnedColorsInRect(rawCells, boardWidth, myFactionId, x1, y1, x2, y2, colorMode, boardHeight)
  );
}

function captureAutoPaintTargetsFromRect(
  params: CaptureAutoPaintTargetsParams
): CaptureAutoPaintTargetsResult {
  const {
    existingTargets,
    rawCells,
    boardWidth,
    boardHeight,
    myFactionId,
    x1,
    y1,
    x2,
    y2,
    colorMode = 'colors',
    mergeMode = 'merge',
    replaceBounds = null,
    maxRects,
    maxTotalCells,
    maxCells,
  } = params;
  const snapshot = extractOwnedColorGridFromRect(
    rawCells,
    boardWidth,
    boardHeight,
    myFactionId,
    x1,
    y1,
    x2,
    y2,
    colorMode
  );
  return captureAutoPaintTargetsFromSnapshot({
    existingTargets,
    snapshot,
    colorMode,
    mergeMode,
    replaceBounds,
    maxRects,
    maxTotalCells,
    maxCells,
  });
}
import { AutoPaintDraft, AutoPaintRect, AutoPaintTargets, CELL_BYTES, UserProfile } from './protocol';

function createLandBoard(size: number): Uint8Array {
  const buf = new Uint8Array(size * size * CELL_BYTES);
  for (let i = 0; i < size * size; i++) {
    buf[i * CELL_BYTES] = 1;
  }
  return buf;
}

function setCell(
  buf: Uint8Array,
  size: number,
  x: number,
  y: number,
  opts: {
    land?: boolean;
    colorId?: number;
    layers?: number;
    factionId?: number;
  }
): void {
  const off = (y * size + x) * CELL_BYTES;
  buf[off] = opts.land === false ? 0 : 1;
  buf[off + 1] = (opts.colorId ?? 0) & 0xff;
  buf[off + 2] = opts.layers ?? 0;
  const fid = opts.factionId ?? 0;
  buf[off + 4] = fid & 0xff;
  buf[off + 5] = (fid >> 8) & 0xff;
}

describe('autoPaint', () => {
  it('逆順座標を含む矩形面積と複数矩形合計面積を正しく計算する', () => {
    expect(calcAutoPaintRectArea({ x1: 5, y1: 3, x2: 2, y2: 6 })).toBe(16);
    expect(
      calcAutoPaintRectsArea([
        { x1: 0, y1: 0, x2: 9, y2: 9 },
        { x1: 5, y1: 5, x2: 6, y2: 7 },
      ])
    ).toBe(106);
  });

  it('rasterizeLine は同一点・水平・垂直・斜め・負方向の全格子点を補間する', () => {
    expect(rasterizeLine(3, 4, 3, 4)).toEqual([{ x: 3, y: 4 }]);
    expect(rasterizeLine(1, 2, 4, 2)).toEqual([
      { x: 1, y: 2 },
      { x: 2, y: 2 },
      { x: 3, y: 2 },
      { x: 4, y: 2 },
    ]);
    expect(rasterizeLine(2, 5, 2, 2)).toEqual([
      { x: 2, y: 5 },
      { x: 2, y: 4 },
      { x: 2, y: 3 },
      { x: 2, y: 2 },
    ]);
    const diag = rasterizeLine(4, 4, 1, 2);
    expect(diag[0]).toEqual({ x: 4, y: 4 });
    expect(diag[diag.length - 1]).toEqual({ x: 1, y: 2 });
    expect(diag.length).toBe(4);
  });

  it('eraseAutoPaintTargetAt は個別マスと矩形が重なる座標で個別マスのみ削除する', () => {
    const initial: AutoPaintTargets = {
      rects: [
        { x1: 0, y1: 0, x2: 5, y2: 5, color_id: 1 },
        { x1: 2, y1: 2, x2: 6, y2: 6, color_id: 2 },
      ],
      cells: [{ x: 3, y: 3, color_id: 7 }],
    };

    // 1回目: (3,3) は個別マスが消え、矩形は2件とも残る
    const step1 = eraseAutoPaintTargetAt(initial, 3, 3);
    expect(step1.changed).toBe(true);
    expect(step1.erasedKind).toBe('cell');
    expect(step1.targets.cells).toEqual([]);
    expect(step1.targets.rects).toHaveLength(2);

    // 2回目: 個別マスが無くなったあとなら最前面（末尾）の矩形のみ消える
    const step2 = eraseAutoPaintTargetAt(step1.targets, 3, 3);
    expect(step2.changed).toBe(true);
    expect(step2.erasedKind).toBe('rect');
    expect(step2.erasedRectIndex).toBe(1);
    expect(step2.targets.rects).toEqual([{ x1: 0, y1: 0, x2: 5, y2: 5, color_id: 1 }]);

    // rectsAllowed: false なら矩形を巻き込まない
    const step3 = eraseAutoPaintTargetAt(step2.targets, 3, 3, { rectsAllowed: false });
    expect(step3.changed).toBe(false);
    expect(step3.targets.rects).toHaveLength(1);
  });

  it('findTopAutoPaintRectAt / reorderAutoPaintRect / areAutoPaintDraftsEqual / pushAutoPaintUndo が正しく動作する', () => {
    const rects = [
      { x1: 0, y1: 0, x2: 4, y2: 4 },
      { x1: 2, y1: 2, x2: 6, y2: 6 },
      { x1: 10, y1: 10, x2: 12, y2: 12 },
    ];
    expect(findTopAutoPaintRectAt(rects, 3, 3)).toBe(1);
    expect(findTopAutoPaintRectAt(rects, 8, 8)).toBe(-1);

    const reordered = reorderAutoPaintRect(rects, 0, 2);
    expect(reordered.map((r) => r.x1)).toEqual([2, 10, 0]);
    expect(reorderAutoPaintRect(rects, -1, 1)).toBe(rects);

    const a: AutoPaintDraft = {
      enabled: true,
      pct: 50,
      ap_mode: 'ratio',
      reserve_ap: 50,
      mode: 'targeted',
      target_layers: 0,
      targets: { rects: [{ x1: 1, y1: 1, x2: 3, y2: 3 }], cells: [{ x: 2, y: 2 }] },
      strategy: 'default',
      strategy_faction_id: 0,
    };
    const b: AutoPaintDraft = {
      ...a,
      targets: { rects: [{ x1: 1, y1: 1, x2: 3, y2: 3, color_id: null }], cells: [{ x: 2, y: 2 }] },
    };
    expect(areAutoPaintDraftsEqual(a, b)).toBe(true);
    expect(areAutoPaintDraftsEqual(a, { ...b, enabled: false })).toBe(false);
    expect(areAutoPaintDraftsEqual(a, { ...b, ap_mode: 'reserve' })).toBe(false);
    expect(areAutoPaintDraftsEqual(a, { ...b, reserve_ap: 30 })).toBe(false);
    // 範囲モードでは方針・対象勢力IDの差異を無視する
    expect(areAutoPaintDraftsEqual(a, { ...b, strategy: 'invade', strategy_faction_id: 5 })).toBe(
      true
    );
    // 通常モードでは方針・対象勢力IDの差異を検知する
    const allA: AutoPaintDraft = { ...a, mode: 'all' };
    const allB: AutoPaintDraft = { ...b, mode: 'all' };
    expect(areAutoPaintDraftsEqual(allA, { ...allB, strategy: 'invade' })).toBe(false);
    expect(
      areAutoPaintDraftsEqual(allA, { ...allB, strategy: 'defend', strategy_faction_id: 5 })
    ).toBe(false);

    const draftFromUser = buildAutoPaintDraftFromUser({
      id: 1,
      username: 'u',
      ap: 10,
      max_ap: 100,
      faction_id: 2,
      auto_paint_enabled: true,
      auto_paint_pct: 70,
      auto_paint_ap_mode: 'reserve',
      auto_paint_reserve_ap: 35,
      auto_paint_mode: 'all',
      auto_paint_target_layers: 4,
      auto_paint_targets: { rects: [], cells: [] },
      auto_paint_strategy: 'defend',
      auto_paint_strategy_faction_id: 9,
      permissions: {
        is_leader: true,
        is_vice_leader: false,
        can_declare_war: true,
        can_ceasefire: true,
        can_manage_members: true,
        can_recolor: true,
      },
      incoming_join_requests: [],
      outgoing_join_request_faction_ids: [],
    } as UserProfile);
    expect(draftFromUser.pct).toBe(75);
    expect(draftFromUser.ap_mode).toBe('reserve');
    expect(draftFromUser.reserve_ap).toBe(35);
    expect(draftFromUser.strategy).toBe('defend');
    expect(draftFromUser.strategy_faction_id).toBe(9);
    const nullDraft = buildAutoPaintDraftFromUser(null);
    expect(nullDraft.pct).toBe(50);
    expect(nullDraft.ap_mode).toBe('ratio');
    expect(nullDraft.reserve_ap).toBe(50);
    expect(nullDraft.strategy).toBe('default');
    expect(nullDraft.strategy_faction_id).toBe(0);

    expect(normalizeAutoPaintPct(1)).toBe(25);
    expect(normalizeAutoPaintPct(37)).toBe(25);
    expect(normalizeAutoPaintPct(38)).toBe(50);
    expect(normalizeAutoPaintPct(62)).toBe(50);
    expect(normalizeAutoPaintPct(63)).toBe(75);
    expect(normalizeAutoPaintPct(87)).toBe(75);
    expect(normalizeAutoPaintPct(88)).toBe(100);
    expect(normalizeAutoPaintPct(null)).toBe(50);
    expect(getAutoPaintPctLabel(25)).toBe('小');
    expect(getAutoPaintPctLabel(50)).toBe('中');
    expect(getAutoPaintPctLabel(75)).toBe('大');
    expect(getAutoPaintPctLabel(100)).toBe('全部');
    expect(normalizeAutoPaintReserveAp(-10)).toBe(0);
    expect(normalizeAutoPaintReserveAp(12.8)).toBe(12);
    expect(normalizeAutoPaintReserveAp(9999)).toBe(9999);
    expect(normalizeAutoPaintReserveAp(200000)).toBe(9999);
    expect(normalizeAutoPaintReserveAp(null)).toBe(50);
    expect(formatAutoPaintApSummary('ratio', 75, 40)).toBe('75%(大)');
    expect(formatAutoPaintApSummary('reserve', 75, 40)).toBe('40AP温存');
    expect(formatAutoPaintApSummary('reserve', 75, 1623)).toBe('1.6KAP温存');

    let stack: AutoPaintTargets[] = [];
    for (let i = 0; i < 5; i++) {
      stack = pushAutoPaintUndo(stack, { rects: [], cells: [{ x: i, y: 0 }] }, 3);
    }
    expect(stack).toHaveLength(3);
    expect(stack.map((s) => s.cells[0].x)).toEqual([2, 3, 4]);
  });

  it('summarizeAutoPaintTargets はサーバー優先順位通りに重複排除し種類別集計する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    // (0,0) 海域
    setCell(buf, size, 0, 0, { land: false });
    // (1,0) 空き地 -> actionableExpand
    // (2,0) 戦争中敵領土 -> actionableExpand
    setCell(buf, size, 2, 0, { factionId: 2, layers: 2, colorId: 4 });
    // (0,1) 非戦争他勢力 -> nonWarEnemyCells
    setCell(buf, size, 0, 1, { factionId: 3, layers: 1, colorId: 5 });
    // (1,1) 自勢力 層1/目標3, 色0（下の矩形は色10だが個別マスで色0に上書き→色変更不要、重ね塗りのみ必要）
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1, colorId: 0 });
    // (2,1) 自勢力 層3/目標3, 色0（前の矩形は色10だが後の矩形が色20に上書き→色変更のみ必要）
    setCell(buf, size, 2, 1, { factionId: 1, layers: 3, colorId: 0 });
    // (3,1) 自勢力 層3/目標3, 色20（後の矩形の色20と一致→alreadyDoneCells）
    setCell(buf, size, 3, 1, { factionId: 1, layers: 3, colorId: 20 });

    const summary = summarizeAutoPaintTargets({
      targets: {
        rects: [
          { x1: 0, y1: 0, x2: 2, y2: 1, color_id: 10 }, // 6マス
          { x1: 2, y1: 1, x2: 3, y2: 1, color_id: 20 }, // 2マス（合計8マス）
        ],
        cells: [{ x: 1, y: 1, color_id: 0 }],
      },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      warFactionIds: new Set([2]),
      maxLayers: 10,
      targetLayers: 3,
      canRecolor: true,
    });

    expect(summary.rectAreaTotal).toBe(8);
    expect(summary.uniqueCells).toBe(7); // (0,0)..(2,1) の6 + (3,1)
    expect(summary.seaCells).toBe(1);
    expect(summary.landCells).toBe(6);
    expect(summary.actionableExpand).toBe(2); // (1,0), (2,0)
    expect(summary.nonWarEnemyCells).toBe(1); // (0,1)
    expect(summary.actionableReinforce).toBe(1); // (1,1)
    expect(summary.actionableRecolor).toBe(1); // (2,1)
    expect(summary.alreadyDoneCells).toBe(1); // (3,1)
  });

  it('resolveAutoPaintStrategy は戦争状態と生存勢力に応じて方針と対象勢力を正規化する', () => {
    const existing = new Set([1, 2, 3]);
    expect(
      resolveAutoPaintStrategy({
        strategy: 'invade',
        strategyFactionId: 2,
        myFactionId: 1,
        warFactionIds: new Set(),
        existingFactionIds: existing,
      })
    ).toEqual({ strategy: 'default', strategyFactionId: 0 });

    expect(
      resolveAutoPaintStrategy({
        strategy: 'invade',
        strategyFactionId: 2,
        myFactionId: 1,
        warFactionIds: new Set([2]),
        existingFactionIds: existing,
      })
    ).toEqual({ strategy: 'invade', strategyFactionId: 0 });

    expect(
      resolveAutoPaintStrategy({
        strategy: 'invade',
        strategyFactionId: 3,
        myFactionId: 1,
        warFactionIds: new Set([2, 3]),
        existingFactionIds: existing,
      })
    ).toEqual({ strategy: 'invade', strategyFactionId: 3 });

    expect(
      resolveAutoPaintStrategy({
        strategy: 'invade',
        strategyFactionId: 99,
        myFactionId: 1,
        warFactionIds: new Set([2, 3]),
        existingFactionIds: existing,
      })
    ).toEqual({ strategy: 'invade', strategyFactionId: 0 });

    expect(
      resolveAutoPaintStrategy({
        strategy: 'defend',
        strategyFactionId: 3,
        myFactionId: 1,
        warFactionIds: new Set(),
        existingFactionIds: existing,
      })
    ).toEqual({ strategy: 'defend', strategyFactionId: 3 });

    expect(
      resolveAutoPaintStrategy({
        strategy: 'defend',
        strategyFactionId: 1,
        myFactionId: 1,
        warFactionIds: new Set(),
        existingFactionIds: existing,
      })
    ).toEqual({ strategy: 'defend', strategyFactionId: 0 });

    expect(
      resolveAutoPaintStrategy({
        strategy: 'defend',
        strategyFactionId: 99,
        myFactionId: 1,
        warFactionIds: new Set(),
        existingFactionIds: existing,
      })
    ).toEqual({ strategy: 'defend', strategyFactionId: 0 });

    expect(
      resolveAutoPaintStrategy({
        strategy: 'default',
        strategyFactionId: 2,
        myFactionId: 1,
        warFactionIds: new Set([2]),
        existingFactionIds: existing,
      })
    ).toEqual({ strategy: 'default', strategyFactionId: 0 });
  });

  it('applyAutoPaintSyncToUser はペイロードを検証・正規化してマージし、不正入力は null を返す', () => {
    const baseUser: UserProfile = {
      id: 1,
      username: 'u',
      ap: 42,
      max_ap: 100,
      faction_id: 2,
      auto_paint_enabled: false,
      auto_paint_pct: 50,
      auto_paint_ap_mode: 'ratio',
      auto_paint_reserve_ap: 50,
      auto_paint_mode: 'all',
      auto_paint_target_layers: 0,
      auto_paint_targets: { rects: [], cells: [] },
      auto_paint_strategy: 'default',
      auto_paint_strategy_faction_id: 0,
      permissions: {
        is_leader: true,
        is_vice_leader: false,
        can_declare_war: true,
        can_ceasefire: true,
        can_manage_members: true,
        can_recolor: true,
      },
      incoming_join_requests: [],
      outgoing_join_request_faction_ids: [],
    };

    expect(applyAutoPaintSyncToUser(baseUser, null)).toBeNull();
    expect(applyAutoPaintSyncToUser(baseUser, [])).toBeNull();
    expect(applyAutoPaintSyncToUser(baseUser, { auto_paint_pct: 75 })).toBeNull();

    const synced = applyAutoPaintSyncToUser(baseUser, {
      auto_paint_enabled: true,
      auto_paint_pct: 74,
      auto_paint_ap_mode: 'reserve',
      auto_paint_reserve_ap: 120000,
      auto_paint_mode: 'targeted',
      auto_paint_target_layers: 120,
      auto_paint_targets: {
        rects: [{ x1: 2, y1: 3, x2: 5, y2: 6, color_id: 11 }],
        cells: [
          { x: 1, y: 1, color_id: null },
          { x: 3, y: 4, color_id: 15 },
        ],
      },
      auto_paint_strategy: 'default',
      auto_paint_strategy_faction_id: 99,
    });
    expect(synced).not.toBeNull();
    expect(synced?.ap).toBe(42);
    expect(synced?.auto_paint_enabled).toBe(true);
    expect(synced?.auto_paint_pct).toBe(75);
    expect(synced?.auto_paint_ap_mode).toBe('reserve');
    expect(synced?.auto_paint_reserve_ap).toBe(9999);
    expect(synced?.auto_paint_mode).toBe('targeted');
    expect(synced?.auto_paint_target_layers).toBe(100);
    expect(synced?.auto_paint_targets).toEqual({
      rects: [{ x1: 2, y1: 3, x2: 5, y2: 6, color_id: 11 }],
      cells: [{ x: 1, y: 1 }, { x: 3, y: 4, color_id: 15 }],
    });
    expect(synced?.auto_paint_strategy).toBe('default');
    expect(synced?.auto_paint_strategy_faction_id).toBe(0);
  });

  it('countOwnedCellsInRect は逆順座標・盤面外を正規化し自勢力陸地のみ数える', () => {
    const size = 6;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 3, colorId: 5 });
    setCell(buf, size, 2, 1, { factionId: 3, colorId: 0, land: false }); // 海域は除外
    setCell(buf, size, 2, 2, { factionId: 3, colorId: 9, layers: 4 });
    setCell(buf, size, 3, 2, { factionId: 2, colorId: 9 }); // 他勢力は除外

    expect(countOwnedCellsInRect(buf, size, 3, 4, 4, -2, 0)).toBe(2);
    expect(countOwnedCellsInRect(buf, size, 0, 0, 0, 5, 5)).toBe(0);
    expect(countOwnedCellsInRect(buf, size, 3, 5, 5, 5, 5)).toBe(0);
  });

  it('captureAutoPaintTargetsFromRect は自領土のみ現在色で取り込み layers を無視する', () => {
    const size = 8;
    const buf = createLandBoard(size);
    // 4x3 = 12マスの自領土（すべて色0＝勢力代表色と同値想定、層数はバラバラ）
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 4; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 0, layers: x + y });
      }
    }
    // 周囲に海・空き地・他勢力
    setCell(buf, size, 0, 1, { land: false, factionId: 1, colorId: 0 });
    setCell(buf, size, 5, 1, { factionId: 2, colorId: 12, layers: 5 });

    const res = captureAutoPaintTargetsFromRect({
      existingTargets: { rects: [], cells: [] },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 6,
      y2: 5,
    });

    expect(res.changed).toBe(true);
    expect(res.capturedCells).toBe(12);
    expect(res.truncatedCells).toBe(0);
    expect(res.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 4, y2: 3, color_id: 0 }]);
    expect(res.targets.cells).toEqual([]);
  });

  it('captureAutoPaintTargetsFromRect は非自領土の穴を巻き込まず矩形圧縮＋細かい色を個別マスへ展開する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    // 5x5 の自領土色#7（ただし中央 (3,3) は空き地）
    for (let y = 1; y <= 5; y++) {
      for (let x = 1; x <= 5; x++) {
        if (x === 3 && y === 3) continue;
        setCell(buf, size, x, y, { factionId: 1, colorId: 7 });
      }
    }
    // 細かい多色ドット (6,1)=#11, (6,2)=#12
    setCell(buf, size, 6, 1, { factionId: 1, colorId: 11 });
    setCell(buf, size, 6, 2, { factionId: 1, colorId: 12 });

    const res = captureAutoPaintTargetsFromRect({
      existingTargets: { rects: [], cells: [] },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 8,
      y2: 8,
    });

    expect(res.changed).toBe(true);
    expect(res.capturedCells).toBe(26);
    expect(res.targets.rects.length).toBeGreaterThanOrEqual(1);

    // 結果が厳密に自領土26マスだけ・正しい色であることを summarize 互換で検証
    const covered = new Map<string, number>();
    for (const r of res.targets.rects) {
      for (let y = r.y1; y <= r.y2; y++) {
        for (let x = r.x1; x <= r.x2; x++) {
          covered.set(`${x},${y}`, r.color_id!);
        }
      }
    }
    for (const c of res.targets.cells) {
      covered.set(`${c.x},${c.y}`, c.color_id!);
    }
    expect(covered.size).toBe(26);
    expect(covered.has('3,3')).toBe(false);
    expect(covered.get('1,1')).toBe(7);
    expect(covered.get('6,1')).toBe(11);
    expect(covered.get('6,2')).toBe(12);
  });

  it('captureAutoPaintTargetsFromRect は既存個別マスが新矩形に吸収された場合に優先順位不整合を防ぐ', () => {
    const size = 8;
    const buf = createLandBoard(size);
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 15 });
      }
    }
    // 範囲外に既存個別マス、範囲内に古い色の個別マス (2,2)=#3
    const existing: AutoPaintTargets = {
      rects: [],
      cells: [
        { x: 0, y: 0, color_id: 2 },
        { x: 2, y: 2, color_id: 3 },
      ],
    };

    const first = captureAutoPaintTargetsFromRect({
      existingTargets: existing,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 3,
      y2: 3,
    });
    expect(first.changed).toBe(true);
    expect(first.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 3, y2: 3, color_id: 15 }]);
    // (2,2) の古い個別マスは除去され、範囲外の (0,0) のみ残る
    expect(first.targets.cells).toEqual([{ x: 0, y: 0, color_id: 2 }]);

    // 同一状態で再キャプチャしても changed: false
    const second = captureAutoPaintTargetsFromRect({
      existingTargets: first.targets,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 3,
      y2: 3,
    });
    expect(second.changed).toBe(false);

    // 盤面色が #22 に変わった状態で maxRects=1 満杯でも同一座標置換で更新される
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 22 });
      }
    }
    const third = captureAutoPaintTargetsFromRect({
      existingTargets: first.targets,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 3,
      y2: 3,
      maxRects: 1,
    });
    expect(third.changed).toBe(true);
    expect(third.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 3, y2: 3, color_id: 22 }]);
    expect(third.targets.cells).toEqual([{ x: 0, y: 0, color_id: 2 }]);
  });

  it('captureAutoPaintTargetsFromRect は cells 上限接近時に面積2以上を圧縮し上限超過時は範囲外既存セルを保護する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    // 2x2=4マス同色 + 単独2マス = 計6マス
    setCell(buf, size, 2, 2, { factionId: 1, colorId: 5 });
    setCell(buf, size, 3, 2, { factionId: 1, colorId: 5 });
    setCell(buf, size, 2, 3, { factionId: 1, colorId: 5 });
    setCell(buf, size, 3, 3, { factionId: 1, colorId: 5 });
    setCell(buf, size, 5, 5, { factionId: 1, colorId: 8 });
    setCell(buf, size, 7, 7, { factionId: 1, colorId: 9 });

    const existing: AutoPaintTargets = {
      rects: [],
      cells: [{ x: 0, y: 0, color_id: 1 }],
    };

    // maxCells=2（範囲外1つがあるので実質枠1）→ 2x2 を矩形圧縮して残りのうち1つだけ格納、1つは truncated
    const res = captureAutoPaintTargetsFromRect({
      existingTargets: existing,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 2,
      y1: 2,
      x2: 8,
      y2: 8,
      maxCells: 2,
    });

    expect(res.changed).toBe(true);
    expect(res.targets.rects).toEqual([{ x1: 2, y1: 2, x2: 3, y2: 3, color_id: 5 }]);
    expect(res.targets.cells).toHaveLength(2);
    expect(res.targets.cells[0]).toEqual({ x: 0, y: 0, color_id: 1 });
    expect(res.truncatedCells).toBe(1);

    // 自領土0マス範囲
    const emptyRes = captureAutoPaintTargetsFromRect({
      existingTargets: existing,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 8,
      y1: 0,
      x2: 9,
      y2: 1,
    });
    expect(emptyRes.changed).toBe(false);
    expect(emptyRes.capturedCells).toBe(0);
  });

  it('追加・上書きで個別マスが上限に達しても取り込めなかった座標の既存矩形を残す', () => {
    const rect = { x1: 0, y1: 0, x2: 1, y2: 1, color_id: 7 };
    const existingTargets = { rects: [rect], cells: [{ x: 2, y: 0 }] };
    const snapshot = {
      minX: 0, minY: 0, width: 2, height: 2, capturedCells: 4,
      colors: new Int16Array([3, 4, 4, 3]),
    };
    const full = captureAutoPaintTargetsFromSnapshot({ existingTargets, snapshot, maxCells: 1 });
    expect(full.targets).toBe(existingTargets);
    expect(full.changed).toBe(false);
    expect(full.truncatedCells).toBe(4);

    const partial = captureAutoPaintTargetsFromSnapshot({ existingTargets, snapshot, maxCells: 2 });
    expect(partial.targets.rects).toEqual([rect]);
    expect(partial.targets.cells).toEqual([{ x: 2, y: 0 }, { x: 0, y: 0, color_id: 3 }]);
    expect(partial.truncatedCells).toBe(3);
  });

  it('captureAutoPaintTargetsFromRect は面積上限の半分超の既存矩形を再キャプチャしても分割破壊せず置換する', () => {
    const size = 12;
    const buf = createLandBoard(size);
    for (let y = 1; y <= 8; y++) {
      for (let x = 1; x <= 8; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 4 });
      }
    }
    const existing: AutoPaintTargets = {
      rects: [{ x1: 1, y1: 1, x2: 8, y2: 8, color_id: 4 }], // 64マス > 100の半分
      cells: [],
    };

    const sameColorRes = captureAutoPaintTargetsFromRect({
      existingTargets: existing,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 11,
      y2: 11,
      maxTotalCells: 100,
    });
    expect(sameColorRes.changed).toBe(false);
    expect(sameColorRes.truncatedCells).toBe(0);
    expect(sameColorRes.targets.rects).toEqual(existing.rects);
    expect(sameColorRes.targets.cells).toEqual([]);

    for (let y = 1; y <= 8; y++) {
      for (let x = 1; x <= 8; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 19 });
      }
    }
    const recolorRes = captureAutoPaintTargetsFromRect({
      existingTargets: existing,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 11,
      y2: 11,
      maxTotalCells: 100,
    });
    expect(recolorRes.changed).toBe(true);
    expect(recolorRes.truncatedCells).toBe(0);
    expect(recolorRes.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 8, y2: 8, color_id: 19 }]);
    expect(recolorRes.targets.cells).toEqual([]);
  });

  it('extractOwnedColorGridFromRect と captureAutoPaintTargetsFromSnapshot の分離実行が正しく動作する', () => {
    const size = 8;
    const buf = createLandBoard(size);
    for (let y = 2; y <= 4; y++) {
      for (let x = 3; x <= 5; x++) {
        setCell(buf, size, x, y, { factionId: 2, colorId: 14 });
      }
    }

    expect(extractOwnedColorGridFromRect(buf, size, size, 2, 0, 0, 2, 1)).toBeNull();

    const snap = extractOwnedColorGridFromRect(buf, size, size, 2, 0, 0, 7, 7);
    expect(snap).not.toBeNull();
    expect(snap?.minX).toBe(3);
    expect(snap?.minY).toBe(2);
    expect(snap?.width).toBe(3);
    expect(snap?.height).toBe(3);
    expect(snap?.capturedCells).toBe(9);

    const res = captureAutoPaintTargetsFromSnapshot({
      existingTargets: { rects: [], cells: [] },
      snapshot: snap,
    });
    expect(res.changed).toBe(true);
    expect(res.targets.rects).toEqual([{ x1: 3, y1: 2, x2: 5, y2: 4, color_id: 14 }]);
    expect(res.targets.cells).toEqual([]);
  });

  it('複数矩形のうち交差しない先頭矩形を同色再キャプチャしても順序が変わらず changed: false になる', () => {
    const size = 12;
    const buf = createLandBoard(size);
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 4 });
      }
    }
    for (let y = 6; y <= 9; y++) {
      for (let x = 6; x <= 9; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 8 });
      }
    }
    const existing: AutoPaintTargets = {
      rects: [
        { x1: 1, y1: 1, x2: 3, y2: 3, color_id: 4 },
        { x1: 6, y1: 6, x2: 9, y2: 9, color_id: 8 },
      ],
      cells: [],
    };

    const res = captureAutoPaintTargetsFromRect({
      existingTargets: existing,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 4,
      y2: 4,
    });
    expect(res.changed).toBe(false);
    expect(res.targets.rects).toEqual(existing.rects);

    // 交差する矩形 [A, B] で A を塗り直して再キャプチャすると前面移動する
    for (let y = 1; y <= 4; y++) {
      for (let x = 1; x <= 4; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 12 });
      }
    }
    const overlapExisting: AutoPaintTargets = {
      rects: [
        { x1: 1, y1: 1, x2: 4, y2: 4, color_id: 4 },
        { x1: 3, y1: 3, x2: 6, y2: 6, color_id: 8 },
      ],
      cells: [],
    };
    const overlapRes = captureAutoPaintTargetsFromRect({
      existingTargets: overlapExisting,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 4,
      y2: 4,
      maxRects: 2,
    });
    expect(overlapRes.changed).toBe(true);
    expect(overlapRes.targets.rects).toEqual([
      { x1: 3, y1: 3, x2: 6, y2: 6, color_id: 8 },
      { x1: 1, y1: 1, x2: 4, y2: 4, color_id: 12 },
    ]);
  });

  it('領土拡大や1マス色変更を含む再キャプチャで旧矩形を残留させず上限を圧迫しない', () => {
    const size = 14;
    const buf = createLandBoard(size);
    // 1. 小矩形を含む拡大領域を再キャプチャ → 1枚に統合され旧小矩形は消える
    for (let y = 1; y <= 6; y++) {
      for (let x = 1; x <= 6; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 5 });
      }
    }
    const expanded = captureAutoPaintTargetsFromRect({
      existingTargets: {
        rects: [{ x1: 2, y1: 2, x2: 3, y2: 3, color_id: 5 }],
        cells: [],
      },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 7,
      y2: 7,
    });
    expect(expanded.changed).toBe(true);
    expect(expanded.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 6, y2: 6, color_id: 5 }]);

    // 2. 面積上限の半分超 (64 > 100/2) の既存矩形で1マスだけ色変更しても切り詰めなしで更新される
    const buf2 = createLandBoard(size);
    for (let y = 1; y <= 8; y++) {
      for (let x = 1; x <= 8; x++) {
        setCell(buf2, size, x, y, { factionId: 1, colorId: x === 4 && y === 4 ? 21 : 4 });
      }
    }
    const oneDotChanged = captureAutoPaintTargetsFromRect({
      existingTargets: {
        rects: [{ x1: 1, y1: 1, x2: 8, y2: 8, color_id: 4 }],
        cells: [],
      },
      rawCells: buf2,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 10,
      y2: 10,
      maxTotalCells: 100,
    });
    expect(oneDotChanged.changed).toBe(true);
    expect(oneDotChanged.truncatedCells).toBe(0);
    expect(oneDotChanged.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 8, y2: 8, color_id: 4 }]);
    expect(oneDotChanged.targets.cells).toEqual([{ x: 4, y: 4, color_id: 21 }]);
  });

  it('重ね合わせ圧縮により異色ドットを含む矩形を少ない矩形数で表現し非自領土を巻き込まない', () => {
    const size = 24;
    const buf = createLandBoard(size);
    // 20x20 (#1) の中に異色ドット3箇所 (#9, #10, #11) と非自領土の穴はなし
    for (let y = 1; y <= 20; y++) {
      for (let x = 1; x <= 20; x++) {
        let colorId = 1;
        if (x === 5 && y === 5) colorId = 9;
        else if (x === 10 && y === 10) colorId = 10;
        else if (x >= 14 && x <= 16 && y >= 14 && y <= 16) colorId = 11;
        setCell(buf, size, x, y, { factionId: 1, colorId });
      }
    }

    const res = captureAutoPaintTargetsFromRect({
      existingTargets: { rects: [], cells: [] },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 22,
      y2: 22,
    });
    expect(res.truncatedCells).toBe(0);
    // 20x20 ベース矩形 + 3x3 前面矩形の2枚だけで済み、単色分割より大幅に少ない
    expect(res.targets.rects).toEqual([
      { x1: 1, y1: 1, x2: 20, y2: 20, color_id: 1 },
      { x1: 14, y1: 14, x2: 16, y2: 16, color_id: 11 },
    ]);
    expect(res.targets.cells).toEqual([
      { x: 5, y: 5, color_id: 9 },
      { x: 10, y: 10, color_id: 10 },
    ]);

    // サーバー優先順位（矩形は先頭→末尾上書き、最後に個別マス上書き）で全マス完全一致を検証
    const evalMap = new Map<string, number | null>();
    for (const r of res.targets.rects) {
      for (let y = r.y1; y <= r.y2; y++) {
        for (let x = r.x1; x <= r.x2; x++) {
          evalMap.set(`${x},${y}`, r.color_id ?? null);
        }
      }
    }
    for (const c of res.targets.cells) {
      evalMap.set(`${c.x},${c.y}`, c.color_id ?? null);
    }
    expect(evalMap.size).toBe(400);
    expect(evalMap.get('5,5')).toBe(9);
    expect(evalMap.get('10,10')).toBe(10);
    expect(evalMap.get('15,15')).toBe(11);
    expect(evalMap.get('2,2')).toBe(1);
  });

  it('colorMode: faction は多色領土を色指定なしの矩形へ圧縮し、replace モードは枠内の不要旧ターゲットを掃除する', () => {
    const size = 12;
    const buf = createLandBoard(size);
    for (let y = 1; y <= 5; y++) {
      for (let x = 1; x <= 5; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: (x + y) % 12 });
      }
    }

    const factionOnly = captureAutoPaintTargetsFromRect({
      existingTargets: { rects: [], cells: [] },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 7,
      y2: 7,
      colorMode: 'faction',
    });
    expect(factionOnly.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 5, y2: 5 }]);
    expect(factionOnly.targets.cells).toEqual([]);

    // 範囲内の一部マスが他領土になった場合、replace モードで枠内の古い個別マス・包含矩形を掃除し範囲外は残す
    setCell(buf, size, 2, 2, { factionId: 2, colorId: 3 });
    const existing: AutoPaintTargets = {
      rects: [
        { x1: 1, y1: 1, x2: 5, y2: 5, color_id: 7 },
        { x1: 9, y1: 9, x2: 10, y2: 10, color_id: 4 },
      ],
      cells: [
        { x: 2, y: 2, color_id: 1 }, // 枠内の旧自領土（今は敵領土）
        { x: 11, y: 11, color_id: 6 }, // 枠外
      ],
    };
    const replaced = captureAutoPaintTargetsFromRect({
      existingTargets: existing,
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 5,
      y2: 5,
      colorMode: 'faction',
      mergeMode: 'replace',
      replaceBounds: { x1: 1, y1: 1, x2: 5, y2: 5 },
    });
    expect(replaced.targets.rects.some((r) => r.x1 === 9 && r.y1 === 9)).toBe(true);
    expect(replaced.targets.rects.some((r) => r.x1 === 1 && r.y1 === 1 && r.x2 === 5)).toBe(false);
    expect(replaced.targets.cells.some((c) => c.x === 2 && c.y === 2)).toBe(false);
    expect(replaced.targets.cells.some((c) => c.x === 11 && c.y === 11)).toBe(true);
  });

  it('scanOwnedColorsInRect / scanOwnedClusterCells は分離トリミング・8近傍塊抽出・疎グリッド・limitReason 判定を行う', () => {
    const size = 16;
    const buf = createLandBoard(size);
    // 左上島 (1,1)-(3,3)
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 2 });
      }
    }
    // 海を挟んだ離れ島 (10,10)-(12,12)
    setCell(buf, size, 6, 6, { land: false });
    for (let y = 10; y <= 12; y++) {
      for (let x = 10; x <= 12; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 7 });
      }
    }

    const rawScan = scanOwnedColorsInRect(buf, size, 1, 0, 0, 15, 15);
    const trimmed = trimOwnedColorGrid(rawScan);
    expect(trimmed?.capturedCells).toBe(18);
    expect(trimmed?.minX).toBe(1);
    expect(trimmed?.width).toBe(12);

    const sparseRes = captureAutoPaintTargetsFromSnapshot({
      existingTargets: { rects: [], cells: [] },
      snapshot: trimmed,
    });
    expect(sparseRes.targets.rects).toEqual([
      { x1: 1, y1: 1, x2: 3, y2: 3, color_id: 2 },
      { x1: 10, y1: 10, x2: 12, y2: 12, color_id: 7 },
    ]);
    expect(sparseRes.generatedRects).toBe(2);
    expect(sparseRes.limitReason).toBeNull();

    // 塊スキャンは (2,2) 起点なら左上島 9マスのみ抽出
    const clusterScan = scanOwnedClusterCells(buf, size, 1, 2, 2);
    const clusterSnap = buildOwnedColorGridFromClusterScan(clusterScan);
    expect(clusterSnap?.capturedCells).toBe(9);
    expect(clusterSnap?.minX).toBe(1);
    expect(clusterSnap?.width).toBe(3);

    // 海や空き地クリック時は null
    expect(scanOwnedClusterCells(buf, size, 1, 6, 6)).toBeNull();
    expect(scanOwnedClusterCells(buf, size, 1, 8, 8)).toBeNull();

    // limitReason: maxRects=0 かつ maxCells=1 なら 'rects'
    const rectLimitRes = captureAutoPaintTargetsFromSnapshot({
      existingTargets: { rects: [], cells: [] },
      snapshot: clusterSnap,
      maxRects: 0,
      maxCells: 1,
    });
    expect(rectLimitRes.truncatedCells).toBe(8);
    expect(rectLimitRes.limitReason).toBe('rects');
  });

  it('scanOwnedClusterCells の faction モード・上限打ち切り・既存個別マス再キャプチャ件数・area/cells 上限理由を正しく判定する', () => {
    const size = 16;
    const buf = createLandBoard(size);
    // 3x3 の多色塊
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: (x + y) % 10 });
      }
    }

    // 1. faction モードでは色がすべて 0 に正規化され、矩形に color_id が付かない
    const factionCluster = scanOwnedClusterCells(buf, size, 1, 2, 2, 'faction');
    expect(factionCluster?.truncated).toBe(false);
    expect(Array.from(factionCluster?.colors ?? [])).toEqual(Array(9).fill(0));
    const factionSnap = buildOwnedColorGridFromClusterScan(factionCluster);
    const factionRes = captureAutoPaintTargetsFromSnapshot({
      existingTargets: { rects: [], cells: [] },
      snapshot: factionSnap,
      colorMode: 'faction',
    });
    expect(factionRes.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 3, y2: 3 }]);

    // 2. maxCells ちょうどは truncated: false、超過は truncated: true
    expect(scanOwnedClusterCells(buf, size, 1, 2, 2, 'colors', 9)?.truncated).toBe(false);
    const truncScan = scanOwnedClusterCells(buf, size, 1, 2, 2, 'colors', 8);
    expect(truncScan?.truncated).toBe(true);
    expect(truncScan?.keys.length).toBe(8);

    // 3. 既存個別マス 5 件を別色へ更新して再キャプチャしても generatedCells === 5 が返る
    const smallBuf = createLandBoard(size);
    const existingSmallCells = [];
    for (let x = 1; x <= 5; x++) {
      setCell(smallBuf, size, x, 1, { factionId: 1, colorId: 12 });
      existingSmallCells.push({ x, y: 1, color_id: 2 });
    }
    const recolorCellsRes = captureAutoPaintTargetsFromRect({
      existingTargets: { rects: [], cells: existingSmallCells },
      rawCells: smallBuf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 5,
      y2: 1,
    });
    expect(recolorCellsRes.changed).toBe(true);
    expect(recolorCellsRes.generatedRects).toBe(0);
    expect(recolorCellsRes.generatedCells).toBe(5);
    expect(recolorCellsRes.targets.cells).toEqual(
      existingSmallCells.map((c) => ({ ...c, color_id: 12 }))
    );

    // 4. limitReason: 'area' と 'cells' の判定
    const areaLimitRes = captureAutoPaintTargetsFromSnapshot({
      existingTargets: { rects: [], cells: [] },
      snapshot: factionSnap,
      maxRects: 10,
      maxTotalCells: 1,
      maxCells: 1,
    });
    expect(areaLimitRes.truncatedCells).toBe(8);
    expect(areaLimitRes.limitReason).toBe('area');

    const isolatedBuf = createLandBoard(size);
    setCell(isolatedBuf, size, 1, 1, { factionId: 1, colorId: 3 });
    setCell(isolatedBuf, size, 3, 1, { factionId: 1, colorId: 3 });
    setCell(isolatedBuf, size, 5, 1, { factionId: 1, colorId: 3 });
    const cellLimitRes = captureAutoPaintTargetsFromRect({
      existingTargets: { rects: [], cells: [] },
      rawCells: isolatedBuf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 6,
      y2: 2,
      maxRects: 10,
      maxTotalCells: 100,
      maxCells: 2,
    });
    expect(cellLimitRes.truncatedCells).toBe(1);
    expect(cellLimitRes.limitReason).toBe('cells');
  });

  it('重ね合わせ圧縮時に既存小矩形を含む広域再キャプチャで順序逆転せず、切り詰め時はベース色誤登録を防ぐ', () => {
    const size = 14;
    const buf = createLandBoard(size);
    // (0,0)-(9,9) を色1で塗り、中央 (2,2)-(4,4) の 3x3 だけ色2にする
    for (let y = 0; y <= 9; y++) {
      for (let x = 0; x <= 9; x++) {
        const isInner = x >= 2 && x <= 4 && y >= 2 && y <= 4;
        setCell(buf, size, x, y, { factionId: 1, colorId: isInner ? 2 : 1 });
      }
    }

    // 1. 既存小矩形 (2,2)-(4,4) が origIdx=0 にある状態で全体を再キャプチャしても、大矩形(色1)→小矩形(色2)の順になる
    const layeredRes = captureAutoPaintTargetsFromRect({
      existingTargets: {
        rects: [{ x1: 2, y1: 2, x2: 4, y2: 4, color_id: 2 }],
        cells: [],
      },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 9,
      y2: 9,
    });
    expect(layeredRes.targets.rects).toEqual([
      { x1: 0, y1: 0, x2: 9, y2: 9, color_id: 1 },
      { x1: 2, y1: 2, x2: 4, y2: 4, color_id: 2 },
    ]);

    // 2. 重ね合わせベース候補がありつつ maxRects=1 かつ maxCells=2 で異色マスが切り詰められる場合、
    // 異色マスをベース色1で誤登録しない（純単色矩形へフォールバックし、登録済みマスの色はすべて盤面と一致する）
    const truncBuf = createLandBoard(size);
    for (let y = 0; y <= 9; y++) {
      for (let x = 0; x <= 9; x++) {
        setCell(truncBuf, size, x, y, { factionId: 1, colorId: 1 });
      }
    }
    // 異色マスを4点散らばらせる（maxCells=2 では収まらない）
    setCell(truncBuf, size, 1, 1, { factionId: 1, colorId: 9 });
    setCell(truncBuf, size, 8, 1, { factionId: 1, colorId: 10 });
    setCell(truncBuf, size, 1, 8, { factionId: 1, colorId: 11 });
    setCell(truncBuf, size, 8, 8, { factionId: 1, colorId: 12 });

    const truncRes = captureAutoPaintTargetsFromRect({
      existingTargets: { rects: [], cells: [] },
      rawCells: truncBuf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 9,
      y2: 9,
      maxRects: 1,
      maxCells: 2,
    });
    expect(truncRes.truncatedCells).toBeGreaterThan(0);
    const evalMap = new Map<string, number | null>();
    for (const r of truncRes.targets.rects) {
      for (let y = r.y1; y <= r.y2; y++) {
        for (let x = r.x1; x <= r.x2; x++) {
          evalMap.set(`${x},${y}`, r.color_id ?? null);
        }
      }
    }
    for (const c of truncRes.targets.cells) {
      evalMap.set(`${c.x},${c.y}`, c.color_id ?? null);
    }
    for (const [key, cid] of evalMap.entries()) {
      const [xs, ys] = key.split(',').map(Number);
      const off = (ys * size + xs) * CELL_BYTES;
      const actualColor = truncBuf[off + 1] & 0xff;
      expect(cid).toBe(actualColor);
    }
  });

  it('矩形上限時でも統合可能な極小単色一致矩形を事前解放し、孤立極小矩形は保持する', () => {
    const size = 16;
    const buf = createLandBoard(size);
    // 左上 6x6 を同色#4 で塗り、離れ領域 3x3 を色#8 で塗る
    for (let y = 1; y <= 6; y++) {
      for (let x = 1; x <= 6; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 4 });
      }
    }
    for (let y = 10; y <= 12; y++) {
      for (let x = 10; x <= 12; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 8 });
      }
    }

    // maxRects=2 で既存に極小2x2(#4)と離れ3x3(#8)がある状態から左上6x6を取り込むと1枚に統合される
    const mergedRes = captureAutoPaintTargetsFromRect({
      existingTargets: {
        rects: [
          { x1: 2, y1: 2, x2: 3, y2: 3, color_id: 4 },
          { x1: 10, y1: 10, x2: 12, y2: 12, color_id: 8 },
        ],
        cells: [],
      },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 6,
      y2: 6,
      maxRects: 2,
    });
    expect(mergedRes.truncatedCells).toBe(0);
    expect(mergedRes.targets.rects).toEqual([
      { x1: 10, y1: 10, x2: 12, y2: 12, color_id: 8 },
      { x1: 1, y1: 1, x2: 6, y2: 6, color_id: 4 },
    ]);

    // 周囲に同色隣接がない孤立2x2(#4)のそのまま再キャプチャではバラさず保持し changed: false
    const isoBuf = createLandBoard(size);
    for (let y = 2; y <= 3; y++) {
      for (let x = 2; x <= 3; x++) {
        setCell(isoBuf, size, x, y, { factionId: 1, colorId: 4 });
      }
    }
    const isoRes = captureAutoPaintTargetsFromRect({
      existingTargets: {
        rects: [{ x1: 2, y1: 2, x2: 3, y2: 3, color_id: 4 }],
        cells: [],
      },
      rawCells: isoBuf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 4,
      y2: 4,
    });
    expect(isoRes.changed).toBe(false);
    expect(isoRes.targets.rects).toEqual([{ x1: 2, y1: 2, x2: 3, y2: 3, color_id: 4 }]);
  });

  it('upsertAutoPaintRect は交差する後続矩形がある場合の同一座標更新を最前面へ移動する', () => {
    const base: AutoPaintRect[] = [
      { x1: 1, y1: 1, x2: 5, y2: 5, color_id: 1 },
      { x1: 4, y1: 4, x2: 8, y2: 8, color_id: 2 },
    ];
    // 交差する矩形 #2 より背面にある #1 を再登録すると末尾（最前面）へ移動する
    const moved = upsertAutoPaintRect(base, { x1: 5, y1: 5, x2: 1, y2: 1, color_id: 3 });
    expect(moved.status).toBe('updated');
    expect(moved.movedToFront).toBe(true);
    expect(moved.selectedIndex).toBe(1);
    expect(moved.rects).toEqual([
      { x1: 4, y1: 4, x2: 8, y2: 8, color_id: 2 },
      { x1: 1, y1: 1, x2: 5, y2: 5, color_id: 3 },
    ]);

    // すでに最前面の同一座標を同色で再指定した場合は変更なし
    const unchanged = upsertAutoPaintRect(moved.rects, { x1: 1, y1: 1, x2: 5, y2: 5, color_id: 3 });
    expect(unchanged.status).toBe('unchanged');
    expect(unchanged.movedToFront).toBe(false);

    // 交差しない末尾手前の矩形の色更新はその場で更新され順序を保つ
    const nonOverlap: AutoPaintRect[] = [
      { x1: 1, y1: 1, x2: 3, y2: 3, color_id: 1 },
      { x1: 10, y1: 10, x2: 12, y2: 12, color_id: 2 },
    ];
    const inPlace = upsertAutoPaintRect(nonOverlap, { x1: 1, y1: 1, x2: 3, y2: 3, color_id: 9 });
    expect(inPlace.status).toBe('updated');
    expect(inPlace.movedToFront).toBe(false);
    expect(inPlace.selectedIndex).toBe(0);
    expect(inPlace.rects).toEqual([
      { x1: 1, y1: 1, x2: 3, y2: 3, color_id: 9 },
      { x1: 10, y1: 10, x2: 12, y2: 12, color_id: 2 },
    ]);
  });

  it('256色パレット後半の色ID(128, 255)を矩形・塊・置換モードで欠落せずキャプチャできる', () => {
    const size = 16;
    const buf = createLandBoard(size);
    // 3x3 (面積9 >= AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA) の矩形 (color_id: 128) と単セル (color_id: 255)
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 1, colorId: 128 });
      }
    }
    setCell(buf, size, 5, 5, { factionId: 1, colorId: 255 });

    // 矩形キャプチャ (colors モード)
    const rectRes = captureAutoPaintTargetsFromRect({
      existingTargets: { rects: [], cells: [] },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 0,
      y1: 0,
      x2: 7,
      y2: 7,
      colorMode: 'colors',
    });
    expect(rectRes.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 3, y2: 3, color_id: 128 }]);
    expect(rectRes.targets.cells).toEqual([{ x: 5, y: 5, color_id: 255 }]);

    // 塊スキャン経路 (buildOwnedColorGridFromClusterScan + captureAutoPaintTargetsFromSnapshot)
    const clusterScan = scanOwnedClusterCells(buf, size, 1, 2, 2);
    const clusterSnap = buildOwnedColorGridFromClusterScan(clusterScan);
    expect(clusterSnap).not.toBeNull();
    const clusterRes = captureAutoPaintTargetsFromSnapshot({
      existingTargets: { rects: [], cells: [] },
      snapshot: clusterSnap,
      colorMode: 'colors',
    });
    expect(clusterRes.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 3, y2: 3, color_id: 128 }]);

    // 置換モードでも既存が消えるだけで終わらず新色128/255が反映される
    const replaceRes = captureAutoPaintTargetsFromRect({
      existingTargets: {
        rects: [{ x1: 1, y1: 1, x2: 3, y2: 3, color_id: 1 }],
        cells: [{ x: 5, y: 5, color_id: 2 }],
      },
      rawCells: buf,
      boardWidth: size, boardHeight: size,
      myFactionId: 1,
      x1: 1,
      y1: 1,
      x2: 5,
      y2: 5,
      colorMode: 'colors',
      mergeMode: 'replace',
      replaceBounds: { x1: 1, y1: 1, x2: 5, y2: 5 },
    });
    expect(replaceRes.targets.rects).toEqual([{ x1: 1, y1: 1, x2: 3, y2: 3, color_id: 128 }]);
    expect(replaceRes.targets.cells).toEqual([{ x: 5, y: 5, color_id: 255 }]);
  });

  it('areAutoPaintDraftsEqual は範囲モード未編集時に他端末の方針変更が混入しても一致と判定する', () => {
    const prevBaseline = {
      enabled: true,
      pct: 50 as const,
      ap_mode: 'ratio' as const,
      reserve_ap: 50,
      mode: 'targeted' as const,
      target_layers: 2,
      targets: { rects: [{ x1: 1, y1: 1, x2: 3, y2: 3 }], cells: [] },
      strategy: 'default' as const,
      strategy_faction_id: 0,
    };
    // 他端末が通常モード+侵攻方針へ変更した直後の再レンダー時、form.strategy に新しい方針値が混入しても一致と判定する
    const formWithNextStrategy = {
      ...prevBaseline,
      strategy: 'invade' as const,
      strategy_faction_id: 7,
    };
    expect(areAutoPaintDraftsEqual(formWithNextStrategy, prevBaseline)).toBe(true);

    // 実際にユーザーがフォーム設定を変更している場合は不一致 (false) と判定する
    expect(
      areAutoPaintDraftsEqual({ ...formWithNextStrategy, pct: 75 }, prevBaseline)
    ).toBe(false);
    // 通常モードで方針を直接変更した場合も不一致 (false) と判定する
    const allBaseline = { ...prevBaseline, mode: 'all' as const };
    expect(
      areAutoPaintDraftsEqual({ ...allBaseline, strategy: 'invade' }, allBaseline)
    ).toBe(false);
  });
});

it('走査上限で既存矩形を保持して再圧縮するときも新しい縞を取り込む', { timeout: 15_000 }, () => {
  const size = 700;
  const colors = Int16Array.from({ length: size * size }, (_, i) => 1 + i % 2);
  const existing = { x1: 699, y1: 0, x2: 699, y2: 699, color_id: 2 };
  const result = captureAutoPaintTargetsFromSnapshot({
    existingTargets: { cells: [], rects: [existing] },
    snapshot: { width: size, height: size, minX: 0, minY: 0, colors, capturedCells: colors.length },
  });
  expect(result.truncatedCells).toBeGreaterThan(0);
  expect(result.targets.rects).toContainEqual(existing);
  expect(result.generatedRects).toBeGreaterThan(0);
  expect(result.targets.rects.length).toBeLessThan(32);
});

it('広い疎な縞模様は空白列を飛ばして32本すべてを取り込む', () => {
  const colors = new Int16Array(1_000_000).fill(-1);
  for (let y = 0; y < 1000; y++) {
    for (let x = 0; x < 1000; x += 32) colors[y * 1000 + x] = 1;
  }
  const result = captureAutoPaintTargetsFromSnapshot({
    existingTargets: { cells: [], rects: [] },
    snapshot: { width: 1000, height: 1000, minX: 0, minY: 0, colors, capturedCells: 32000 },
  });
  expect(result.generatedRects).toBe(32);
  expect(result.generatedCells).toBe(0);
  expect(result.truncatedCells).toBe(0);
});

it('applyAutoPaintSyncToUser は古い auto_paint_version のHTTP/WS反映を無視し新しい版のみ適用する', () => {
  const baseUser = {
    id: 1,
    username: 'u',
    ap: 10,
    max_ap: 100,
    faction_id: 1,
    auto_paint_enabled: true,
    auto_paint_pct: 75,
    auto_paint_ap_mode: 'ratio' as const,
    auto_paint_reserve_ap: 0,
    auto_paint_mode: 'all' as const,
    auto_paint_target_layers: 2,
    auto_paint_targets: { rects: [], cells: [] },
    auto_paint_strategy: 'invade' as const,
    auto_paint_strategy_faction_id: 0,
    auto_paint_version: 5,
    permissions: {
      is_leader: true,
      is_vice_leader: false,
      can_declare_war: true,
      can_ceasefire: true,
      can_manage_members: true,
      can_recolor: true,
    },
    incoming_join_requests: [],
    outgoing_join_request_faction_ids: [],
  };
  // 古い版 (4 < 5) は無視される
  const stale = applyAutoPaintSyncToUser(baseUser, {
    auto_paint_enabled: false,
    auto_paint_pct: 25,
    auto_paint_version: 4,
  });
  expect(stale).toBeNull();

  // 新しい版 (6 >= 5) は適用される
  const fresh = applyAutoPaintSyncToUser(baseUser, {
    auto_paint_enabled: true,
    auto_paint_pct: 100,
    auto_paint_version: 6,
  });
  expect(fresh?.auto_paint_pct).toBe(100);
  expect(fresh?.auto_paint_version).toBe(6);
});

it.each(['範囲', '連結領土'])('%sの取り込みで同盟支援を保持し、保存後の再取り込みは変更なし', (mode) => {
  const raw = createLandBoard(8);
  setCell(raw, 8, 2, 2, { factionId: 1, colorId: 3 });
  const snapshot = mode === '範囲'
    ? extractOwnedColorGridFromRect(raw, 8, 8, 1, 1, 1, 4, 4, 'colors')
    : buildOwnedColorGridFromClusterScan(scanOwnedClusterCells(raw, 8, 1, 2, 2));
  const capture = (existingTargets: import('./protocol').AutoPaintTargets) =>
    captureAutoPaintTargetsFromSnapshot({ existingTargets, snapshot, colorMode: 'colors', mergeMode: 'merge' });
  for (const setting of [{ alliance_support: false }, {}]) {
    const result = capture({ cells: [], rects: [], ...setting });
    expect(result.changed).toBe(true);
    const reopened = buildAutoPaintDraftFromUser({
      auto_paint_targets: JSON.parse(JSON.stringify(result.targets)),
    } as import('./protocol').UserProfile);
    expect(reopened.targets.alliance_support ?? true).toBe(!('alliance_support' in setting));
    expect(capture(reopened.targets).changed).toBe(false);
  }
});

it('autoPaintTargetsIntersectDirtyRects は範囲外で false、範囲内・個別セル・不正境界で true を返す', () => {
  const targets = {
    rects: [{ x1: 10, y1: 10, x2: 20, y2: 20 }],
    cells: [{ x: 30, y: 30 }],
  };
  expect(autoPaintTargetsIntersectDirtyRects(targets, [{ minX: 0, minY: 0, maxX: 9, maxY: 9 }])).toBe(false);
  expect(autoPaintTargetsIntersectDirtyRects(targets, [{ minX: 15, minY: 15, maxX: 25, maxY: 25 }])).toBe(true);
  expect(autoPaintTargetsIntersectDirtyRects(targets, [{ minX: 29, minY: 30, maxX: 31, maxY: 30 }])).toBe(true);
  expect(autoPaintTargetsIntersectDirtyRects(targets, [])).toBe(true);
  expect(autoPaintTargetsIntersectDirtyRects(targets, [{ minX: 5, minY: 5, maxX: 2, maxY: 8 }])).toBe(true);
  expect(autoPaintTargetsIntersectDirtyRects({ rects: [], cells: [] }, [{ minX: 0, minY: 0, maxX: 5, maxY: 5 }])).toBe(false);
});

it('未編集の範囲は値と版だけの変更に追従し、追記後は旧基準を維持する', () => {
  const base = buildAutoPaintDraftFromUser(null);
  const a = { ...base, editBase: base, baseVersion: 3 };
  const b = { ...base, targets: { rects: [], cells: [{ x: 3, y: 2 }] } };
  const followed = resumeAutoPaintDraft(a, b, 4);
  const append = (draft: AutoPaintDraft) => ({
    ...draft, targets: { rects: [], cells: [...draft.targets.cells, { x: 4, y: 2 }] },
  });
  const edit = append(followed);
  expect(edit.targets.cells).toHaveLength(2);
  expect(autoPaintPatchVersions({ targets: edit.targets }, edit)).toEqual({ base_version: 4 });
  const unchanged = resumeAutoPaintDraft(followed, b, 5);
  expect(unchanged.fieldVersions?.targets).toBe(5);
  const conflict = resumeAutoPaintDraft(edit, base, 5);
  expect(conflict.fieldVersions?.targets).toBe(4);
  expect(conflict.targets).toEqual(edit.targets);
});
