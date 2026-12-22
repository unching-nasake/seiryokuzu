import { describe, expect, it } from 'vitest';
import { createEncirclementScanCache } from './encirclement';
import {
  buildMultiSelectExecutionSteps,
  cellKey,
  clampRectToBoard,
  collectRectAddCells,
  collectRectRemoveCells,
  collectRectUpsertCells,
  classifyBatchOwnedNeighbor,
  computeBatchStepDelayMs,
  computeRateLimitBackoffMs,
  DEFAULT_COST_CONFIG,
  ENEMY_REQUIRES_ADJACENCY_REASON,
  estimateBatchDurationSec,
  evaluateLiveBatchStep,
  isApShortageErrorMessage,
  isFatalBatchErrorMessage,
  isGlobalRecolorRateLimitMessage,
  isRateLimitErrorMessage,
  isStrictRecolorRateLimitMessage,
  MAX_MULTI_SELECT_CELLS,
  resolveMultiSelectMaxCells,
  mergePendingCoreDist,
  MultiSelectCell,
  MultiSelectPlannedItem,
  MultiSelectPlanParams,
  normalizeMultiSelectTargetLayers,
  planMultiSelectExecution,
  scanNearestCoreChebyshevDistWithCutoff,
  shouldRetryPendingReflectSkip,
} from './multiPaint';
import { CELL_BYTES } from './protocol';

function createLandBoard(size: number): Uint8Array {
  const buf = new Uint8Array(size * size * CELL_BYTES);
  for (let i = 0; i < size * size; i++) {
    buf[i * CELL_BYTES] = 1; // terrain = land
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
    isCore?: boolean;
    factionId?: number;
    oldCoreFaction?: number;
    oldCoreTtl?: number;
  }
): void {
  const off = (y * size + x) * CELL_BYTES;
  buf[off] = opts.land === false ? 0 : 1;
  buf[off + 1] = (opts.colorId ?? 0) & 0xff;
  buf[off + 2] = opts.layers ?? 0;
  buf[off + 3] = (opts.isCore ? 1 : 0) | (((opts.oldCoreTtl ?? 0) & 0x0f) << 4);
  const fid = opts.factionId ?? 0;
  buf[off + 4] = fid & 0xff;
  buf[off + 5] = (fid >> 8) & 0xff;
  const ocf = opts.oldCoreFaction ?? 0;
  buf[off + 6] = ocf & 0xff;
  buf[off + 7] = (ocf >> 8) & 0xff;
}

function naiveNearestOwnedDist(
  buf: Uint8Array,
  size: number,
  x: number,
  y: number,
  fid: number
): number {
  let best = Number.MAX_SAFE_INTEGER;
  for (let cy = 0; cy < size; cy++) {
    for (let cx = 0; cx < size; cx++) {
      const off = (cy * size + cx) * CELL_BYTES;
      if ((buf[off] & 1) === 1 && (buf[off + 4] | (buf[off + 5] << 8)) === fid) {
        const d = Math.max(Math.abs(cx - x), Math.abs(cy - y));
        if (d < best) best = d;
      }
    }
  }
  return best === Number.MAX_SAFE_INTEGER ? -1 : best;
}

function baseParams(overrides: Partial<MultiSelectPlanParams> = {}): MultiSelectPlanParams {
  return {
    myFactionId: 1,
    isLoggedIn: true,
    mode: 0,
    selectedColorId: 5,
    warFactionIds: new Set<number>(),
    canDeclareWar: true,
    canRecolor: true,
    phase: 'active',
    costConfig: DEFAULT_COST_CONFIG,
    maxLayers: 10,
    availableAp: 100,
    ...overrides,
  };
}

describe('multiPaint', () => {
  it('先行開戦で自動参戦する場合だけ保護中の同盟員を後続候補に戻す', () => {
    const buf = createLandBoard(6);
    setCell(buf, 6, 1, 1, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, 6, 2, 1, { factionId: 2, layers: 1 });
    setCell(buf, 6, 1, 2, { factionId: 3, layers: 1 });
    const cells = [{ x: 1, y: 2 }, { x: 2, y: 1 }];
    const plan = (options: Partial<MultiSelectPlanParams> = {}, selected = cells) =>
      planMultiSelectExecution(buf, 6, selected, baseParams({
        protectedFactionTicks: new Map([[3, 5]]),
        allianceGroups: [[2, 3]],
        ...options,
      }), (x, y, fid) => naiveNearestOwnedDist(buf, 6, x, y, fid));

    const joined = plan();
    expect(joined.executable.map(c => c.targetFactionId)).toEqual([2, 3]);
    expect(joined.executable[1]).toMatchObject({ needsWarConfirm: false, requiresAutoJoin: true });
    expect(joined.warTargets.map(w => w.factionId)).toEqual([2]);
    expect(joined.withoutWar?.executable).toHaveLength(0);
    expect(plan({ truceFactionTicks: new Map([[3, 2]]) }).executable.map(c => c.targetFactionId)).toEqual([2]);
    expect(plan({ warFactionIds: new Set([2]) }).executable.map(c => c.targetFactionId)).toEqual([2]);
    expect(plan({ canDeclareWar: false }).executable).toHaveLength(0);
    const alone = plan({}, cells.slice(0, 1));
    expect(alone.executable).toHaveLength(0);
    expect(alone.skipped[0].reason).toContain('保護期間中');
  });


  it('同じ敵と交戦中の同盟国だけを攻撃の起点にし、同盟国内の攻撃は拒否する', () => {
    const size = 50;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, isCore: true, layers: 1 });
    setCell(buf, size, 40, 1, { factionId: 2, isCore: true, layers: 1 });
    setCell(buf, size, 41, 1, { factionId: 3, layers: 1 });
    const plan = (allies: Record<number, number[]>) => planMultiSelectExecution(
      buf, size, [{x:40,y:1},{x:41,y:1}],
      baseParams({targetLayers: 3, warFactionIds:new Set([3]), support:{ allies, invitations:[] }}),
      (x,y,id) => naiveNearestOwnedDist(buf,size,x,y,id)
    );
    expect(plan({0:[2]}).executable).toHaveLength(0);
    const shared = plan({0:[2],3:[2]});
    expect(shared.executable).toHaveLength(1);
    expect(shared.executable[0]).toMatchObject({targetFactionId:3,coreDistanceAddedAp:0,isEnclave:false,actionCount:1,targetLayers:1});
    expect(buildMultiSelectExecutionSteps(shared.executable, shared.targetLayers)).toHaveLength(1);
    expect(shared.skipped[0].reason).toContain('同盟国');
  });

  it.each([
    { ttl: 5, quota: 0, distance: 2 },
    { ttl: 5, quota: 1, distance: 0 },
    { ttl: 0, quota: 1, distance: 7 },
  ])('同盟国の旧中核復活と連結昇格を共同参戦先だけの距離に反映する %o', ({ ttl, quota, distance }) => {
    const size = 12;
    const buf = createLandBoard(size);
    setCell(buf, size, 0, 1, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 1, 1, { factionId: 3, layers: 1, isCore: true });
    setCell(buf, size, 6, 1, { factionId: 2, layers: 1, oldCoreFaction: 3, oldCoreTtl: ttl });
    setCell(buf, size, 7, 1, { factionId: 3, layers: 1 });
    setCell(buf, size, 8, 1, { factionId: 2, layers: 1 });
    setCell(buf, size, 9, 1, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 6, 3, { factionId: 4, layers: 1 });
    setCell(buf, size, 6, 4, { factionId: 1, layers: 1 });
    const plan = planMultiSelectExecution(
      buf, size, [{ x: 6, y: 1 }, { x: 8, y: 1 }, { x: 6, y: 3 }, { x: 6, y: 2 }],
      baseParams({
        warFactionIds: new Set([2, 4]),
        support: { allies: { 0: [3], 2: [3] }, invitations: [] },
        initialCoreRemaining: 1,
        allyInitialCoreRemaining: { 3: quota },
        costConfig: {
          ...DEFAULT_COST_CONFIG, core_distance_threshold: 1, core_distance_step: 1, core_distance_rate: 1,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const [restore, joint, separate, neutral] = plan.executable;
    expect(restore).toMatchObject({ x: 6, y: 1, supportOwner: 3 });
    expect(restore.expectedNewCoreCoords).toBeUndefined();
    expect(joint).toMatchObject({ x: 8, y: 1, supportOwner: 3, coreDistance: distance });
    expect(separate).toMatchObject({ x: 6, y: 3, coreDistance: 6 });
    expect(neutral).toMatchObject({ x: 6, y: 2, coreDistance: ttl ? 0 : 5 });
    expect(neutral.expectedNewCoreCoords).toBeUndefined();
  });

  it('自勢力Aの枠0で支援先Bの枠が1から0へ変わったとき、旧中核復活は維持しつつ周囲占領地の初期中核化と後続AP割安見積もりをなくす', () => {
    const size = 12;
    const buf = createLandBoard(size);
    // A(1)は離れた中核(0,1)、B(2)は中核(1,1)と敵C(3)が持つBの旧中核(5,1)に隣接する占領地(6,1)を持つ
    setCell(buf, size, 0, 1, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 1, 1, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 5, 1, { factionId: 3, layers: 1, oldCoreFaction: 2, oldCoreTtl: 5 });
    setCell(buf, size, 6, 1, { factionId: 2, layers: 1 });
    setCell(buf, size, 7, 1, { factionId: 3, layers: 1 });
    setCell(buf, size, 8, 1, { factionId: 3, layers: 1, isCore: true });
    const runPlan = (bQuota: number) =>
      planMultiSelectExecution(
        buf,
        size,
        [
          { x: 5, y: 1 },
          { x: 7, y: 1 },
        ],
        baseParams({
          warFactionIds: new Set([3]),
          support: { allies: { 0: [2], 3: [2] }, invitations: [] },
          initialCoreRemaining: 0,
          allyInitialCoreRemaining: { 2: bQuota },
          costConfig: {
            ...DEFAULT_COST_CONFIG,
            core_distance_threshold: 1,
            core_distance_step: 1,
            core_distance_rate: 1,
          },
        }),
        (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
      );

    // 対照: Bの枠1残り -> (5,1)旧中核復活で隣接の(6,1)も初期中核化 -> 後続(7,1)の中核距離は0
    const withQuota = runPlan(1);
    expect(withQuota.executable[0]).toMatchObject({ x: 5, y: 1, supportOwner: 2 });
    expect(withQuota.executable[1]).toMatchObject({
      x: 7,
      y: 1,
      supportOwner: 2,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
    });

    // Bの枠0 -> (5,1)の旧中核復活自体は維持するが(6,1)は昇格しない -> 後続(7,1)の中核距離は2で割安にならない
    const withoutQuota = runPlan(0);
    expect(withoutQuota.executable[0]).toMatchObject({ x: 5, y: 1, supportOwner: 2 });
    expect(withoutQuota.executable[1]).toMatchObject({
      x: 7,
      y: 1,
      supportOwner: 2,
      coreDistance: 2,
    });
    expect(withoutQuota.executable[1].coreDistanceAddedAp).toBeGreaterThan(0);
  });

  it('同盟国の非中核数を索引から一度だけ取得し、通常領土を得た後の連結昇格に反映する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 4, 3, { factionId: 1, layers: 1 });
    setCell(buf, size, 9, 8, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 0, 1, { factionId: 3, layers: 1, isCore: true });
    const cells = Array.from({ length: 7 }, (_, i) => ({ x: i + 1, y: 1 }));
    for (const { x, y } of cells) {
      setCell(buf, size, x, y, {
        factionId: 2, layers: 1,
        ...(x === 1 || x === 7 ? { oldCoreFaction: 3, oldCoreTtl: 5 } : {}),
      });
    }
    setCell(buf, size, 8, 1, { factionId: 2, layers: 1, isCore: true });
    let allyLookups = 0;
    const plan = planMultiSelectExecution(
      buf, size, [...cells, { x: 4, y: 2 }],
      baseParams({
        warFactionIds: new Set([2]),
        support: { allies: { 0: [3], 2: [3] }, invitations: [] },
        allyInitialCoreRemaining: { 3: 5 },
        getFactionCounts(fid) {
          if (fid === 3) allyLookups++;
          return { territory: fid === 3 ? 1 : fid === 2 ? 8 : 2, cores: 1 };
        },
        costConfig: {
          ...DEFAULT_COST_CONFIG, core_distance_threshold: 1, core_distance_step: 1, core_distance_rate: 1,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.slice(0, 7).map((e) => e.supportOwner)).toEqual(Array(7).fill(3));
    expect(plan.executable[7]).toMatchObject({ x: 4, y: 2, coreDistanceAddedAp: 0 });
    expect(allyLookups).toBe(1);
  });

  it('海越え攻撃の出港地からの距離に同盟国が奪還した中核を使う', () => {
    const size = 10;
    const buf = createLandBoard(size);
    for (let x = 0; x < size; x++) setCell(buf, size, x, 3, { land: false });
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 6, 1, { factionId: 3, layers: 1 });
    setCell(buf, size, 6, 2, { factionId: 2, layers: 1, oldCoreFaction: 3, oldCoreTtl: 5 });
    setCell(buf, size, 6, 4, { factionId: 2, layers: 1 });
    setCell(buf, size, 6, 5, { factionId: 2, layers: 1, isCore: true });
    const plan = planMultiSelectExecution(
      buf, size, [{ x: 6, y: 2 }, { x: 6, y: 4 }],
      baseParams({
        warFactionIds: new Set([2]),
        support: { allies: { 0: [3], 2: [3] }, invitations: [] },
        costConfig: {
          ...DEFAULT_COST_CONFIG, core_distance_threshold: 1, core_distance_step: 1, core_distance_rate: 1,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable[1]).toMatchObject({ x: 6, y: 4, supportOwner: 3, coreDistance: 2 });
  });

  it.each([
    { selfX: 0, order: [2, 1], supportOwner: 3 },
    { selfX: 1, order: [1, 2], supportOwner: undefined },
  ])('海越えの同コスト候補は最寄りの出港勢力が復活できる旧中核を優先する %o', ({ selfX, order, supportOwner }) => {
    const size = 8;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    setCell(buf, size, selfX, 3, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 1, 1, { factionId: 3, layers: 1, isCore: true });
    setCell(buf, size, 1, 0, { factionId: 4, layers: 1, isCore: true });
    setCell(buf, size, 5, 1, { factionId: 2, layers: 1, oldCoreFaction: 1, oldCoreTtl: 5 });
    setCell(buf, size, 5, 2, { factionId: 2, layers: 1, oldCoreFaction: 3, oldCoreTtl: 5 });
    const plan = planMultiSelectExecution(
      buf, size, [{ x: 5, y: 1 }, { x: 5, y: 2 }],
      baseParams({
        warFactionIds: new Set([2]),
        support: { allies: { 0: [4, 3], 2: [4, 3] }, invitations: [] },
        costConfig: {
          ...DEFAULT_COST_CONFIG, core_distance_threshold: 1, core_distance_step: 1, core_distance_rate: 1,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.map((e) => e.y)).toEqual(order);
    expect(plan.executable[0].supportOwner).toBe(supportOwner);
    expect(plan.executable[1].coreDistanceAddedAp).toBe(0);
  });

  it('先行手で自国の港の方が近くなったら、取得先と旧中核の優先度を両方更新する', () => {
    const size = 8;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    setCell(buf, size, 0, 5, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 1, 1, { factionId: 3, layers: 1, isCore: true });
    const restore = { factionId: 2, layers: 1, oldCoreFaction: 1, oldCoreTtl: 5 };
    setCell(buf, size, 3, 4, restore);
    setCell(buf, size, 5, 2, { ...restore, oldCoreFaction: 3 });
    setCell(buf, size, 5, 3, restore);
    const plan = planMultiSelectExecution(
      buf, size, [{ x: 3, y: 4 }, { x: 5, y: 2 }, { x: 5, y: 3 }],
      baseParams({
        warFactionIds: new Set([2]),
        support: { allies: { 0: [3], 2: [3] }, invitations: [] },
        costConfig: {
          ...DEFAULT_COST_CONFIG, core_distance_threshold: 1, core_distance_step: 1, core_distance_rate: 1,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.map((e) => e.y)).toEqual([4, 3, 2]);
    expect(plan.executable.every((e) => e.supportOwner === undefined)).toBe(true);
    expect(plan.executable[1].coreDistance).toBe(2);
  });

  it('同盟国の旧中核に自国が隣接したら、復活できる別の中核を先に取る', () => {
    const size = 6;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 4, 1, { factionId: 3, layers: 1, isCore: true });
    const restore = { factionId: 2, layers: 1, oldCoreFaction: 1, oldCoreTtl: 5 };
    setCell(buf, size, 2, 1, restore);
    setCell(buf, size, 3, 1, { ...restore, oldCoreFaction: 3 });
    setCell(buf, size, 1, 2, restore);
    const plan = planMultiSelectExecution(
      buf, size, [{ x: 2, y: 1 }, { x: 3, y: 1 }, { x: 1, y: 2 }],
      baseParams({
        warFactionIds: new Set([2]),
        support: { allies: { 0: [3], 2: [3] }, invitations: [] },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.map((e) => e.x)).toEqual([2, 1, 3]);
    expect(plan.executable[2].supportOwner).toBeUndefined();
    expect(plan.executable[2].expectedNewCoreCoords).toBeUndefined();
  });

  it('逆順で選択された連結空き地を隣接端から並び替え、飛び地化せず通常コストで計画する', () => {
    const size = 20;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 5, { factionId: 1, layers: 1 });

    // 自勢力 (2,5) から離れた方 (5,5) -> (4,5) -> (3,5) の逆順で選択
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 5, y: 5 },
        { x: 4, y: 5 },
        { x: 3, y: 5 },
      ],
      baseParams(),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable.map((e) => [e.x, e.y])).toEqual([
      [3, 5],
      [4, 5],
      [5, 5],
    ]);
    expect(plan.reorderedForAdjacency).toBe(true);
    expect(plan.enclaveCount).toBe(0);
    expect(plan.totalCostAp).toBe(3);
    expect(plan.insufficientAp).toBe(false);
    expect(plan.counts.claim).toBe(3);
  });

  it('8近傍の斜め隣接も通常コストとして連鎖展開する', () => {
    const size = 20;
    const buf = createLandBoard(size);
    setCell(buf, size, 5, 5, { factionId: 1, layers: 1 });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 7, y: 7 },
        { x: 6, y: 6 },
      ],
      baseParams(),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable.map((e) => [e.x, e.y])).toEqual([
      [6, 6],
      [7, 7],
    ]);
    expect(plan.enclaveCount).toBe(0);
    expect(plan.totalCostAp).toBe(2);
  });

  it('離れた飛び地2x2クラスターは最短1マスのみ飛び地判定・残り3マス通常判定にする', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 2, { factionId: 1, layers: 1, isCore: true });
    // 自勢力中核 (2,2) と飛び地 (12,12) を同じ海域で結ぶ
    for (let x = 2; x <= 11; x++) setCell(buf, size, x, 1, { land: false });
    for (let y = 1; y <= 12; y++) setCell(buf, size, 11, y, { land: false });

    // (12,12)-(13,13) の 2x2 を遠い順から選択（チェビシェフ距離では (12,12) のみ 10、他 3 マスは 11）
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 13, y: 13 },
        { x: 13, y: 12 },
        { x: 12, y: 13 },
        { x: 12, y: 12 },
      ],
      baseParams(),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable[0].x).toBe(12);
    expect(plan.executable[0].y).toBe(12);
    expect(plan.executable[0].isEnclave).toBe(true);
    expect(plan.executable[0].costAp).toBe(1);
    expect(plan.enclaveCount).toBe(1);
    expect(plan.executable.slice(1).every((item) => !item.isEnclave && item.costAp === 1)).toBe(true);
    expect(plan.totalCostAp).toBe(4);
  });

  it('複数の飛び地クラスター間では最寄りの橋頭堡から順に選択される', () => {
    const size = 40;
    const buf = createLandBoard(size);
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });
    for (let x = 0; x <= 20; x++) setCell(buf, size, x, 1, { land: false });

    // 飛び地A: (10,0), 飛び地B: (20,0)
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 20, y: 0 },
        { x: 10, y: 0 },
      ],
      baseParams({ costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: 0 } }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable.map((e) => e.x)).toEqual([10, 20]);
    expect(plan.enclaveCount).toBe(2);
    expect(plan.totalCostAp).toBe(2);
  });

  it('層数上限の未取得時は標準の100層まで重ね塗りを許可する', () => {
    const buf = createLandBoard(3);
    setCell(buf, 3, 0, 1, { factionId: 1, layers: 99 });
    setCell(buf, 3, 1, 1, { factionId: 1, layers: 100 });
    const plan = planMultiSelectExecution(
      buf, 3, [{ x: 0, y: 1 }, { x: 1, y: 1 }],
      baseParams({ maxLayers: undefined, availableAp: 1 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, 3, x, y, fid)
    );
    expect(plan.executable).toMatchObject([{ x: 0, kind: 'reinforce', costAp: 1 }]);
    expect(plan.skipped).toMatchObject([{ x: 1, reason: '最大100層に到達しています' }]);
  });

  it('自勢力重ね塗りと最大層数到達スキップを正しく判定する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, layers: 3 });
    setCell(buf, size, 2, 1, { factionId: 1, layers: 10 });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 1 },
        { x: 2, y: 1 },
      ],
      baseParams({ maxLayers: 10 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable).toHaveLength(1);
    expect(plan.executable[0].kind).toBe('reinforce');
    expect(plan.executable[0].costAp).toBe(1);
    expect(plan.counts.reinforce).toBe(1);
    expect(plan.skipped).toHaveLength(1);
    expect(plan.skipped[0].reason).toContain('最大10層');
  });

  it('敵領土奪取の通常/中核倍率・開戦権限有無・warTargets集計を正しく行う', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 2, { factionId: 1, layers: 1 });
    setCell(buf, size, 3, 2, { factionId: 2, layers: 2, isCore: false }); // 非戦争・通常2層 -> 2 AP
    setCell(buf, size, 4, 2, { factionId: 2, layers: 2, isCore: true }); // 非戦争・中核2層 -> 3 AP
    setCell(buf, size, 2, 3, { factionId: 3, layers: 3, isCore: false }); // 戦争中・通常3層 -> 3 AP

    const withPerm = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 3, y: 2 },
        { x: 4, y: 2 },
        { x: 2, y: 3 },
      ],
      baseParams({ warFactionIds: new Set([3]), canDeclareWar: true }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(withPerm.executable).toHaveLength(3);
    expect(withPerm.totalCostAp).toBe(8);
    expect(withPerm.counts.capture).toBe(3);
    expect(withPerm.warTargets).toEqual([{ factionId: 2, cellCount: 2, totalCostAp: 5 }]);

    const withoutPerm = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 3, y: 2 },
        { x: 2, y: 3 },
      ],
      baseParams({ warFactionIds: new Set([3]), canDeclareWar: false }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(withoutPerm.executable).toHaveLength(1);
    expect(withoutPerm.skipped).toHaveLength(1);
    expect(withoutPerm.skipped[0].reason).toContain('開戦権限がありません');
  });

  it('合計APが保有APを超える場合は insufficientAp=true を返す', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1 });

    const over = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 2, y: 1 },
        { x: 3, y: 1 },
        { x: 4, y: 1 },
      ],
      baseParams({ availableAp: 2 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(over.totalCostAp).toBe(3);
    expect(over.insufficientAp).toBe(true);

    const exact = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 2, y: 1 },
        { x: 3, y: 1 },
        { x: 4, y: 1 },
      ],
      baseParams({ availableAp: 3 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(exact.insufficientAp).toBe(false);
  });

  it('マス色変更モードで権限・海・他勢力・同色を除外しコスト0で計画する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1, colorId: 2 });
    setCell(buf, size, 2, 1, { factionId: 1, layers: 1, colorId: 5 }); // 同色
    setCell(buf, size, 3, 1, { factionId: 2, layers: 1, colorId: 2 }); // 他勢力
    setCell(buf, size, 4, 1, { land: false }); // 海

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 1 },
        { x: 2, y: 1 },
        { x: 3, y: 1 },
        { x: 4, y: 1 },
      ],
      baseParams({ mode: 1, selectedColorId: 5, availableAp: 0 }),
      () => -1
    );

    expect(plan.executable).toHaveLength(1);
    expect(plan.executable[0].x).toBe(1);
    expect(plan.executable[0].costAp).toBe(0);
    expect(plan.totalCostAp).toBe(0);
    expect(plan.insufficientAp).toBe(false);
    expect(plan.counts.recolor).toBe(1);
    expect(plan.skipped).toHaveLength(3);

    const noPerm = planMultiSelectExecution(
      buf,
      size,
      [{ x: 1, y: 1 }],
      baseParams({ mode: 1, canRecolor: false }),
      () => -1
    );
    expect(noPerm.executable).toHaveLength(0);
    expect(noPerm.skipped[0].reason).toContain('マス色変更権限がありません');
  });

  it('256色パレットの色ID (64〜255) でもマス色変更を計画でき、256以上は無効色として拒否する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1, colorId: 2 });
    setCell(buf, size, 2, 1, { factionId: 1, layers: 1, colorId: 200 });

    for (const cid of [64, 200, 255]) {
      const plan = planMultiSelectExecution(
        buf,
        size,
        [{ x: 1, y: 1 }],
        baseParams({ mode: 1, selectedColorId: cid, availableAp: 0 }),
        () => -1
      );
      expect(plan.executable).toHaveLength(1);
    }
    // 現在色と同じ 200 は同色としてスキップされ、colorId が 8bit で保持されていること
    const same = planMultiSelectExecution(
      buf,
      size,
      [{ x: 2, y: 1 }],
      baseParams({ mode: 1, selectedColorId: 200, availableAp: 0 }),
      () => -1
    );
    expect(same.executable).toHaveLength(0);

    const invalid = planMultiSelectExecution(
      buf,
      size,
      [{ x: 1, y: 1 }],
      baseParams({ mode: 1, selectedColorId: 256, availableAp: 0 }),
      () => -1
    );
    expect(invalid.executable).toHaveLength(0);
  });

  it('フェーズ外・未ログイン・未所属では全件スキップする', () => {
    const size = 10;
    const buf = createLandBoard(size);

    const prep = planMultiSelectExecution(
      buf,
      size,
      [{ x: 1, y: 1 }],
      baseParams({ phase: 'preparation' }),
      () => -1
    );
    expect(prep.executable).toHaveLength(0);
    expect(prep.skipped[0].reason).toContain('開催開始まで');

    const guest = planMultiSelectExecution(
      buf,
      size,
      [{ x: 1, y: 1 }],
      baseParams({ isLoggedIn: false, myFactionId: 0 }),
      () => -1
    );
    expect(guest.executable).toHaveLength(0);
    expect(guest.skipped[0].reason).toContain('ログインが必要');
  });

  it('resolveMultiSelectMaxCells が現在のAP上限を優先順位通りに解決し未取得時は既定値へフォールバックする', () => {
    expect(
      resolveMultiSelectMaxCells({ effective_max_ap: 250, ap_config: { max_ap: 200 } }, { max_ap: 150 })
    ).toBe(250);
    expect(resolveMultiSelectMaxCells({ ap_config: { max_ap: 500 } }, { max_ap: 150 })).toBe(500);
    expect(resolveMultiSelectMaxCells(undefined, { max_ap: 80 })).toBe(80);
    expect(resolveMultiSelectMaxCells({ effective_max_ap: 120.9 })).toBe(120);
    expect(
      resolveMultiSelectMaxCells({ effective_max_ap: 0, ap_config: { max_ap: -10 } }, { max_ap: NaN })
    ).toBe(MAX_MULTI_SELECT_CELLS);
    expect(resolveMultiSelectMaxCells({ effective_max_ap: 2000 })).toBe(512);
    expect(resolveMultiSelectMaxCells()).toBe(MAX_MULTI_SELECT_CELLS);
  });

  it('レート制御ディレイ・エラー分類ヘルパーが仕様通り動作する', () => {
    expect(MAX_MULTI_SELECT_CELLS).toBe(100);

    // デフォルト（20 req/sec, burst 20）: 序盤15ステップは31ms、以降は58ms
    expect(computeBatchStepDelayMs(0, 0)).toBe(31);
    expect(computeBatchStepDelayMs(0, 15)).toBe(58);
    expect(computeBatchStepDelayMs(1, 0)).toBe(31);
    expect(computeBatchStepDelayMs(1, 15)).toBe(58);
    // カスタムレート指定時の追従（10 req/sec, burst 8 / 8 req/sec, burst 8）
    expect(computeBatchStepDelayMs(0, 0, { paintMaxPerSec: 10, paintBurst: 8 })).toBe(60);
    expect(computeBatchStepDelayMs(0, 6, { paintMaxPerSec: 10, paintBurst: 8 })).toBe(115);
    expect(computeBatchStepDelayMs(1, 0, { recolorMaxPerSec: 8, recolorBurst: 8 })).toBe(60);
    expect(computeBatchStepDelayMs(1, 6, { recolorMaxPerSec: 8, recolorBurst: 8 })).toBe(144);
    // 高レート設定時でも序盤バースト間隔が通常間隔より遅くならない
    expect(computeBatchStepDelayMs(0, 0, { paintMaxPerSec: 100, paintBurst: 100 })).toBe(12);
    expect(computeBatchStepDelayMs(0, 75, { paintMaxPerSec: 100, paintBurst: 100 })).toBe(12);
    // burst=1 では序盤短縮なしで通常間隔を返す
    expect(computeBatchStepDelayMs(0, 0, { paintMaxPerSec: 10, paintBurst: 1 })).toBe(115);
    // 異常値（0・負数・NaN・Infinity）はデフォルト（20 req/sec, burst 20）へフォールバック
    expect(computeBatchStepDelayMs(0, 15, { paintMaxPerSec: 0, paintBurst: -1 })).toBe(58);
    expect(computeBatchStepDelayMs(0, 0, { paintMaxPerSec: Number.NaN, paintBurst: Infinity })).toBe(31);
    expect(estimateBatchDurationSec(1, 1)).toBe(0);
    expect(estimateBatchDurationSec(1, 6)).toBe(1); // 31*5 = 155ms -> 1s
    expect(estimateBatchDurationSec(1, 20)).toBe(1); // 31*15 + 58*4 = 697ms -> 1s
    expect(estimateBatchDurationSec(1, 20, { recolorMaxPerSec: 8, recolorBurst: 8 })).toBe(3); // 60*6 + 144*13 = 2232ms -> 3s

    expect(isRateLimitErrorMessage('リクエスト制限を超過しました')).toBe(true);
    expect(isRateLimitErrorMessage('色変更の操作が速すぎます')).toBe(true);
    expect(
      isRateLimitErrorMessage(
        '色変更が短時間に集中したため5分間レート制限を強化しています（操作が速すぎます）'
      )
    ).toBe(true);
    expect(
      isRateLimitErrorMessage(
        'サーバー全体で色変更が集中しているため一時的に制限しています'
      )
    ).toBe(true);
    expect(
      isStrictRecolorRateLimitMessage(
        '色変更が短時間に集中したため5分間レート制限を強化しています（操作が速すぎます）'
      )
    ).toBe(true);
    expect(isStrictRecolorRateLimitMessage('色変更の操作が速すぎます')).toBe(false);
    expect(
      isGlobalRecolorRateLimitMessage('サーバー全体で色変更が集中しているため一時的に制限しています')
    ).toBe(true);
    expect(isGlobalRecolorRateLimitMessage('色変更の操作が速すぎます')).toBe(false);

    // 厳格モード・全体混雑モード時のステップ間ディレイ
    expect(computeBatchStepDelayMs(1, 0, { strictRecolor: true })).toBe(1050);
    expect(computeBatchStepDelayMs(1, 6, { globalRecolorSlowdown: true })).toBe(550);
    expect(
      computeBatchStepDelayMs(1, 6, { strictRecolor: true, globalRecolorSlowdown: true })
    ).toBe(1050);
    expect(
      computeBatchStepDelayMs(0, 15, { strictRecolor: true, globalRecolorSlowdown: true })
    ).toBe(58);
    // 低レート設定時は混雑・厳格モードでも通常間隔より速めない
    expect(
      computeBatchStepDelayMs(1, 0, { globalRecolorSlowdown: true, recolorMaxPerSec: 1 })
    ).toBe(1150);
    expect(
      computeBatchStepDelayMs(1, 0, { strictRecolor: true, recolorMaxPerSec: 1 })
    ).toBe(1150);

    // リトライ待機時間（通常 / 厳格 / 全体上限混雑）
    expect(computeRateLimitBackoffMs(1, 1)).toBe(350);
    expect(computeRateLimitBackoffMs(1, 1, { strictRecolor: true })).toBe(1150);
    expect(
      computeRateLimitBackoffMs(1, 1, { globalCongested: true, jitterRand: 0 })
    ).toBe(550);
    expect(
      computeRateLimitBackoffMs(1, 1, { globalCongested: true, jitterRand: 0.99 })
    ).toBe(698);
    expect(
      computeRateLimitBackoffMs(1, 2, { globalCongested: true, jitterRand: 0 })
    ).toBe(1050);
    expect(
      computeRateLimitBackoffMs(0, 2, { strictRecolor: true, globalCongested: true })
    ).toBe(350);
    expect(isApShortageErrorMessage('APが不足しています')).toBe(true);
    expect(isFatalBatchErrorMessage('対象勢力が変わりました。再確認してください')).toBe(true);
    expect(isFatalBatchErrorMessage('所属勢力が変わりました。状態を確認してやり直してください')).toBe(true);
    expect(isFatalBatchErrorMessage('開戦確認にはページを再読み込みしてください')).toBe(true);
    expect(isFatalBatchErrorMessage('準備フェーズ中はドットを塗れません')).toBe(true);
    expect(isFatalBatchErrorMessage('所属勢力でマス色変更権限がありません')).toBe(true);
    expect(isFatalBatchErrorMessage('ユーザー情報が見つかりません')).toBe(true);
    expect(isFatalBatchErrorMessage('最大10層に到達しています')).toBe(false);
  });

  it('非戦争勢力マス経由の内陸空き地は withoutWar で海上補給がなく除外される', () => {
    const size = 20;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 5, { factionId: 1, layers: 1 });
    setCell(buf, size, 3, 5, { factionId: 2, layers: 1 }); // 非戦争勢力 (1 AP)

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 3, y: 5 },
        { x: 4, y: 5 },
      ],
      baseParams({ canDeclareWar: true, availableAp: 2 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.warTargets).toHaveLength(1);
    expect(plan.enclaveCount).toBe(0);
    expect(plan.totalCostAp).toBe(2);
    expect(plan.insufficientAp).toBe(false);

    expect(plan.withoutWar).toBeDefined();
    expect(plan.withoutWar?.executable).toHaveLength(0);
    expect(plan.withoutWar?.blockedCount).toBe(1);
    expect(plan.withoutWar?.totalCostAp).toBe(0);
  });

  it('飛び地クラスタに空き地と高コスト敵中核が混在する場合は低コスト側を橋頭堡に選ぶ', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 2, { factionId: 1, layers: 1, isCore: true });
    for (let x = 2; x <= 13; x++) setCell(buf, size, x, 1, { land: false });
    setCell(buf, size, 12, 2, { factionId: 2, layers: 5, isCore: true }); // baseCost=8
    // (13,2) は空き地: 1 AP。その後 (12,2) は隣接8 AP -> 合計9 AP

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 12, y: 2 },
        { x: 13, y: 2 },
      ],
      baseParams({ warFactionIds: new Set([2]) }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable.map((e) => [e.x, e.y])).toEqual([
      [13, 2],
      [12, 2],
    ]);
    expect(plan.executable[0].isEnclave).toBe(true);
    expect(plan.executable[1].isEnclave).toBe(false);
    expect(plan.totalCostAp).toBe(9);
  });

  it('clampRectToBoard と矩形追加・解除ヘルパーが盤面外非交差と大矩形上限を正しく処理する', () => {
    expect(clampRectToBoard(-5, -5, -1, 10, 100)).toBeNull();
    expect(clampRectToBoard(100, 0, 110, 5, 100)).toBeNull();
    expect(clampRectToBoard(-2, 3, 2, 120, 100)).toEqual({
      minX: 0,
      minY: 3,
      maxX: 2,
      maxY: 99,
    });

    // 盤面外のみの矩形では追加なし
    const existing = new Map<number, MultiSelectCell>();
    expect(collectRectAddCells(-3, -3, -1, -1, 1000, existing)).toEqual({
      cells: [],
      hitLimit: false,
    });

    // 1000x1000 の巨大矩形でも上限到達で即時打ち切り
    existing.set(cellKey(0, 0, 1000), { x: 0, y: 0 });
    const huge = collectRectAddCells(0, 0, 999, 999, 1000, existing);
    expect(huge.hitLimit).toBe(true);
    expect(huge.cells).toHaveLength(MAX_MULTI_SELECT_CELLS - 1);
    expect(huge.cells[0]).toEqual({ x: 1, y: 0 });

    // 上限到達済みでも、既選択セルしか含まれない矩形なら hitLimit=false
    const fullMap = new Map<number, MultiSelectCell>();
    for (let x = 0; x < MAX_MULTI_SELECT_CELLS; x++) {
      fullMap.set(cellKey(x, 0, 1000), { x, y: 0 });
    }
    expect(collectRectAddCells(0, 0, 5, 0, 1000, fullMap)).toEqual({
      cells: [],
      hitLimit: false,
    });
    expect(collectRectAddCells(0, 0, 5, 1, 1000, fullMap)).toEqual({
      cells: [],
      hitLimit: true,
    });

    // 選択済みセルのみを O(選択件数) で矩形解除
    const removed = collectRectRemoveCells(2, 0, 10, 0, 1000, fullMap);
    expect(removed).toHaveLength(9);
    expect(removed[0]).toEqual({ x: 2, y: 0 });
    expect(removed[8]).toEqual({ x: 10, y: 0 });
    expect(collectRectRemoveCells(-5, -5, -1, -1, 1000, fullMap)).toEqual([]);
  });

  it('塗るモードでマス個別 colorId を隣接リオーダーを通して保持し、非戦争時の内陸空き地は除外される', () => {
    const size = 20;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 5, { factionId: 1, layers: 1 });
    setCell(buf, size, 3, 5, { factionId: 2, layers: 1 }); // 非戦争勢力

    // 逆順に (5,5)色21, (4,5)勢力色(null), (3,5)色42 を選択
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 5, y: 5, colorId: 21 },
        { x: 4, y: 5, colorId: null },
        { x: 3, y: 5, colorId: 42 },
      ],
      baseParams({ canDeclareWar: true, canRecolor: true, availableAp: 10 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable.map((e) => [e.x, e.y, e.colorId])).toEqual([
      [3, 5, 42],
      [4, 5, null],
      [5, 5, 21],
    ]);
    expect(plan.withoutWar?.executable).toEqual([]);
    expect(plan.withoutWar?.blockedCount).toBe(2);
  });

  it('canRecolor=false 時はカスタム色指定マスのみ除外し、勢力色マスは実行可能にする', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 2, { factionId: 1, layers: 1 });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 3, y: 2, colorId: null },
        { x: 4, y: 2, colorId: 15 },
      ],
      baseParams({ canRecolor: false }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable).toHaveLength(1);
    expect(plan.executable[0]).toMatchObject({ x: 3, y: 2, colorId: null });
    expect(plan.skipped).toHaveLength(1);
    expect(plan.skipped[0]).toMatchObject({ x: 4, y: 2 });
    expect(plan.skipped[0].reason).toContain('マス色変更権限がありません');
  });

  it('collectRectUpsertCells が未選択追加と既選択異色上書き・上限到達時上書きを正しく処理する', () => {
    const existing = new Map<number, MultiSelectCell>();
    existing.set(cellKey(0, 0, 100), { x: 0, y: 0, colorId: 5 });
    existing.set(cellKey(1, 0, 100), { x: 1, y: 0, colorId: 12 });

    // (0,0)〜(2,0) へ色12を適用: (0,0)は上書き、(1,0)は同色のためスキップ、(2,0)は新規追加
    const res1 = collectRectUpsertCells(0, 0, 2, 0, 100, existing, 12, 10);
    expect(res1.addedCount).toBe(1);
    expect(res1.updatedCount).toBe(1);
    expect(res1.hitLimit).toBe(false);
    expect(res1.upsertCells).toEqual([
      { x: 2, y: 0, colorId: 12 },
      { x: 0, y: 0, colorId: 12 },
    ]);

    // 上限到達済みでも既選択異色セルの色上書きは行われ、未選択が含まれる場合は hitLimit=true
    const fullMap = new Map<number, MultiSelectCell>();
    for (let x = 0; x < MAX_MULTI_SELECT_CELLS; x++) {
      fullMap.set(cellKey(x, 0, 1000), { x, y: 0, colorId: x === 0 ? 1 : 9 });
    }
    const resFull = collectRectUpsertCells(0, 0, 2, 1, 1000, fullMap, 9, MAX_MULTI_SELECT_CELLS);
    expect(resFull.addedCount).toBe(0);
    expect(resFull.updatedCount).toBe(1);
    expect(resFull.hitLimit).toBe(true);
    expect(resFull.upsertCells).toEqual([{ x: 0, y: 0, colorId: 9 }]);
  });

  it('evaluateLiveBatchStep が実行直前の状態変化（奪回後の飛び地・自勢力化・コスト急増・未承認開戦）を安全にスキップする', () => {
    const baseItem: MultiSelectPlannedItem = {
      x: 4,
      y: 5,
      key: cellKey(4, 5, 20),
      kind: 'claim',
      colorId: null,
      costAp: 1,
      baseCostAp: 1,
      isEnclave: false,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
      targetFactionId: 0,
      needsWarConfirm: false,
      order: 1,
    };

    const baseOpts = {
      mode: 0 as const,
      recolorTargetColorId: 5,
      myFactionId: 1,
      maxLayers: 10,
      costConfig: DEFAULT_COST_CONFIG,
      warFactionIds: new Set<number>([2]),
      approvedWarFactionIds: new Set<number>(),
      hasPendingBatchAdjacent: false,
    };

    // 1. 先行マスが奪い返されて隣接を失った場合は飛び地誤実行せずスキップ
    expect(
      evaluateLiveBatchStep(
        baseItem,
        { terrain: 1, colorId: 0, layers: 0, isCore: false, factionId: 0, adjacent: false },
        baseOpts
      )
    ).toMatchObject({ action: 'skip' });

    // 2. 計画時は空き地だったが既に自勢力化していた場合は意図しない重ね塗りを防いで選択解除
    expect(
      evaluateLiveBatchStep(
        baseItem,
        { terrain: 1, colorId: 5, layers: 1, isCore: false, factionId: 1, adjacent: true },
        baseOpts
      )
    ).toMatchObject({ action: 'skip', removeSelection: true });

    // 3. 計画時は空き地(1 AP)だったが敵の高層/中核マスへ変化した場合はコスト急増のためスキップ
    expect(
      evaluateLiveBatchStep(
        baseItem,
        { terrain: 1, colorId: 8, layers: 3, isCore: true, factionId: 2, adjacent: true },
        baseOpts
      )
    ).toMatchObject({ action: 'skip' });

    // 4. 計画時は空き地(1 AP)だったが未承認の非戦争勢力(3)に塗られた場合はスキップ
    expect(
      evaluateLiveBatchStep(
        baseItem,
        { terrain: 1, colorId: 12, layers: 1, isCore: false, factionId: 3, adjacent: true },
        baseOpts
      )
    ).toMatchObject({ action: 'skip' });

    // 5. 重ね塗り計画が敵に奪われていた場合はスキップ
    expect(
      evaluateLiveBatchStep(
        { ...baseItem, kind: 'reinforce', targetFactionId: 1 },
        { terrain: 1, colorId: 8, layers: 1, isCore: false, factionId: 2, adjacent: true },
        baseOpts
      )
    ).toMatchObject({ action: 'skip' });

    // 6. 正常な隣接空き地は送信を許可
    expect(
      evaluateLiveBatchStep(
        baseItem,
        { terrain: 1, colorId: 0, layers: 0, isCore: false, factionId: 0, adjacent: true },
        baseOpts
      )
    ).toEqual({ action: 'send', confirmWar: false, expectedCostAp: 1 });

    // 7. 承認済み非戦争勢力の1層通常マスへの奪取（コスト増加なし）は confirmWar=true で送信許可
    expect(
      evaluateLiveBatchStep(
        { ...baseItem, kind: 'capture', targetFactionId: 3, needsWarConfirm: true },
        { terrain: 1, colorId: 12, layers: 1, isCore: false, factionId: 3, adjacent: true },
        { ...baseOpts, approvedWarFactionIds: new Set([3]) }
      )
    ).toEqual({ action: 'send', confirmWar: true, warTargetFactionId: 3, expectedCostAp: 1 });

    // 計画後に別の承認済み勢力へ変わった場合は実行時の所属を記録する
    expect(
      evaluateLiveBatchStep(
        { ...baseItem, kind: 'capture', targetFactionId: 3, needsWarConfirm: true },
        { terrain: 1, colorId: 12, layers: 1, isCore: false, factionId: 4, adjacent: true },
        { ...baseOpts, approvedWarFactionIds: new Set([3, 4]) }
      )
    ).toEqual({ action: 'send', confirmWar: true, warTargetFactionId: 4, expectedCostAp: 1 });

    // 8. 中核喪失等で最寄り中核距離が伸びて実コストが計画より増えた場合はスキップ
    expect(
      evaluateLiveBatchStep(
        baseItem,
        {
          terrain: 1,
          colorId: 0,
          layers: 0,
          isCore: false,
          factionId: 0,
          adjacent: true,
          nearestCoreDist: 25,
        },
        baseOpts
      )
    ).toMatchObject({ action: 'skip' });

    // 9. 実行中にコスト設定の遠征ペナルティが厳しくなりコストが増えた場合はスキップ
    expect(
      evaluateLiveBatchStep(
        { ...baseItem, coreDistance: 20, coreDistanceAddedAp: 1, costAp: 2 },
        {
          terrain: 1,
          colorId: 0,
          layers: 0,
          isCore: false,
          factionId: 0,
          adjacent: true,
          nearestCoreDist: 20,
        },
        {
          ...baseOpts,
          costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: 2 },
        }
      )
    ).toMatchObject({ action: 'skip' });

    // 10. 中核距離が短縮されてコストが下がった場合は送信し、新しい expectedCostAp を返す
    expect(
      evaluateLiveBatchStep(
        { ...baseItem, coreDistance: 45, coreDistanceAddedAp: 3, costAp: 4 },
        {
          terrain: 1,
          colorId: 0,
          layers: 0,
          isCore: false,
          factionId: 0,
          adjacent: true,
          nearestCoreDist: 10,
        },
        baseOpts
      )
    ).toEqual({ action: 'send', confirmWar: false, expectedCostAp: 1 });
  });

  it('scanNearestCoreChebyshevDistWithCutoff が小矩形ヒット・全盤面フォールバック・中核なしを正しく判定する', () => {
    const size = 40;
    const buf = createLandBoard(size);
    expect(scanNearestCoreChebyshevDistWithCutoff(buf, size, 10, 10, 1, 5)).toBe(-1);

    setCell(buf, size, 30, 30, { factionId: 1, layers: 1, isCore: true });
    // cutoff=5 では小矩形内に中核がないため全盤面走査へフォールバックし、距離 20 を返す
    expect(scanNearestCoreChebyshevDistWithCutoff(buf, size, 10, 10, 1, 5)).toBe(20);
    // cutoff=5 で (27, 27) から探索すると小矩形内ヒットで距離 3 を返す
    expect(scanNearestCoreChebyshevDistWithCutoff(buf, size, 27, 27, 1, 5)).toBe(3);
  });

  it('中核距離超過時の遠征ペナルティ・飛び地適用・重ね塗り対象外を正しく見積もる', () => {
    const size = 80;
    const buf = createLandBoard(size);
    // (10, 10) を中核、(11..=54, 10) を非中核自勢力領土とする
    setCell(buf, size, 10, 10, { factionId: 1, layers: 1, isCore: true });
    for (let x = 10; x <= 75; x++) {
      setCell(buf, size, x, 9, { land: false });
    }
    for (let x = 11; x <= 54; x++) {
      setCell(buf, size, x, 10, { factionId: 1, layers: 1, isCore: false });
    }

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 25, y: 11 }, // 隣接・中核距離 15 (閾値内 -> 1 AP, extra 0)
        { x: 35, y: 11 }, // 隣接・中核距離 25 (超過 10 -> ceil(10/10)=1ステップ -> +1 AP -> 2 AP)
        { x: 55, y: 10 }, // 隣接・中核距離 45 (超過 30 -> ceil(30/10)=3ステップ -> +3 AP -> 4 AP)
        { x: 54, y: 10 }, // 遠方の重ね塗り -> 対象外 (1 AP)
        { x: 75, y: 10 }, // 飛び地 (中核距離 65, 超過 50 -> ceil(50/10)=5ステップ -> +5 AP -> 6 AP)
      ],
      baseParams({ initialCoreRemaining: 0 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable.map((e) => e.costAp)).toEqual([1, 2, 4, 1, 6]);
    expect(plan.executable[0].coreDistanceAddedAp).toBe(0);
    expect(plan.executable[1].coreDistance).toBe(25);
    expect(plan.executable[1].coreDistanceAddedAp).toBe(1);
    expect(plan.executable[2].coreDistance).toBe(45);
    expect(plan.executable[2].coreDistanceAddedAp).toBe(3);
    expect(plan.executable[3].coreDistanceAddedAp).toBe(0);
    expect(plan.executable[4].isEnclave).toBe(true);
    expect(plan.executable[4].coreDistance).toBe(65);
    expect(plan.coreDistancePenaltyCount).toBe(3);
    expect(plan.totalCostAp).toBe(14);
  });

  it('初期中核枠が残っている場合は仮想中核の進行を反映して実コストを見積もる', () => {
    const size = 60;
    const buf = createLandBoard(size);
    setCell(buf, size, 5, 5, { factionId: 1, layers: 1, isCore: true });

    // (6,5)..(30,5) の 25 マスを直線で選択（中核 (5,5) から最大距離 25）
    const line: MultiSelectCell[] = [];
    for (let x = 6; x <= 30; x++) {
      line.push({ x, y: 5 });
    }

    // 1. 初期中核枠が十分 (30) あれば全マス即中核化され、最後まで距離1・追加コスト 0（全25 AP）
    const fullQuotaPlan = planMultiSelectExecution(
      buf,
      size,
      line,
      baseParams({ initialCoreRemaining: 30 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(fullQuotaPlan.coreDistancePenaltyCount).toBe(0);
    expect(fullQuotaPlan.totalCostAp).toBe(25);

    // 2. 初期中核枠が 2 マスしか残っていない場合: (6,5) と (7,5) だけ中核化し、最後の有効中核は (7,5)
    //    (7,5) から距離 15 以内は (22,5) まで、(23,5)〜(32,5) の距離 16〜25 は 1ステップ超過 (+1 AP -> 2 AP)
    const lineExtended: MultiSelectCell[] = [...line, { x: 31, y: 5 }, { x: 32, y: 5 }];
    const partialQuotaPlan = planMultiSelectExecution(
      buf,
      size,
      lineExtended,
      baseParams({ initialCoreRemaining: 2 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    // (32,5) のチェビシェフ距離は最後の中核 (7,5) から 25 マス -> 2 AP (+1 AP)
    const lastItem = partialQuotaPlan.executable[partialQuotaPlan.executable.length - 1];
    expect(lastItem.x).toBe(32);
    expect(lastItem.coreDistance).toBe(25);
    expect(lastItem.costAp).toBe(2);
    expect(lastItem.coreDistanceAddedAp).toBe(1);
    const dist24Item = partialQuotaPlan.executable[partialQuotaPlan.executable.length - 2];
    expect(dist24Item.coreDistance).toBe(24);
    expect(dist24Item.costAp).toBe(2);
    expect(dist24Item.coreDistanceAddedAp).toBe(1);
    expect(partialQuotaPlan.coreDistancePenaltyCount).toBe(10); // 距離 16〜25 の 10 マス

    // 3. 既存非中核マスのみに隣接する空き地や飛び地と連結した既存飛び地マスは仮想中核化されない
    const buf2 = createLandBoard(size);
    setCell(buf2, size, 5, 5, { factionId: 1, layers: 1, isCore: true });
    setCell(buf2, size, 6, 5, { factionId: 1, layers: 1, isCore: false });
    setCell(buf2, size, 9, 5, { factionId: 1, layers: 1, isCore: false });
    setCell(buf2, size, 10, 5, { factionId: 1, layers: 1, isCore: false });
    const bridgeCells: MultiSelectCell[] = [
      { x: 7, y: 5 },
      { x: 8, y: 5 },
    ];
    for (let x = 11; x <= 35; x++) {
      bridgeCells.push({ x, y: 5 });
    }
    const bridgedPlan = planMultiSelectExecution(
      buf2,
      size,
      bridgeCells,
      baseParams({ initialCoreRemaining: 5 }),
      (x, y, fid) => naiveNearestOwnedDist(buf2, size, x, y, fid)
    );
    // (7,5) 以降はすべて非中核(6,5)側からの延長であり中核(5,5)に隣接しないため、仮想中核化は起きない
    // よって (35,5) は中核 (5,5) から距離 30（ceil((30-15)/10)=2ステップ -> 1 + 2 = 3 AP）
    const farStep = bridgedPlan.executable[bridgedPlan.executable.length - 1];
    expect(farStep.x).toBe(35);
    expect(farStep.coreDistance).toBe(30);
    expect(farStep.costAp).toBe(3);
  });

  it('適用開始閾値10・ステップ5・コスト増加数1のとき距離11の空き地は2APになる', () => {
    const size = 40;
    const buf = createLandBoard(size);
    setCell(buf, size, 10, 10, { factionId: 1, layers: 1, isCore: true });
    for (let x = 11; x <= 25; x++) {
      setCell(buf, size, x, 10, { factionId: 1, layers: 1, isCore: false });
    }
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 20, y: 11 }, // 距離 10（閾値内 -> 1 AP）
        { x: 21, y: 11 }, // 距離 11（超過 1 -> ceil(1/5)=1 -> 2 AP）
        { x: 25, y: 11 }, // 距離 15（超過 5 -> ceil(5/5)=1 -> 2 AP）
        { x: 26, y: 10 }, // 距離 16（超過 6 -> ceil(6/5)=2 -> 3 AP）
      ],
      baseParams({
        initialCoreRemaining: 0,
        costConfig: {
          ...DEFAULT_COST_CONFIG,
          claim_cost: 1,
          core_distance_threshold: 10,
          core_distance_step: 5,
          core_distance_rate: 1,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.map((e) => e.costAp)).toEqual([1, 2, 2, 3]);
  });

  it('敵通常マス奪取は初期中核枠が残っていても仮想中核化されず、中核隣接空き地のみ仮想中核化される', () => {
    const size = 50;
    const buf2 = createLandBoard(size);
    // (5,5)=自中核, (6,5)=敵通常マス
    setCell(buf2, size, 5, 5, { factionId: 1, layers: 1, isCore: true });
    setCell(buf2, size, 6, 5, { factionId: 2, layers: 1, isCore: false });
    for (let x = 5; x <= 35; x++) setCell(buf2, size, x, 4, { land: false });
    for (let y = 4; y <= 7; y++) setCell(buf2, size, 4, y, { land: false });
    for (let x = 4; x <= 35; x++) setCell(buf2, size, x, 7, { land: false });
    const selected: MultiSelectCell[] = [
      { x: 6, y: 5 },
      { x: 7, y: 5 },
      { x: 35, y: 5 },
      { x: 5, y: 6 },
      { x: 35, y: 6 },
    ];
    const plan = planMultiSelectExecution(
      buf2,
      size,
      selected,
      baseParams({ initialCoreRemaining: 10 }),
      (x, y, fid) => naiveNearestOwnedDist(buf2, size, x, y, fid)
    );
    // (6,5) 敵通常奪取と (7,5) 非中核隣空き地は仮想中核化しないため、(35,5) は (5,5) 基準で距離 30
    const step35_5 = plan.executable.find((e) => e.x === 35 && e.y === 5)!;
    expect(step35_5.coreDistance).toBe(30);
    // (5,6) は中核 (5,5) 隣接空き地なので仮想中核化し、(35,6) は (5,6) 基準でも距離 30、
    // さらに (6,6) を中核(5,6)隣接で踏むようなケースでは距離が縮むことを確認
    const plan2 = planMultiSelectExecution(
      buf2,
      size,
      [
        { x: 6, y: 6 },
        { x: 7, y: 6 },
        { x: 35, y: 6 },
      ],
      baseParams({ initialCoreRemaining: 10 }),
      (x, y, fid) => naiveNearestOwnedDist(buf2, size, x, y, fid)
    );
    // (6,6) は (5,5) と斜め隣接なので仮想中核化 -> (7,6) も (6,6) と隣接なので仮想中核化 -> (35,6) は (7,6) から距離 28
    const step35_6 = plan2.executable.find((e) => e.x === 35 && e.y === 6)!;
    expect(step35_6.coreDistance).toBe(28);
  });

  it('橋渡し空き地で飛び地と連結すると既存非中核マスも残枠内で仮想中核へ連結昇格する', () => {
    const size = 60;
    const buf = createLandBoard(size);
    // (5,5)=自中核, (7,5),(8,5),(9,5)=既存の飛び地非中核マス
    setCell(buf, size, 5, 5, { factionId: 1, layers: 1, isCore: true });
    for (let x = 5; x <= 35; x++) setCell(buf, size, x, 4, { land: false });
    setCell(buf, size, 7, 5, { factionId: 1, layers: 1, isCore: false });
    setCell(buf, size, 8, 5, { factionId: 1, layers: 1, isCore: false });
    setCell(buf, size, 9, 5, { factionId: 1, layers: 1, isCore: false });

    // (6,5) で橋渡しし、その後 (10,5) と遠方 (35,5) を塗る
    // 初期中核残枠 3: (6,5)[橋渡し] + (7,5),(8,5)[連結昇格] で枠を使い切り、(9,5) は非中核のまま
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 6, y: 5 },
        { x: 10, y: 5 },
        { x: 35, y: 5 },
      ],
      baseParams({ initialCoreRemaining: 3 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const bridgeStep = plan.executable.find((e) => e.x === 6 && e.y === 5)!;
    expect(bridgeStep.expectedNewCoreCoords).toEqual([
      { x: 6, y: 5 },
      { x: 7, y: 5 },
      { x: 8, y: 5 },
    ]);
    // 最も近い中核は連結昇格した (8,5) のため、(35,5) の中核距離は 27
    const farStep = plan.executable.find((e) => e.x === 35 && e.y === 5)!;
    expect(farStep.coreDistance).toBe(27);
  });

  it('既存中核を通過してその先の占領地にだけ残枠を使い、後続の遠征コストに反映する', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 5, 5, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 7, 5, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 8, 5, { factionId: 1, layers: 1 });
    for (let x = 5; x <= 23; x++) setCell(buf, size, x, 4, { land: false });
    const plan = planMultiSelectExecution(
      buf,
      size,
      [{ x: 6, y: 5 }, { x: 23, y: 5 }],
      baseParams({ initialCoreRemaining: 2 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable[0].expectedNewCoreCoords).toEqual([{ x: 6, y: 5 }, { x: 8, y: 5 }]);
    expect(plan.executable[1].coreDistanceAddedAp).toBe(0);
  });

  it('core_distance_rate が 0 以下のときは findNearestCoreDist を呼び出さない', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 5, 5, { factionId: 1, layers: 1, isCore: true });
    let coreScanCount = 0;
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 6, y: 5 },
        { x: 20, y: 5 },
      ],
      baseParams({
        initialCoreRemaining: 0,
        costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: 0 },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid),
      () => {
        coreScanCount += 1;
        return 20;
      }
    );
    expect(coreScanCount).toBe(0);
    expect(plan.coreDistancePenaltyCount).toBe(0);
    expect(plan.executable.every((e) => e.coreDistance === 0 && e.coreDistanceAddedAp === 0)).toBe(true);
  });

  it('非隣接の他勢力マスのみを選択した場合は実行対象から除外し、隣接する空き地があれば連鎖奪取できる', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 2, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 12, 2, { factionId: 2, layers: 2, isCore: false });

    // 1. 非隣接の他勢力マス (12,2) のみ → skipped に入る
    const enemyOnlyPlan = planMultiSelectExecution(
      buf,
      size,
      [{ x: 12, y: 2 }],
      baseParams({ warFactionIds: new Set([2]) }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(enemyOnlyPlan.executable).toHaveLength(0);
    expect(enemyOnlyPlan.skipped).toHaveLength(1);
    expect(enemyOnlyPlan.skipped[0].reason).toBe(ENEMY_REQUIRES_ADJACENCY_REASON);

    // 2. 自勢力中核港と同一海域で繋がる隣接空き地 (13,2) も一緒に選択すれば、(13,2) を橋頭堡として先に塗り、(12,2) を連鎖奪取できる
    //    ((12,2) 自体は海に面さないため非隣接の敵マス単独では奪取不可のまま)
    for (let x = 2; x <= 11; x++) setCell(buf, size, x, 1, { land: false });
    for (let x = 11; x <= 13; x++) setCell(buf, size, x, 0, { land: false });
    setCell(buf, size, 13, 1, { land: false });
    const bridgedPlan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 12, y: 2 },
        { x: 13, y: 2 },
      ],
      baseParams({ warFactionIds: new Set([2]) }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(bridgedPlan.skipped).toHaveLength(0);
    expect(bridgedPlan.executable.map((e) => [e.x, e.y])).toEqual([
      [13, 2],
      [12, 2],
    ]);
    expect(bridgedPlan.executable[0].isEnclave).toBe(true);
    expect(bridgedPlan.executable[1].isEnclave).toBe(false);
  });

  it('非戦争勢力マス経由の戦争中敵マスは withoutWar で隣接不可となり blockedCount が増える', () => {
    const size = 20;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 5, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 3, 5, { factionId: 2, layers: 1 }); // 非戦争勢力
    setCell(buf, size, 4, 5, { factionId: 3, layers: 1 }); // 戦争中勢力

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 3, y: 5 },
        { x: 4, y: 5 },
      ],
      baseParams({ warFactionIds: new Set([3]), canDeclareWar: true }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.skipped).toHaveLength(0);
    expect(plan.executable).toHaveLength(2);
    expect(plan.withoutWar).toBeDefined();
    expect(plan.withoutWar?.executable).toHaveLength(0);
    expect(plan.withoutWar?.blockedCount).toBe(1);
  });

  it('新規開戦先・保護中だが自動参戦する防衛同盟・独立空き地を同時選択すると、非開戦案は空き地だけ実行可能でブロックされない', () => {
    const size = 20;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 5, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 3, 5, { factionId: 2, layers: 1 }); // 新規開戦先
    setCell(buf, size, 4, 5, { factionId: 3, layers: 1 }); // 保護中だが2と防衛同盟で自動参戦
    // (2,4) は (2,5) に隣接する独立した空き地
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 2, y: 4 },
        { x: 3, y: 5 },
        { x: 4, y: 5 },
      ],
      baseParams({
        availableAp: 2, // 全実行には足りないが非開戦案（空き地1AP）には足りる
        canDeclareWar: true,
        warFactionIds: new Set(),
        protectedFactionTicks: new Map([[3, 10]]),
        allianceGroups: [[2, 3]],
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.skipped).toHaveLength(0);
    expect(plan.executable).toHaveLength(3);
    expect(plan.insufficientAp).toBe(true);
    expect(plan.withoutWar).toBeDefined();
    expect(plan.withoutWar?.executable.map((e) => [e.x, e.y])).toEqual([[2, 4]]);
    expect(plan.withoutWar?.blockedCount).toBe(0);
    expect(plan.withoutWar?.insufficientAp).toBe(false);
  });

  it('evaluateLiveBatchStep は計画時に空き地飛び地だったマスが他勢力マスへ変化して非隣接になった場合スキップする', () => {
    const enclaveClaimItem: MultiSelectPlannedItem = {
      x: 12,
      y: 2,
      key: cellKey(12, 2, 20),
      kind: 'claim',
      colorId: null,
      costAp: 3,
      baseCostAp: 1,
      isEnclave: true,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
      targetFactionId: 0,
      needsWarConfirm: false,
      order: 1,
    };

    expect(
      evaluateLiveBatchStep(
        enclaveClaimItem,
        {
          terrain: 1,
          colorId: 8,
          layers: 1,
          isCore: false,
          factionId: 2,
          adjacent: false,
        },
        {
          mode: 0,
          recolorTargetColorId: 5,
          myFactionId: 1,
          maxLayers: 10,
          costConfig: DEFAULT_COST_CONFIG,
          warFactionIds: new Set<number>([2]),
          approvedWarFactionIds: new Set<number>(),
          hasPendingBatchAdjacent: false,
        }
      )
    ).toMatchObject({ action: 'skip' });
  });

  it('停戦期間中の勢力マスは開戦権限があっても planMultiSelect と evaluateLiveBatchStep の双方でスキップされる', () => {
    const size = 6;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, colorId: 1, layers: 1, isCore: true });
    setCell(buf, size, 2, 1, { factionId: 2, colorId: 2, layers: 1, isCore: false });
    const truceMap = new Map<number, number>([[2, 7]]);
    const plan = planMultiSelectExecution(
      buf,
      size,
      [{ x: 2, y: 1 }],
      baseParams({
        canDeclareWar: true,
        truceFactionTicks: truceMap,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable).toHaveLength(0);
    expect(plan.warTargets).toHaveLength(0);
    expect(plan.skipped).toHaveLength(1);
    expect(plan.skipped[0].reason).toContain('停戦期間中');
    expect(plan.skipped[0].reason).toContain('7 Tick');

    const stepRes = evaluateLiveBatchStep(
      {
        x: 2,
        y: 1,
        key: 1 * size + 2,
        kind: 'capture',
        colorId: null,
        costAp: 1,
        baseCostAp: 1,
        isEnclave: false,
        coreDistance: 0,
        coreDistanceAddedAp: 0,
        targetFactionId: 2,
        needsWarConfirm: true,
        order: 1,
      },
      {
        terrain: 1,
        colorId: 2,
        layers: 1,
        isCore: false,
        factionId: 2,
        adjacent: true,
      },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set<number>(),
        truceFactionTicks: truceMap,
        approvedWarFactionIds: new Set<number>([2]),
        hasPendingBatchAdjacent: false,
      }
    );
    expect(stepRes).toEqual({ action: 'skip', reason: '停戦期間中（残り 7 Tick）' });
  });

  it('設立後保護期間中の勢力マスは開戦権限があっても planMultiSelect と evaluateLiveBatchStep の双方でスキップされる', () => {
    const size = 6;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, colorId: 1, layers: 1, isCore: true });
    setCell(buf, size, 2, 1, { factionId: 2, colorId: 2, layers: 1, isCore: false });
    const protectedMap = new Map<number, number>([[2, 4]]);
    const plan = planMultiSelectExecution(
      buf,
      size,
      [{ x: 2, y: 1 }],
      baseParams({
        canDeclareWar: true,
        protectedFactionTicks: protectedMap,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable).toHaveLength(0);
    expect(plan.warTargets).toHaveLength(0);
    expect(plan.skipped).toHaveLength(1);
    expect(plan.skipped[0].reason).toContain('設立後保護期間中');
    expect(plan.skipped[0].reason).toContain('4 Tick');

    const stepRes = evaluateLiveBatchStep(
      {
        x: 2,
        y: 1,
        key: 1 * size + 2,
        kind: 'capture',
        colorId: null,
        costAp: 1,
        baseCostAp: 1,
        isEnclave: false,
        coreDistance: 0,
        coreDistanceAddedAp: 0,
        targetFactionId: 2,
        needsWarConfirm: true,
        order: 1,
      },
      {
        terrain: 1,
        colorId: 2,
        layers: 1,
        isCore: false,
        factionId: 2,
        adjacent: true,
      },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set<number>(),
        protectedFactionTicks: protectedMap,
        approvedWarFactionIds: new Set<number>([2]),
        hasPendingBatchAdjacent: false,
      }
    );
    expect(stepRes).toEqual({ action: 'skip', reason: '設立後保護期間中（残り 4 Tick）' });
  });

  it('先行成功の元敵地マスが差分未反映の間は仮隣接扱いとし、反映後の奪還は stale 判定する', () => {
    // 差分未反映中 (isPendingReflect=true) は元敵地 (faction=2) でも仮隣接扱い
    expect(classifyBatchOwnedNeighbor(true, 2, 1, true)).toBe('pending_adjacent');
    // 元空き地 (faction=0) も仮隣接扱い
    expect(classifyBatchOwnedNeighbor(true, 0, 1, false)).toBe('pending_adjacent');
    // 差分反映済み (isPendingReflect=false) かつ他勢力領有なら奪還されたため stale
    expect(classifyBatchOwnedNeighbor(true, 2, 1, false)).toBe('stale');
    // 海マスは未反映でも stale
    expect(classifyBatchOwnedNeighbor(false, 0, 1, true)).toBe('stale');
  });

  it('shouldRetryPendingReflectSkip は差分未反映に起因する3種のスキップ理由のみリトライ対象とする', () => {
    expect(shouldRetryPendingReflectSkip('状態変化により必要APが増加したためスキップしました')).toBe(true);
    expect(shouldRetryPendingReflectSkip('先行マス変更により飛び地化するためスキップしました')).toBe(true);
    expect(shouldRetryPendingReflectSkip(ENEMY_REQUIRES_ADJACENCY_REASON)).toBe(true);
    expect(shouldRetryPendingReflectSkip('すでに自勢力の領土です')).toBe(false);
    expect(shouldRetryPendingReflectSkip('海マスは塗れません')).toBe(false);
  });

  it('同盟国帰属予定のマスを味方が自国領1層で先取りした場合、旧計画の1層で完了扱いせず再見積もりを促す', () => {
    const allyItem = {
      x: 2,
      y: 2,
      key: 2 * 10 + 2,
      kind: 'capture' as const,
      colorId: null,
      costAp: 2,
      targetFactionId: 2,
      supportOwner: 3,
      needsWarConfirm: false,
      isEnclave: false,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
      order: 0,
    };
    const steps = buildMultiSelectExecutionSteps([allyItem], 3, DEFAULT_COST_CONFIG);
    expect(steps).toHaveLength(1);
    expect(steps[0].finalTargetLayer).toBe(1);

    const preempted = evaluateLiveBatchStep(
      allyItem,
      { terrain: 1, colorId: 1, layers: 1, isCore: false, factionId: 1, adjacent: true },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        targetLayers: steps[0].finalTargetLayer,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set<number>([2]),
        approvedWarFactionIds: new Set<number>(),
        hasPendingBatchAdjacent: false,
      }
    );
    expect(preempted).toEqual({
      action: 'skip',
      removeSelection: false,
      reason: '領有者が変わりました。再見積もりしてください',
    });

    // 通常の自国領予定（supportOwner なし）で目標層到達済みなら従来通り選択解除する
    const selfItem = { ...allyItem, supportOwner: undefined };
    const alreadyOwned = evaluateLiveBatchStep(
      selfItem,
      { terrain: 1, colorId: 1, layers: 1, isCore: false, factionId: 1, adjacent: true },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        targetLayers: 1,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set<number>([2]),
        approvedWarFactionIds: new Set<number>(),
        hasPendingBatchAdjacent: false,
      }
    );
    expect(alreadyOwned).toEqual({
      action: 'skip',
      removeSelection: true,
      reason: 'すでに自勢力の領土です',
    });
  });

  it('領土0勢力が離れた2箇所の空き地を選択したとき1マス目は設立例外で実行され、2マス目の内陸飛び地は除外される', () => {
    const size = 20;
    const buf = createLandBoard(size);
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 2, y: 2 },
        { x: 12, y: 2 },
      ],
      baseParams(),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable).toHaveLength(1);
    expect(plan.executable[0]).toMatchObject({ x: 2, y: 2, isEnclave: false, costAp: 1 });
    expect(plan.skipped).toHaveLength(1);
    expect(plan.skipped[0]).toMatchObject({ x: 12, y: 2 });
    expect(plan.skipped[0].reason).toContain('海上補給');
    expect(plan.enclaveCount).toBe(0);
    expect(plan.totalCostAp).toBe(1);
  });

  it('橋頭堡の同率コストタイブレークがチェビシェフ距離で決まる', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });
    for (let x = 0; x <= 9; x++) setCell(buf, size, x, 1, { land: false });
    for (let y = 1; y <= 8; y++) setCell(buf, size, 9, y, { land: false });

    // (9,0): マンハッタン距離 9 / チェビシェフ距離 9
    // (8,8): マンハッタン距離 16 / チェビシェフ距離 8
    // 両方しきい値15内のためコスト 1 AP で同率、チェビシェフ距離の小さい (8,8) が先に選ばれる
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 9, y: 0 },
        { x: 8, y: 8 },
      ],
      baseParams({ initialCoreRemaining: 0 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable.map((e) => [e.x, e.y])).toEqual([
      [8, 8],
      [9, 0],
    ]);
  });

  it('scanNearestCoreChebyshevDistWithCutoff は cutoff 以下で早期リターンし、cutoff > 64 や skipCutoffBox=true で直接全盤面走査する', () => {
    const size = 150;
    const buf = createLandBoard(size);
    // 距離 10 の位置に中核を配置（cutoff=15 で即打ち切り、d<=1 まで走査しない）
    setCell(buf, size, 20, 20, { factionId: 1, layers: 1, isCore: true });
    expect(scanNearestCoreChebyshevDistWithCutoff(buf, size, 10, 10, 1, 15)).toBe(10);

    // より遠い距離 12 にも中核を置いた状態で skipCutoffBox=true の全盤面走査でもしきい値内の中核距離を返す
    setCell(buf, size, 120, 120, { factionId: 1, layers: 1, isCore: true });
    expect(scanNearestCoreChebyshevDistWithCutoff(buf, size, 10, 10, 1, 15, true)).toBe(10);

    // cutoff > 64 (80) では小矩形探索をスキップして全盤面走査へ進み、距離 10 を返す
    expect(scanNearestCoreChebyshevDistWithCutoff(buf, size, 10, 10, 1, 80)).toBe(10);

    // 中核が存在しない勢力は skipCutoffBox=true でも -1 を返す
    expect(scanNearestCoreChebyshevDistWithCutoff(buf, size, 10, 10, 2, 15, true)).toBe(-1);
  });

  it('expectedNewCoreCoords と mergePendingCoreDist により差分未反映の仮中核を織り込んで誤スキップを防ぐ', () => {
    const size = 40;
    const buf = createLandBoard(size);
    // 初期領土・中核0の状態から (10,10) -> (27,10) を計画すると (10,10) が初期中核化される
    // 一方、(10,10) の隣 (11,10) ではなく、まず (10,10) と (11,10) と飛び地繋ぎ、あるいは連続遠征をテスト
    setCell(buf, size, 5, 5, { factionId: 1, layers: 1, isCore: true });
    // (6,5)..(25,5) まで 20 マス連結（初期中核枠 20 を指定）
    const line: MultiSelectCell[] = [];
    for (let x = 6; x <= 25; x++) {
      line.push({ x, y: 5 });
    }
    const plan = planMultiSelectExecution(
      buf,
      size,
      line,
      baseParams({ initialCoreRemaining: 20 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable[0].expectedNewCoreCoords).toEqual([{ x: 6, y: 5 }]);
    expect(plan.executable[19].costAp).toBe(1);
    expect(plan.executable[19].coreDistance).toBe(0);

    // (25,5) 実行時点で先行の仮中核群がまだ SAB に未反映でも、mergePendingCoreDist により距離 1 となりスキップされない
    const pendingCores = plan.executable
      .slice(0, 19)
      .flatMap((it) => it.expectedNewCoreCoords ?? []);
    const mergedDist = mergePendingCoreDist(20, 25, 5, pendingCores);
    expect(mergedDist).toBe(1);

    const stepRes = evaluateLiveBatchStep(
      plan.executable[19],
      {
        terrain: 1,
        colorId: 0,
        layers: 0,
        isCore: false,
        factionId: 0,
        adjacent: false,
        nearestCoreDist: mergedDist,
      },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set<number>(),
        approvedWarFactionIds: new Set<number>(),
        hasPendingBatchAdjacent: true,
      }
    );
    expect(stepRes).toEqual({ action: 'send', confirmWar: false, expectedCostAp: 1 });

    // 盤面上に中核が0個 (liveCoreDist=-1) でも pendingCoreCoords があればその距離を返すこと
    expect(mergePendingCoreDist(-1, 20, 5, [{ x: 10, y: 5 }])).toBe(10);
    // pendingCoreCoords が空なら liveCoreDist をそのまま返す
    expect(mergePendingCoreDist(-1, 20, 5, [])).toBe(-1);
  });

  it('初期中核枠が残っている場合は非中核隣接より中核隣接の空き地を優先実行して即時中核化を連鎖させる', () => {
    const size = 30;
    const buf = createLandBoard(size);
    // (10,11)=非中核, (10,12)=中核
    setCell(buf, size, 10, 11, { factionId: 1, layers: 1, isCore: false });
    setCell(buf, size, 10, 12, { factionId: 1, layers: 1, isCore: true });

    const rectCells: MultiSelectCell[] = [
      { x: 11, y: 10 },
      { x: 11, y: 11 },
      { x: 11, y: 12 },
    ];
    // (11,10) も (10,11) に斜め隣接しているため全マス隣接だが、中核(10,12)に近い (11,11) / (11,12) を優先して連鎖させる
    const planWithQuota = planMultiSelectExecution(
      buf,
      size,
      rectCells,
      baseParams({ initialCoreRemaining: 10 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planWithQuota.reorderedForAdjacency).toBe(true);
    expect(planWithQuota.executable.map((e) => [e.x, e.y])).toEqual([
      [11, 11],
      [11, 10],
      [11, 12],
    ]);
    // (11,11) 獲得時に隣接する既存非中核 (10,11) も連結昇格するため、先頭ステップは2マス昇格する
    expect(planWithQuota.executable[0].expectedNewCoreCoords).toEqual([
      { x: 11, y: 11 },
      { x: 10, y: 11 },
    ]);
    expect(
      planWithQuota.executable.every((e) => (e.expectedNewCoreCoords?.length ?? 0) >= 1)
    ).toBe(true);

    // 初期中核枠が 0 のときは並び替え不要で元順序のまま
    const planNoQuota = planMultiSelectExecution(
      buf,
      size,
      rectCells,
      baseParams({ initialCoreRemaining: 0 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planNoQuota.reorderedForAdjacency).toBe(false);
    expect(planNoQuota.executable.map((e) => [e.x, e.y])).toEqual([
      [11, 10],
      [11, 11],
      [11, 12],
    ]);
  });

  it('自勢力の旧中核復活マスは非中核隣接の空き地より優先実行され、後続空き地へ即時中核化が連鎖する', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 10, 11, { factionId: 1, layers: 1, isCore: false });
    // (11,12) に自勢力の有効な旧中核履歴があり、(10,11) に斜め隣接している
    setCell(buf, size, 11, 12, {
      factionId: 0,
      layers: 0,
      isCore: false,
      oldCoreFaction: 1,
      oldCoreTtl: 5,
    });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 11, y: 10 },
        { x: 11, y: 11 },
        { x: 11, y: 12 },
      ],
      baseParams({ initialCoreRemaining: 5 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.reorderedForAdjacency).toBe(true);
    // (11,12) の旧中核復帰で隣接非中核 (10,11) が連結昇格するため、(11,10) も中核隣接になり元順優先で先に選ばれる
    expect(plan.executable.map((e) => [e.x, e.y])).toEqual([
      [11, 12],
      [11, 10],
      [11, 11],
    ]);
    expect(plan.executable[0].expectedNewCoreCoords).toEqual([
      { x: 11, y: 12 },
      { x: 10, y: 11 },
    ]);
    expect(plan.executable.every((e) => (e.expectedNewCoreCoords?.length ?? 0) >= 1)).toBe(true);
  });

  it('targetLayers 指定時は N 層未満の自勢力マスを合計コスト・回数で見積もり、到達済みマスは alreadySatisfied としてスルーする', () => {
    const size = 12;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1 });
    setCell(buf, size, 2, 1, { factionId: 1, layers: 3 });
    setCell(buf, size, 3, 1, { factionId: 1, layers: 5 });
    setCell(buf, size, 4, 1, { factionId: 1, layers: 7 });

    const cells: MultiSelectCell[] = [
      { x: 1, y: 1 },
      { x: 2, y: 1 },
      { x: 3, y: 1 },
      { x: 4, y: 1 },
    ];
    const plan = planMultiSelectExecution(
      buf,
      size,
      cells,
      baseParams({ targetLayers: 5, availableAp: 6 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.targetLayers).toBe(5);
    expect(plan.skipped).toHaveLength(0);
    expect(plan.alreadySatisfied?.map((s) => [s.x, s.y, s.layers])).toEqual([
      [3, 1, 5],
      [4, 1, 7],
    ]);
    expect(plan.executable).toHaveLength(2);
    expect(plan.executable[0]).toMatchObject({
      x: 1,
      y: 1,
      kind: 'reinforce',
      actionCount: 4,
      costAp: 4,
      firstStepCostAp: 1,
      startLayers: 1,
      targetLayers: 5,
    });
    expect(plan.executable[1]).toMatchObject({
      x: 2,
      y: 1,
      kind: 'reinforce',
      actionCount: 2,
      costAp: 2,
      firstStepCostAp: 1,
      startLayers: 3,
      targetLayers: 5,
    });
    expect(plan.totalActionCount).toBe(6);
    expect(plan.totalCostAp).toBe(6);
    expect(plan.counts.reinforce).toBe(6);
    expect(plan.insufficientAp).toBe(false);

    // 保有 AP が合計コスト未満なら insufficientAp=true でブロックされること
    const shortPlan = planMultiSelectExecution(
      buf,
      size,
      cells,
      baseParams({ targetLayers: 5, availableAp: 5 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(shortPlan.totalCostAp).toBe(6);
    expect(shortPlan.insufficientAp).toBe(true);
  });

  it('targetLayers 指定時は空き地・敵地も占領後に N 層まで重ね塗りする計画となり、warTargets と withoutWar に反映される', () => {
    const size = 20;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 5, { factionId: 1, layers: 3 }); // 既に3層
    setCell(buf, size, 3, 5, { factionId: 2, layers: 1, isCore: true }); // 非戦争敵中核(奪取2AP + 重ね塗り2AP = 4AP)
    // (4,5) は空き地(占領1AP + 重ね塗り2AP = 3AP)

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 2, y: 5 },
        { x: 3, y: 5 },
        { x: 4, y: 5 },
      ],
      baseParams({ targetLayers: 3, canDeclareWar: true, availableAp: 10 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.alreadySatisfied?.map((s) => [s.x, s.y])).toEqual([[2, 5]]);
    expect(plan.executable.map((e) => [e.x, e.y, e.actionCount, e.firstStepCostAp, e.costAp])).toEqual([
      [3, 5, 3, 2, 4],
      [4, 5, 3, 1, 3],
    ]);
    expect(plan.totalCostAp).toBe(7);
    expect(plan.totalActionCount).toBe(6);
    expect(plan.counts).toEqual({ claim: 1, reinforce: 4, capture: 1, recolor: 0 });
    expect(plan.warTargets).toEqual([{ factionId: 2, cellCount: 1, totalCostAp: 4 }]);
    expect(plan.withoutWar?.totalCostAp).toBe(0);
    expect(plan.withoutWar?.totalActionCount).toBe(0);
    expect(plan.withoutWar?.counts).toEqual({ claim: 0, reinforce: 0, capture: 0, recolor: 0 });
    expect(plan.withoutWar?.blockedCount).toBe(1);
  });

  it('targetLayers=1 では自勢力マスをすべてスルーして空き地のみ塗り、上限超過値は maxLayers にクランプされる', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1 });
    setCell(buf, size, 2, 1, { factionId: 1, layers: 4 });

    expect(normalizeMultiSelectTargetLayers(null, 10)).toBeNull();
    expect(normalizeMultiSelectTargetLayers(0, 10)).toBeNull();
    expect(normalizeMultiSelectTargetLayers(99, 8)).toBe(8);

    const plan1 = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 1 },
        { x: 2, y: 1 },
        { x: 3, y: 1 },
      ],
      baseParams({ targetLayers: 1, maxLayers: 10 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan1.alreadySatisfied?.map((s) => [s.x, s.y])).toEqual([
      [1, 1],
      [2, 1],
    ]);
    expect(plan1.executable.map((e) => [e.x, e.y, e.actionCount])).toEqual([[3, 1, 1]]);

    const clampedPlan = planMultiSelectExecution(
      buf,
      size,
      [{ x: 2, y: 1 }],
      baseParams({ targetLayers: 99, maxLayers: 6 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(clampedPlan.targetLayers).toBe(6);
    expect(clampedPlan.executable[0].actionCount).toBe(2);
    expect(clampedPlan.executable[0].targetLayers).toBe(6);
  });

  it('buildMultiSelectExecutionSteps は目標層指定時に層優先（占領→2層→3層…）でステップ展開する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1 });
    setCell(buf, size, 2, 1, { factionId: 1, layers: 2 });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 1 }, // 1層 -> 2,3
        { x: 2, y: 1 }, // 2層 -> 3
        { x: 3, y: 1 }, // 空き地 -> 1,2,3
      ],
      baseParams({ targetLayers: 3 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    const steps = buildMultiSelectExecutionSteps(plan.executable, plan.targetLayers);
    expect(
      steps.map((s) => ({
        x: s.x,
        y: s.y,
        kind: s.kind,
        layer: s.stepTargetLayer,
        first: s.isFirstStepForCell,
        final: s.isFinalStepForCell,
      }))
    ).toEqual([
      { x: 3, y: 1, kind: 'claim', layer: 1, first: true, final: false },
      { x: 1, y: 1, kind: 'reinforce', layer: 2, first: true, final: false },
      { x: 3, y: 1, kind: 'reinforce', layer: 2, first: false, final: false },
      { x: 1, y: 1, kind: 'reinforce', layer: 3, first: false, final: true },
      { x: 2, y: 1, kind: 'reinforce', layer: 3, first: true, final: true },
      { x: 3, y: 1, kind: 'reinforce', layer: 3, first: false, final: true },
    ]);

    // +1 モード時はそのまま 1 マス 1 ステップ
    const plusOnePlan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 1 },
        { x: 3, y: 1 },
      ],
      baseParams({ targetLayers: null }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const plusOneSteps = buildMultiSelectExecutionSteps(plusOnePlan.executable, null);
    expect(plusOneSteps.map((s) => [s.x, s.y, s.kind, s.isFinalStepForCell])).toEqual([
      [1, 1, 'reinforce', true],
      [3, 1, 'claim', true],
    ]);
  });

  it('evaluateLiveBatchStep は目標層到達済みスキップと初回コスト基準のコスト増加検出を行う', () => {
    expect(shouldRetryPendingReflectSkip('自勢力のマスではなくなりました')).toBe(true);

    const baseOpts = {
      mode: 0 as const,
      recolorTargetColorId: 5,
      myFactionId: 1,
      maxLayers: 10,
      targetLayers: 3,
      costConfig: DEFAULT_COST_CONFIG,
      warFactionIds: new Set<number>([2]),
      approvedWarFactionIds: new Set<number>(),
      hasPendingBatchAdjacent: false,
    };

    // 1. 味方が先に重ね塗りして目標3層に達していた場合はスキップ＋選択解除
    const reinforceItem: MultiSelectPlannedItem = {
      x: 2,
      y: 2,
      key: cellKey(2, 2, 10),
      kind: 'reinforce',
      colorId: null,
      costAp: 1,
      firstStepCostAp: 1,
      baseCostAp: 1,
      isEnclave: false,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
      targetFactionId: 1,
      needsWarConfirm: false,
      order: 1,
    };
    expect(
      evaluateLiveBatchStep(
        reinforceItem,
        { terrain: 1, colorId: 5, layers: 3, isCore: false, factionId: 1, adjacent: true },
        baseOpts
      )
    ).toMatchObject({ action: 'skip', removeSelection: true });

    // 2. SAB 未反映でも minExpectedLayers が 3 なら過剰送信を防ぐ
    expect(
      evaluateLiveBatchStep(
        reinforceItem,
        { terrain: 1, colorId: 5, layers: 2, isCore: false, factionId: 1, adjacent: true },
        { ...baseOpts, minExpectedLayers: 3 }
      )
    ).toMatchObject({ action: 'skip', removeSelection: true });

    // 3. 空き地(初回1AP, 合計3AP)が敵中核(2AP)に変わっていた場合は初回コスト基準でスキップ
    const claimMultiItem: MultiSelectPlannedItem = {
      x: 3,
      y: 2,
      key: cellKey(3, 2, 10),
      kind: 'claim',
      colorId: null,
      costAp: 3,
      firstStepCostAp: 1,
      baseCostAp: 1,
      isEnclave: false,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
      targetFactionId: 0,
      needsWarConfirm: false,
      order: 2,
    };
    expect(
      evaluateLiveBatchStep(
        claimMultiItem,
        { terrain: 1, colorId: 8, layers: 1, isCore: true, factionId: 2, adjacent: true },
        baseOpts
      )
    ).toMatchObject({ action: 'skip' });

    // 4. 計画時は空き地だったが味方が1層だけ占領済みの場合、N層モードでは選択を維持して後続重ね塗りへ繋げる
    expect(
      evaluateLiveBatchStep(
        claimMultiItem,
        { terrain: 1, colorId: 5, layers: 1, isCore: false, factionId: 1, adjacent: true },
        baseOpts
      )
    ).toMatchObject({ action: 'skip', removeSelection: false });
  });

  it('core_distance_rate === 0 かつ領土あり・中核0のとき離れた内陸空き地は海上補給なしで除外される', () => {
    const size = 30;
    const buf = createLandBoard(size);
    // 自勢力は非中核領土のみ保有（中核0状態）
    setCell(buf, size, 2, 2, { factionId: 1, layers: 1, isCore: false });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 10, y: 10 },
        { x: 11, y: 10 },
      ],
      baseParams({
        initialCoreRemaining: 5,
        costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: 0 },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid),
      () => -1
    );

    expect(plan.executable).toHaveLength(0);
    expect(plan.skipped).toHaveLength(2);
    expect(plan.skipped[0].reason).toContain('海上補給');
  });

  it('飛び地の橋頭堡選択では同コストの通常空き地より自勢力の旧中核復活マスを優先して連鎖中核化する', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 2, 2, { factionId: 1, layers: 1, isCore: true });
    for (let y = 2; y <= 11; y++) setCell(buf, size, 1, y, { land: false });
    for (let x = 1; x <= 16; x++) setCell(buf, size, x, 11, { land: false });
    // 飛び地に通常空き地 (15,10) と、それに隣接する自勢力旧中核跡 (16,10) を用意
    setCell(buf, size, 16, 10, { factionId: 0, oldCoreFaction: 1, oldCoreTtl: 5 });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 15, y: 10 },
        { x: 16, y: 10 },
      ],
      baseParams({
        initialCoreRemaining: 5,
        costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: 0 },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid),
      () => 14
    );

    expect(plan.executable.map((e) => [e.x, e.y])).toEqual([
      [16, 10],
      [15, 10],
    ]);
    expect(plan.executable[0].expectedNewCoreCoords).toEqual([{ x: 16, y: 10 }]);
    expect(plan.executable[1].expectedNewCoreCoords).toEqual([{ x: 15, y: 10 }]);
  });

  it('包囲中の敵占領地クラスタに対する複数選択見積もりとライブ検証に包囲ボーナス(-45%)が反映される', () => {
    const size = 12;
    const buf = createLandBoard(size);
    // 勢力1で (5,5) の勢力2 10層占領地を8近傍完全包囲
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setCell(buf, size, 5 + dx, 5 + dy, { factionId: 1, layers: 1, isCore: dx === -1 && dy === -1 });
      }
    }
    setCell(buf, size, 5, 5, { factionId: 2, layers: 10, isCore: false });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [{ x: 5, y: 5 }],
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        encirclementCaptureTicks: 5,
        encirclementTicksMap: new Map([[5 * size + 5, { ownerFactionId: 2, ticks: 4 }]]),
        availableAp: 10,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );

    expect(plan.executable).toHaveLength(1);
    expect(plan.executable[0].costAp).toBe(6);
    expect(plan.executable[0].encirclementBonusPct).toBe(45);
    expect(plan.executable[0].costBeforeDiscount).toBe(10);
    expect(plan.totalCostAp).toBe(6);
    expect(plan.encirclementBonusCount).toBe(1);
    expect(plan.attackBonusSavedAp).toBe(4);

    // 包囲陥落が無効 (encirclementCaptureTicks=0) でも包囲攻撃ボーナス有効なら独立して適用される
    const planCaptureDisabled = planMultiSelectExecution(
      buf,
      size,
      [{ x: 5, y: 5 }],
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        encirclementCaptureTicks: 0,
        availableAp: 10,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planCaptureDisabled.totalCostAp).toBe(6);
    expect(planCaptureDisabled.encirclementBonusCount).toBe(1);
    expect(planCaptureDisabled.attackBonusSavedAp).toBe(4);

    // 複数選択（1層×10マス＝通常10 AP）では合計 AP に対して -45% が適用され合計 6 AP になる
    const bufMulti = createLandBoard(20);
    for (let y = 4; y <= 6; y++) {
      for (let x = 4; x <= 15; x++) {
        if (y === 5 && x >= 5 && x <= 14) {
          setCell(bufMulti, 20, x, y, { factionId: 2, layers: 1, isCore: false });
        } else {
          setCell(bufMulti, 20, x, y, { factionId: 1, layers: 1, isCore: x === 4 && y === 4 });
        }
      }
    }
    const targetCells = Array.from({ length: 10 }, (_, i) => ({ x: 5 + i, y: 5 }));
    const plan10x1 = planMultiSelectExecution(
      bufMulti,
      20,
      targetCells,
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        encirclementCaptureTicks: 0,
        availableAp: 6,
      }),
      (x, y, fid) => naiveNearestOwnedDist(bufMulti, 20, x, y, fid)
    );
    expect(plan10x1.executable).toHaveLength(10);
    expect(plan10x1.totalCostAp).toBe(6);
    expect(plan10x1.insufficientAp).toBe(false);
    expect(plan10x1.encirclementBonusCount).toBe(10);
    expect(plan10x1.attackBonusSavedAp).toBe(4);

    // 先行マスがスキップされて累積位相がズレたライブ検証でも、割引前コストが増加していなければ誤スキップされない
    const zeroCostPlannedItem = plan10x1.executable.find((it) => it.firstStepCostAp === 0);
    expect(zeroCostPlannedItem).toBeDefined();
    const liveShifted = evaluateLiveBatchStep(
      zeroCostPlannedItem!,
      {
        terrain: 1,
        colorId: 2,
        layers: 1,
        isCore: false,
        factionId: 2,
        adjacent: true,
        adjacentCore: true,
      },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set([2]),
        approvedWarFactionIds: new Set(),
        hasPendingBatchAdjacent: false,
        isEncircled: true,
        encirclementCaptureTicks: 0,
      }
    );
    expect(liveShifted).toEqual({
      action: 'send',
      confirmWar: false,
      expectedCostAp: 0,
    });

    // 実行時に包囲攻撃ボーナスの割引率が計画時より下がった場合は必要AP増加としてスキップする
    const liveReducedDiscount = evaluateLiveBatchStep(
      zeroCostPlannedItem!,
      {
        terrain: 1,
        colorId: 2,
        layers: 1,
        isCore: false,
        factionId: 2,
        adjacent: true,
        adjacentCore: true,
      },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        costConfig: { ...DEFAULT_COST_CONFIG, encirclement_attack_discount_pct: 10 },
        warFactionIds: new Set([2]),
        approvedWarFactionIds: new Set(),
        hasPendingBatchAdjacent: false,
        isEncircled: true,
      }
    );
    expect(liveReducedDiscount.action).toBe('skip');

    // 2層×10マス（通常20 AP）では合計に対して -45% が適用され 11 AP になる
    for (let x = 5; x <= 14; x++) {
      setCell(bufMulti, 20, x, 5, { factionId: 2, layers: 2, isCore: false });
    }
    const plan10x2 = planMultiSelectExecution(
      bufMulti,
      20,
      targetCells,
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        encirclementCaptureTicks: 0,
        availableAp: 11,
      }),
      (x, y, fid) => naiveNearestOwnedDist(bufMulti, 20, x, y, fid)
    );
    expect(plan10x2.totalCostAp).toBe(11);
    expect(plan10x2.encirclementBonusCount).toBe(10);
    expect(plan10x2.attackBonusSavedAp).toBe(9);

    // ライブバッチ検証でも isEncircled=true なら 6 AP で送信許可される
    const liveRes = evaluateLiveBatchStep(
      plan.executable[0],
      {
        terrain: 1,
        colorId: 2,
        layers: 10,
        isCore: false,
        factionId: 2,
        adjacent: true,
        adjacentCore: true,
      },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set([2]),
        approvedWarFactionIds: new Set(),
        hasPendingBatchAdjacent: false,
        isEncircled: true,
        encirclementElapsedTicks: 4,
        encirclementCaptureTicks: 5,
      }
    );
    expect(liveRes).toEqual({ action: 'send', confirmWar: false, expectedCostAp: 6 });
  });

  it('外部の encirclementCache を渡すと海沿い包囲見積の複数回呼び出しで海域ラベルキャッシュを再利用する', () => {
    const size = 12;
    const buf = createLandBoard(size);
    for (let x = 0; x < size; x++) {
      setCell(buf, size, x, 2, { land: false });
    }
    setCell(buf, size, 5, 3, { factionId: 2, layers: 10, isCore: false });
    for (const [dx, dy] of [
      [-1, 0],
      [1, 0],
      [-1, 1],
      [0, 1],
      [1, 1],
    ]) {
      setCell(buf, size, 5 + dx, 3 + dy, {
        factionId: 1,
        layers: 1,
        isCore: dx === -1 && dy === 0,
      });
    }

    const sharedCache = createEncirclementScanCache(size);
    expect(sharedCache.seaRegionId).toBeNull();

    const params = baseParams({
      warFactionIds: new Set([2]),
      allWarPairs: [[1, 2]],
      encirclementCaptureTicks: 5,
      encirclementTicksMap: new Map([[3 * size + 5, { ownerFactionId: 2, ticks: 4 }]]),
      availableAp: 20,
      encirclementCache: sharedCache,
    });

    const plan1 = planMultiSelectExecution(
      buf,
      size,
      [{ x: 5, y: 3 }],
      params,
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan1.executable).toHaveLength(1);
    expect(plan1.executable[0].costAp).toBe(6);
    expect(plan1.executable[0].encirclementBonusPct).toBe(45);
    const firstSeaRegionId = sharedCache.seaRegionId;
    expect(firstSeaRegionId).not.toBeNull();

    const plan2 = planMultiSelectExecution(
      buf,
      size,
      [{ x: 5, y: 3 }],
      params,
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan2.executable).toHaveLength(1);
    expect(plan2.executable[0].costAp).toBe(6);
    expect(sharedCache.seaRegionId).toBe(firstSeaRegionId);
  });

  it('非包囲マスは通常コストで計算し包囲マスだけを割り引く', () => {
    const size = 20;
    const buf = createLandBoard(size);
    // 勢力1（防衛側）の中核 (4, 5)
    setCell(buf, size, 4, 5, { factionId: 1, layers: 1, isCore: true });
    // 勢力2（侵略側）の1層通常マスを10マス横並び (5..=14, 5) + 予備中核 (18, 18)
    for (let x = 5; x <= 14; x++) {
      setCell(buf, size, x, 5, { factionId: 2, layers: 1, isCore: false });
    }
    setCell(buf, size, 18, 18, { factionId: 2, layers: 1, isCore: true });

    const cells10 = Array.from({ length: 10 }, (_, idx) => ({ x: 5 + idx, y: 5 }));
    const planNormal = planMultiSelectExecution(
      buf,
      size,
      cells10,
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        availableAp: 9,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planNormal.totalCostAp).toBe(10);
    expect(planNormal.insufficientAp).toBe(true);

    // 標準の陥落条件（10 Tick）で4 Tick経過すると、最大45%のうち20%を割り引く
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setCell(buf, size, 10 + dx, 12 + dy, { factionId: 1, layers: 1, isCore: false });
      }
    }
    setCell(buf, size, 10, 12, { factionId: 2, layers: 10, isCore: false });
    const planEnc = planMultiSelectExecution(
      buf,
      size,
      [{ x: 10, y: 12 }],
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        encirclementTicksMap: new Map([[12 * size + 10, { ownerFactionId: 2, ticks: 4 }]]),
        availableAp: 8,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planEnc.totalCostAp).toBe(8);
    expect(planEnc.insufficientAp).toBe(false);
    expect(planEnc.executable[0].encirclementBonusPct).toBe(20);
    expect(planEnc.attackBonusSavedAp).toBe(2);
  });

  it('大規模選択（5,000マスの隣接矩形）でも隣接連鎖順序とコストを正確に算出できる', () => {
    const size = 100;
    const buf = createLandBoard(size);
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });

    // (1,0) を含む 71×71 の 5,000 マス（逆順入力で隣接チェーン並び替えを発生させる）
    const cells: MultiSelectCell[] = [];
    for (let y = 70; y >= 0; y--) {
      for (let x = 70; x >= 0; x--) {
        if (x === 0 && y === 0) continue;
        cells.push({ x, y });
        if (cells.length >= 5000) break;
      }
      if (cells.length >= 5000) break;
    }

    const plan = planMultiSelectExecution(
      buf,
      size,
      cells,
      baseParams({ availableAp: 5000, initialCoreRemaining: 500 }),
      () => 1,
      () => 1
    );

    expect(plan.executable).toHaveLength(5000);
    expect(plan.skipped).toHaveLength(0);
    expect(plan.enclaveCount).toBe(0);
    expect(plan.reorderedForAdjacency).toBe(true);
    expect(plan.totalCostAp).toBe(5000);
  });

  it('長方形盤面で発進港が中核なら、走査順で先にある隣の中核までの距離を加算しない', () => {
    const width = 20;
    const height = 3;
    const buf = new Uint8Array(width * height * CELL_BYTES);
    setCell(buf, width, 0, 2, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, width, 1, 2, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, width, 16, 2, { factionId: 2, layers: 1 });
    setCell(buf, width, 17, 2, { factionId: 2, layers: 1, isCore: true });
    const plan = () => planMultiSelectExecution(
      buf, width, [{ x: 16, y: 2 }],
      baseParams({ warFactionIds: new Set([2]), availableAp: 1 }),
      (x, y) => Math.max(Math.abs(x - 1), Math.abs(y - 2)),
      undefined, height
    );

    // 海上距離15だけなら加算なし。港が非中核に変わると合計16になり1 APを加算する。
    expect(plan().executable).toMatchObject([{ isEnclave: true, coreDistanceAddedAp: 0, costAp: 1 }]);
    expect(scanNearestCoreChebyshevDistWithCutoff(buf, width, 1, 2, 1, 0, true, height)).toBe(0);
    setCell(buf, width, 1, 2, { factionId: 1, layers: 1 });
    expect(plan().executable).toMatchObject([{ coreDistance: 16, coreDistanceAddedAp: 1, costAp: 2 }]);
  });

  it('海越え沿岸奪取の計画では最寄り自領土沿岸の最寄り中核を経由した合計距離でコストを計算する', () => {
    const size = 35;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    const setLand = (x: number, y: number, factionId = 0, layers = 0, isCore = false) => {
      const off = (y * size + x) * CELL_BYTES;
      buf[off] = 1;
      buf[off + 1] = factionId > 0 ? factionId : 0;
      buf[off + 2] = layers;
      buf[off + 3] = isCore ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    };
    // 本土: (1..=10, 18..=22), 敵島: (20..=24, 18..=22)
    for (let y = 18; y <= 22; y++) {
      for (let x = 1; x <= 10; x++) setLand(x, y, 0, 0, false);
      for (let x = 20; x <= 24; x++) setLand(x, y, 0, 0, false);
    }
    // 敵沿岸 T=(20, 20)
    setLand(20, 20, 2, 1, false);
    // 敵島内陸に勢力1の中核 C1=(22, 20)（非沿岸・T から直線距離 2）
    setLand(22, 20, 1, 1, true);
    // 本土に勢力1の沿岸 P=(10, 20)（非中核・T から距離 10）と中核 C2=(2, 20)（P から距離 8）
    setLand(10, 20, 1, 1, false);
    setLand(2, 20, 1, 1, true);

    const cfg = {
      ...DEFAULT_COST_CONFIG,
      claim_cost: 1,
      enemy_normal_multiplier: 1.0,
      core_distance_threshold: 10,
      core_distance_step: 5,
      core_distance_rate: 1,
    };
    const plan = planMultiSelectExecution(
      buf,
      size,
      [{ x: 20, y: 20 }],
      baseParams({ warFactionIds: new Set([2]), costConfig: cfg }),
      (x, y) => Math.max(Math.abs(x - 10), Math.abs(y - 20))
    );
    // 経由合計距離 = dist(C2, P)=8 + dist(P, T)=10 = 18 -> excess=8 -> +2 AP -> cost=3
    expect(plan.executable).toHaveLength(1);
    expect(plan.executable[0]).toMatchObject({
      x: 20,
      y: 20,
      isEnclave: true,
      coreDistance: 18,
      coreDistanceAddedAp: 2,
      costAp: 3,
    });

    // 同率最短沿岸 P2=(10, 30) を中核として追加すると dist(C, P2)=0 -> 合計距離 10 -> +0 AP -> cost=1
    setLand(10, 30, 1, 1, true);
    const planTie = planMultiSelectExecution(
      buf,
      size,
      [{ x: 20, y: 20 }],
      baseParams({ warFactionIds: new Set([2]), costConfig: cfg }),
      (x, y) => Math.max(Math.abs(x - 10), Math.abs(y - 20))
    );
    expect(planTie.executable).toHaveLength(1);
    expect(planTie.executable[0]).toMatchObject({
      x: 20,
      y: 20,
      isEnclave: true,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
      costAp: 1,
    });
  });

  it('先行獲得した仮想沿岸が最寄り港になる場合と中核距離無効時も海越え橋頭堡を正しく評価する', () => {
    const size = 35;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    const setLand = (x: number, y: number, factionId = 0, layers = 0, isCore = false) => {
      const off = (y * size + x) * CELL_BYTES;
      buf[off] = 1;
      buf[off + 1] = factionId > 0 ? factionId : 0;
      buf[off + 2] = layers;
      buf[off + 3] = isCore ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    };
    // 本土: (1..=6, 18..=22), 経由小島: (15, 20), 敵島: (20..=22, 18..=22)
    for (let y = 18; y <= 22; y++) {
      for (let x = 1; x <= 6; x++) setLand(x, y, 0, 0, false);
      for (let x = 20; x <= 22; x++) setLand(x, y, 0, 0, false);
    }
    setLand(15, 20, 0, 0, false); // 先行獲得される空き地沿岸（T=(20,20) から距離 5）
    setLand(20, 20, 2, 1, false); // 敵沿岸 T=(20, 20)
    setLand(6, 20, 1, 1, true);   // 既存の自勢力沿岸かつ中核（T から距離 14、小島から距離 9）

    const cfg = {
      ...DEFAULT_COST_CONFIG,
      claim_cost: 1,
      enemy_normal_multiplier: 1.0,
      core_distance_threshold: 10,
      core_distance_step: 5,
      core_distance_rate: 1,
    };
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 20, y: 20 },
        { x: 15, y: 20 },
      ],
      baseParams({ warFactionIds: new Set([2]), costConfig: cfg }),
      (x, y) => Math.max(Math.abs(x - 6), Math.abs(y - 20))
    );
    // 先に空き地 (15,20) が距離 9 (<=10) で獲得され、続く敵沿岸 (20,20) は仮想沿岸 (15,20) 経由で
    // dist(C=(6,20), P=(15,20))=9 + dist(P=(15,20), T=(20,20))=5 = 14 -> +1 AP -> cost=2 となる
    // （既存港 (6,20) 直接経由と同じ 14 だが、(15,20) が最短距離 5 として選ばれることを検証）
    expect(plan.executable).toHaveLength(2);
    expect(plan.executable[0]).toMatchObject({ x: 15, y: 20, kind: 'claim', costAp: 1 });
    expect(plan.executable[1]).toMatchObject({
      x: 20,
      y: 20,
      kind: 'capture',
      isEnclave: true,
      coreDistance: 14,
      coreDistanceAddedAp: 1,
      costAp: 2,
    });

    // 中核距離ペナルティ無効 (rate=0) でも O(1) 経路で海越え橋頭堡を正しく到達可能と判定する
    const planNoPenalty = planMultiSelectExecution(
      buf,
      size,
      [{ x: 20, y: 20 }],
      baseParams({
        warFactionIds: new Set([2]),
        costConfig: { ...cfg, core_distance_rate: 0 },
      }),
      (x, y) => Math.max(Math.abs(x - 6), Math.abs(y - 20))
    );
    expect(planNoPenalty.executable).toHaveLength(1);
    expect(planNoPenalty.executable[0]).toMatchObject({
      x: 20,
      y: 20,
      kind: 'capture',
      isEnclave: true,
      costAp: 1,
    });
  });

  it('同一海域の沿岸同士であれば他勢力マスを海越え飛び地として橋頭堡にし、島内陸へ連続奪取できる', () => {
    const size = 12;
    // 全体を海で初期化し、本土(x=1..2, y=1..2)と島(x=6..8, y=1..3)を配置する
    const buf = new Uint8Array(size * size * CELL_BYTES);
    const setLand = (x: number, y: number, factionId = 0, layers = 0, isCore = false) => {
      const off = (y * size + x) * CELL_BYTES;
      buf[off] = 1;
      buf[off + 1] = factionId > 0 ? factionId : 0;
      buf[off + 2] = layers;
      buf[off + 3] = isCore ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    };
    for (let y = 1; y <= 2; y++) {
      for (let x = 1; x <= 2; x++) {
        setLand(x, y, 0, 0, false);
      }
    }
    for (let y = 1; y <= 3; y++) {
      for (let x = 6; x <= 8; x++) {
        setLand(x, y, 2, 1, false);
      }
    }
    // 自勢力1は本土の沿岸 (2,2) を保有
    setLand(2, 2, 1, 1, true);

    // 島の内陸 (7,2) と島の沿岸 (6,2) を内陸→沿岸の順で選択しても、沿岸 (6,2) が1手目の海越え橋頭堡になり、
    // 続けて内陸 (7,2) が隣接マスとして2手目に計画される
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 7, y: 2 },
        { x: 6, y: 2 },
      ],
      baseParams({ warFactionIds: new Set([2]) }),
      (x, y) => Math.max(Math.abs(x - 2), Math.abs(y - 2)),
      (x, y) => Math.max(Math.abs(x - 2), Math.abs(y - 2))
    );

    expect(plan.skipped).toHaveLength(0);
    expect(plan.executable).toHaveLength(2);
    expect(plan.executable[0]).toMatchObject({ x: 6, y: 2, kind: 'capture', isEnclave: true });
    expect(plan.executable[1]).toMatchObject({ x: 7, y: 2, kind: 'capture', isEnclave: false });
    expect(plan.enclaveCount).toBe(1);
    expect(plan.reorderedForAdjacency).toBe(true);

    // 島の内陸 (7,2) のみを選択した場合は海越え不可でスキップされる
    const inlandOnly = planMultiSelectExecution(
      buf,
      size,
      [{ x: 7, y: 2 }],
      baseParams({ warFactionIds: new Set([2]) }),
      () => 5,
      () => 5
    );
    expect(inlandOnly.executable).toHaveLength(0);
    expect(inlandOnly.skipped).toEqual([
      { x: 7, y: 2, key: cellKey(7, 2, size), reason: ENEMY_REQUIRES_ADJACENCY_REASON },
    ]);

    // evaluateLiveBatchStep でも hasOverseasCoastalAccess: true かつ isEnclave: true なら送信許可される
    const decision = evaluateLiveBatchStep(
      plan.executable[0],
      { terrain: 1, colorId: 2, layers: 1, isCore: false, factionId: 2, adjacent: false },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set([2]),
        approvedWarFactionIds: new Set(),
        hasPendingBatchAdjacent: false,
        hasOverseasCoastalAccess: true,
      }
    );
    expect(decision).toMatchObject({ action: 'send', confirmWar: false });
  });

  it('encirclementCaptureTicks=0 運用時は同一バッチの先行ステップで成立した包囲を後続敵マスの見積もりへ反映する', () => {
    const size = 12;
    const buf = createLandBoard(size);
    // 勢力1の中核と包囲の7方向を配置し、(6,5) の空き地だけ空けておく
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 10, 10, { factionId: 2, layers: 1, isCore: true });
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if ((dx === 0 && dy === 0) || (dx === 1 && dy === 0)) continue;
        setCell(buf, size, 5 + dx, 5 + dy, { factionId: 1, layers: 1 });
      }
    }
    // (5,5) は勢力2の10層非中核（通常 10 AP、包囲 -45% で 6 AP）
    setCell(buf, size, 5, 5, { factionId: 2, layers: 10, isCore: false });

    // 先に (6,5) の空き地（1 AP）を塗って包囲を完成させ、続けて (5,5) を奪う計画
    const planZero = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 6, y: 5 },
        { x: 5, y: 5 },
      ],
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        encirclementCaptureTicks: 0,
        availableAp: 20,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planZero.executable).toHaveLength(2);
    expect(planZero.executable[0]).toMatchObject({ x: 6, y: 5, kind: 'claim', costAp: 1 });
    expect(planZero.executable[1]).toMatchObject({
      x: 5,
      y: 5,
      kind: 'capture',
      costAp: 6,
      costBeforeDiscount: 10,
      encirclementBonusPct: 45,
    });
    expect(planZero.totalCostAp).toBe(7);
    expect(planZero.encirclementBonusCount).toBe(1);

    // encirclementCaptureTicks > 0 では包囲直後（0 Tick 経過）のため割引 0% のまま
    const planDefault = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 6, y: 5 },
        { x: 5, y: 5 },
      ],
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        encirclementCaptureTicks: 5,
        availableAp: 20,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planDefault.executable[1]).toMatchObject({
      x: 5,
      y: 5,
      kind: 'capture',
      costAp: 10,
    });
    expect(planDefault.encirclementBonusCount).toBeUndefined();
    expect(planDefault.totalCostAp).toBe(11);
  });

  it('長方形盤面 (12x6) で x >= boardHeight の隣接獲得と高さ範囲外スキップを正しく計画する', () => {
    const bw = 12;
    const bh = 6;
    const buf = new Uint8Array(bw * bh * CELL_BYTES);
    for (let i = 0; i < bw * bh; i++) buf[i * CELL_BYTES] = 1;
    setCell(buf, bw, 9, 5, { factionId: 1, layers: 1, isCore: true });

    const plan = planMultiSelectExecution(
      buf,
      bw,
      [
        { x: 10, y: 5 },
        { x: 10, y: 6 }, // 高さ範囲外
      ],
      baseParams({ availableAp: 10 }),
      () => 1,
      () => 1,
      bh
    );
    expect(plan.executable).toHaveLength(1);
    expect(plan.executable[0]).toMatchObject({ x: 10, y: 5, kind: 'claim' });
    expect(plan.skipped).toHaveLength(1);
    expect(plan.skipped[0]).toMatchObject({ x: 10, y: 6 });
  });

  it('領土0勢力の最初の空き地ステップは evaluateLiveBatchStep で飛び地スキップされず送信される', () => {
    const firstStep = {
      key: 5 * 10 + 5,
      x: 5,
      y: 5,
      kind: 'claim' as const,
      colorId: 1,
      costAp: 1,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
      isEnclave: false,
      targetFactionId: 0,
      needsWarConfirm: false,
      order: 1,
    };
    const decision = evaluateLiveBatchStep(
      firstStep,
      {
        terrain: 1,
        factionId: 0,
        colorId: 0,
        layers: 0,
        isCore: false,
        adjacent: false,
      },
      {
        mode: 0,
        recolorTargetColorId: 1,
        myFactionId: 1,
        maxLayers: 10,
        costConfig: DEFAULT_COST_CONFIG,
        warFactionIds: new Set(),
        approvedWarFactionIds: new Set(),
        hasPendingBatchAdjacent: false,
        hasAnyTerritory: false,
      }
    );
    expect(decision).toEqual({ action: 'send', confirmWar: false, expectedCostAp: 1 });
  });

  it('敵の最後の中核を奪うと旧中核履歴が消え、連結昇格で枠を使い切る', () => {
    const size = 30;
    const buf = createLandBoard(size);
    setCell(buf, size, 0, 10, { factionId: 1, layers: 1, isCore: true });
    for (let y = 4; y <= 9; y++) setCell(buf, size, 0, y, { land: false });
    for (let x = 0; x <= 19; x++) setCell(buf, size, x, 4, { land: false });
    setCell(buf, size, 1, 5, { factionId: 1, layers: 1, oldCoreFaction: 2, oldCoreTtl: 5 });
    setCell(buf, size, 2, 5, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 3, 5, { oldCoreFaction: 1, oldCoreTtl: 5 });
    const plan = planMultiSelectExecution(
      buf,
      size,
      [2, 3, 4, 19].map((x) => ({ x, y: 5 })),
      baseParams({ warFactionIds: new Set([2]), initialCoreRemaining: 2, availableAp: 5 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable[1].expectedNewCoreCoords).toEqual([
      { x: 3, y: 5 }, { x: 2, y: 5 }, { x: 1, y: 5 },
    ]);
    expect(plan.executable[2].expectedNewCoreCoords).toBeUndefined();
    expect(plan.executable[3].coreDistanceAddedAp).toBe(1);
    expect(plan.totalCostAp).toBe(6);
    expect(plan.insufficientAp).toBe(true);
  });

  it('複数の中核を失って滅亡すると残りの選択領土は空き地として中核化できる', () => {
    const size = 12;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 5, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 2, 5, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 3, 5, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 4, 5, { factionId: 2, layers: 5 });
    setCell(buf, size, 5, 5, { factionId: 1, layers: 1, isCore: true });
    const plan = planMultiSelectExecution(
      buf,
      size,
      [2, 3, 4].map((x) => ({ x, y: 5 })),
      baseParams({ initialCoreRemaining: 3 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.map((step) => step.kind)).toEqual(['capture_core', 'capture_core', 'claim']);
    expect(plan.executable[2]).toMatchObject({
      costAp: 1, targetFactionId: 0, needsWarConfirm: false,
      expectedNewCoreCoords: [{ x: 4, y: 5 }, { x: 3, y: 5 }, { x: 2, y: 5 }],
    });
    expect(plan.withoutWar?.executable).toHaveLength(0);
  });

  it('oldCoreTtlTicks=0 時は敵中核奪取セルも隣接中核昇格の波及で仮想昇格し後続距離コストを正しく見積もる', () => {
    const size = 12;
    const buf = createLandBoard(size);
    // 勢力1の本拠中核 (0,10)（遠い）、勢力1の通常領土 (1,5)、勢力2の中核 (2,5)、
    // 勢力1の旧中核跡空き地 (3,5) を配置
    setCell(buf, size, 0, 10, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 1, 5, { factionId: 1, layers: 1, isCore: false });
    setCell(buf, size, 2, 5, { factionId: 2, layers: 1, isCore: true });
    // 奪取後も勢力2が存続するため、履歴が残るかどうかは保持期間だけで決まる。
    setCell(buf, size, 10, 10, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 3, 5, {
      factionId: 0,
      layers: 0,
      isCore: false,
      oldCoreFaction: 1,
      oldCoreTtl: 5,
    });
    const cfg = {
      ...DEFAULT_COST_CONFIG,
      core_distance_threshold: 1,
      core_distance_rate: 1.0,
      enemy_core_multiplier: 1.0,
    };
    const common = baseParams({
      costConfig: cfg,
      warFactionIds: new Set([2]),
      allWarPairs: [[1, 2]],
      initialCoreRemaining: 2,
      availableAp: 30,
    });
    const targets = [
      { x: 2, y: 5 }, // (1,5) に隣接する敵中核を奪取
      { x: 3, y: 5 }, // (2,5) 奪取後に到達する旧中核跡を奪還 → 波及昇格が発動
      { x: 4, y: 5 }, // initialCoreRemaining の残数次第で昇格可否が変わる
      { x: 5, y: 5 }, // (4,5) が昇格したなら距離1、していなければ距離2
    ];
    // oldCoreTtlTicks=0: (3,5) 奪還時に (2,5) へ波及昇格して残り枠1を消費 → (4,5) は昇格せず (5,5) は距離2
    const planZero = planMultiSelectExecution(
      buf,
      size,
      targets,
      { ...common, oldCoreTtlTicks: 0 },
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid),
      (x, y) => Math.max(Math.abs(x - 0), Math.abs(y - 10))
    );
    expect(planZero.executable).toHaveLength(4);
    const step5Zero = planZero.executable.find((s) => s.x === 5 && s.y === 5);
    expect(step5Zero?.coreDistance).toBe(2);
    expect(step5Zero?.coreDistanceAddedAp).toBeGreaterThan(0);

    // oldCoreTtlTicks=10: (2,5) は敵旧中核跡扱いとなり波及昇格しない → 残り枠1で (4,5) が昇格し (5,5) は距離1
    const planPositive = planMultiSelectExecution(
      buf,
      size,
      targets,
      { ...common, oldCoreTtlTicks: 10 },
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid),
      (x, y) => Math.max(Math.abs(x - 0), Math.abs(y - 10))
    );
    const step5Pos = planPositive.executable.find((s) => s.x === 5 && s.y === 5);
    expect(step5Pos?.coreDistance).toBe(0);
    expect(step5Pos?.coreDistanceAddedAp).toBe(0);
  });

  it('包囲割引の連続バッチ端数繰り越し残高を見積もりに反映し、残高未取得時は概算フラグを立てる', () => {
    const size = 10;
    const buf = createLandBoard(size);
    // (5,5) に敵2（3層、基礎コスト 3 AP）を置き、周囲8近傍を自勢力1で完全包囲する
    setCell(buf, size, 5, 5, { factionId: 2, layers: 3, isCore: false });
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setCell(buf, size, 5 + dx, 5 + dy, { factionId: 1, layers: 1, isCore: dx === -1 && dy === 0 });
      }
    }
    const common = baseParams({
      myFactionId: 1,
      warFactionIds: new Set([2]),
      allWarPairs: [[1, 2]],
      encirclementCaptureTicks: 0,
      costConfig: {
        ...DEFAULT_COST_CONFIG,
        encirclement_attack_discount_pct: 25,
      },
      availableAp: 100,
    });

    // 繰越残高 0 の場合: 3 * 0.75 = 2.25 → 四捨五入 2 AP（端数 25 が次バッチへ繰越）
    const planNoDebt = planMultiSelectExecution(
      buf,
      size,
      [{ x: 5, y: 5 }],
      { ...common, initialDiscountDebtX100: 0, discountDebtKnown: true },
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planNoDebt.totalCostAp).toBe(2);
    expect(planNoDebt.discountEstimateApprox).toBeUndefined();

    // 繰越残高 25 の場合: (25 + 225) / 100 = 2.50 → 四捨五入 3 AP
    const planWithDebt = planMultiSelectExecution(
      buf,
      size,
      [{ x: 5, y: 5 }],
      { ...common, initialDiscountDebtX100: 25, discountDebtKnown: true },
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planWithDebt.totalCostAp).toBe(3);
    expect(planWithDebt.discountEstimateApprox).toBeUndefined();

    // 残高未取得時は概算フラグが立つ
    const planUnknown = planMultiSelectExecution(
      buf,
      size,
      [{ x: 5, y: 5 }],
      { ...common, initialDiscountDebtX100: 0, discountDebtKnown: false },
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(planUnknown.discountEstimateApprox).toBe(true);
  });

  it('先行手の開戦を次手の包囲割引へ反映しつつ開戦対象と開戦なし案を維持する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    // 勢力1の中核と包囲リング: (2,2) と (3,2) は勢力2の孤立占領地、周囲8近傍はすべて勢力1
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 4; x++) {
        setCell(buf, size, x, y, { factionId: 1, layers: 1 });
      }
    }
    setCell(buf, size, 2, 2, { factionId: 2, layers: 5 });
    setCell(buf, size, 3, 2, { factionId: 2, layers: 5 });
    // 勢力2の中核は遠くに配置（滅亡させない）
    setCell(buf, size, 8, 8, { factionId: 2, layers: 1, isCore: true });
    // 開戦なし案で残る空き地 (0,1)
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 2, y: 2 },
        { x: 3, y: 2 },
        { x: 0, y: 1 },
      ],
      baseParams({
        canDeclareWar: true,
        warFactionIds: new Set(),
        allWarPairs: [],
        encirclementCaptureTicks: 0,
        availableAp: 100,
        costConfig: {
          ...DEFAULT_COST_CONFIG,
          claim_cost: 1,
          enemy_normal_multiplier: 1.0,
          core_distance_rate: 0,
          encirclement_attack_discount_pct: 50,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const step1 = plan.executable.find((s) => s.x === 2 && s.y === 2)!;
    const step2 = plan.executable.find((s) => s.x === 3 && s.y === 2)!;
    // 1手目は開戦前のため包囲割引なし(5 AP)、2手目は開戦済みとなり包囲割引あり(50%引)
    expect(step1.encirclementBonusPct).toBeUndefined();
    expect(step1.costAp).toBe(5);
    expect(step2.encirclementBonusPct).toBeGreaterThan(0);
    expect(step2.costAp).toBeLessThan(5);
    expect(plan.warTargets).toHaveLength(1);
    expect(plan.warTargets[0].factionId).toBe(2);
    expect(plan.warTargets[0].cellCount).toBe(2);
    // 開戦なし案は維持され、空き地(0,1)のみ実行対象になる
    expect(plan.withoutWar?.executable.map((s) => [s.x, s.y])).toEqual([[0, 1]]);
  });

  it('先行手の滅亡で未選択の旧領土も中立扱いとなり次手の包囲判定に反映される', () => {
    const size = 10;
    const buf = createLandBoard(size);
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });
    // 勢力3の唯一の中核 (1,0) と未選択領土 (3,2)
    setCell(buf, size, 1, 0, { factionId: 3, layers: 1, isCore: true });
    // 勢力2の孤立占領地 (2,2): 周囲は勢力1だが (3,2) だけ勢力3の未選択領土
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 1, layers: 1 });
      }
    }
    setCell(buf, size, 2, 2, { factionId: 2, layers: 5 });
    setCell(buf, size, 3, 2, { factionId: 3, layers: 1 });
    setCell(buf, size, 8, 8, { factionId: 2, layers: 1, isCore: true });

    // (1,0) で勢力3を滅亡させると未選択の (3,2) も中立になり、(2,2) は非包囲になる
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 0 },
        { x: 2, y: 2 },
      ],
      baseParams({
        warFactionIds: new Set([2, 3]),
        allWarPairs: [
          [1, 2],
          [1, 3],
          [2, 3],
        ],
        encirclementCaptureTicks: 0,
        availableAp: 100,
        costConfig: {
          ...DEFAULT_COST_CONFIG,
          claim_cost: 1,
          enemy_normal_multiplier: 1.0,
          core_distance_rate: 0,
          encirclement_attack_discount_pct: 50,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const step2 = plan.executable.find((s) => s.x === 2 && s.y === 2)!;
    expect(step2.encirclementBonusPct).toBeUndefined();
    expect(step2.costAp).toBe(5);
  });

  it('同盟国が先に敵の中核への連絡路を奪うと、次の攻撃に包囲割引を適用する', () => {
    const size = 7;
    const buf = createLandBoard(size);
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 3, layers: 1, isCore: x === 1 && y === 1 });
      }
    }
    setCell(buf, size, 2, 2, { factionId: 2, layers: 6 });
    setCell(buf, size, 3, 2, { factionId: 2, layers: 1 });
    setCell(buf, size, 4, 2, { factionId: 2, layers: 1, isCore: true });
    const plan = planMultiSelectExecution(
      buf, size, [{ x: 3, y: 2 }, { x: 2, y: 2 }],
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2], [3, 2]],
        support: { allies: { 0: [3], 2: [3] }, invitations: [] },
        encirclementCaptureTicks: 0,
        costConfig: {
          ...DEFAULT_COST_CONFIG, claim_cost: 1, enemy_normal_multiplier: 1,
          core_distance_rate: 0, encirclement_attack_discount_pct: 50,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable[0]).toMatchObject({ x: 3, y: 2, supportOwner: 3 });
    expect(plan.executable[1]).toMatchObject({ x: 2, y: 2, encirclementBonusPct: 50, costAp: 3 });
  });

  it('先行手で取得した同盟国が次の相手と交戦していなければ包囲に数えない', () => {
    const size = 7;
    const buf = createLandBoard(size);
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: x === 1 ? 1 : 5, layers: 1 });
      }
    }
    setCell(buf, size, 2, 2, { factionId: 4, layers: 6 });
    setCell(buf, size, 3, 2, { factionId: 2, layers: 1 });
    setCell(buf, size, 4, 2, { factionId: 3, layers: 1, isCore: true });
    setCell(buf, size, 5, 2, { factionId: 2, layers: 1, isCore: true });
    const plan = planMultiSelectExecution(
      buf, size, [{ x: 3, y: 2 }, { x: 2, y: 2 }],
      baseParams({
        warFactionIds: new Set([2, 4]),
        allWarPairs: [[1, 2], [3, 2], [1, 4], [5, 4], [2, 4]],
        support: { allies: { 0: [3], 2: [3] }, invitations: [] },
        encirclementCaptureTicks: 0,
        costConfig: {
          ...DEFAULT_COST_CONFIG, claim_cost: 1, enemy_normal_multiplier: 1,
          core_distance_rate: 0, encirclement_attack_discount_pct: 50,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable[0]).toMatchObject({ x: 3, y: 2, supportOwner: 3 });
    expect(plan.executable[1]).toMatchObject({ x: 2, y: 2, costAp: 6 });
  });

  it.each([
    { attacker: 1, reason: '参戦同盟が滅亡する' },
    { attacker: 4, reason: '同盟国が敵側の補給港だけを奪う' },
  ])('先行手で海路補給が途絶し次手で包囲割引が有効になる場合 — $reason', ({ attacker }) => {
    const size = 10;
    const buf = createLandBoard(size);
    // y=5 を海にし、勢力2の沿岸(2,4) と 勢力3の沿岸中核(6,6) が同じ海に面する構成
    for (let x = 0; x < size; x++) {
      setCell(buf, size, x, 5, { land: false });
    }
    setCell(buf, size, 5, 6, { factionId: attacker, layers: 1, isCore: true });
    // 勢力3の唯一の発進港(6,6)から勢力2へ海路補給を提供する
    setCell(buf, size, 6, 6, { factionId: 3, layers: 1, isCore: true });
    if (attacker === 4) setCell(buf, size, 8, 8, { factionId: 3, layers: 1, isCore: true });
    // 勢力2の沿岸孤立占領地(2,4)の陸側周囲はすべて勢力1
    for (let y = 3; y <= 4; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, size, x, y, { factionId: 1, layers: 1 });
      }
    }
    setCell(buf, size, 2, 4, { factionId: 2, layers: 5 });
    // 勢力2の中核は内陸に配置（海港なし）
    setCell(buf, size, 8, 1, { factionId: 2, layers: 1, isCore: true });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 6, y: 6 },
        { x: 2, y: 4 },
      ],
      baseParams({
        warFactionIds: new Set([2, 3]),
        allWarPairs: attacker === 4 ? [[1, 2], [1, 3], [4, 3]] : [[1, 2], [1, 3]],
        support: attacker === 4 ? { allies: { 0: [4], 3: [4] }, invitations: [] } : undefined,
        seaSupplySupport: { '2:1': [3] },
        encirclementCaptureTicks: 0,
        availableAp: 100,
        costConfig: {
          ...DEFAULT_COST_CONFIG,
          claim_cost: 1,
          enemy_normal_multiplier: 1.0,
          core_distance_rate: 0,
          encirclement_attack_discount_pct: 50,
        },
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable[0].supportOwner ?? 1).toBe(attacker);
    const step2 = plan.executable.find((s) => s.x === 2 && s.y === 4)!;
    expect(step2.encirclementBonusPct).toBeGreaterThan(0);
    expect(step2.costAp).toBeLessThan(5);
  });

  it('開戦後の一括見積もりで防衛同盟の自動参戦による海上補給を反映し、停戦・既存別戦役は除外する', () => {
    const size = 10;
    const buf = createLandBoard(size);
    // 海域 (y=5..8, x=1..4)
    for (let y = 5; y <= 8; y++) {
      for (let x = 1; x <= 4; x++) {
        setCell(buf, size, x, y, { land: false });
      }
    }
    // 勢力1の領土で勢力2の2マス ((1,4), (2,4)) を陸側から完全に囲む
    setCell(buf, size, 0, 3, { factionId: 1, layers: 1, isCore: true });
    for (const [x, y] of [
      [0, 4],
      [1, 3],
      [2, 3],
      [3, 3],
      [3, 4],
    ]) {
      setCell(buf, size, x, y, { factionId: 1, layers: 1 });
    }
    // 勢力2: (1,4) 1層 (初撃で開戦), (2,4) 5層 (沿岸・後続手), 中核は内陸 (8,1)（自港なし）
    setCell(buf, size, 1, 4, { factionId: 2, layers: 1 });
    setCell(buf, size, 2, 4, { factionId: 2, layers: 5 });
    setCell(buf, size, 8, 1, { factionId: 2, layers: 1, isCore: true });

    // 防衛同盟員 勢力3: 同じ海域に面した中核港 (5,6) を持つ
    setCell(buf, size, 5, 6, { factionId: 3, layers: 1, isCore: true });

    const commonCost = {
      ...DEFAULT_COST_CONFIG,
      claim_cost: 1,
      enemy_normal_multiplier: 1.0,
      core_distance_rate: 0,
      encirclement_attack_discount_pct: 50,
    };

    // 1) 勢力2・3が同盟で、停戦も既存戦争もない場合: 初撃開戦で勢力3が自動参戦し、
    //    勢力3の港(5,6)から海上補給が通るため後続(2,4)は包囲割引なし（5 AP）
    const planWithAutoJoin = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 4 },
        { x: 2, y: 4 },
      ],
      baseParams({
        warFactionIds: new Set(),
        allWarPairs: [],
        allianceGroups: [[2, 3]],
        encirclementCaptureTicks: 0,
        availableAp: 100,
        costConfig: commonCost,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const step2Auto = planWithAutoJoin.executable.find((s) => s.x === 2 && s.y === 4)!;
    expect(step2Auto.encirclementBonusPct ?? 0).toBe(0);
    expect(step2Auto.costAp).toBe(5);

    // 2) 防衛同盟員(勢力3)と停戦中の場合: 自動参戦せず海上補給が通らないため包囲割引が効く
    const planWithTruce = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 4 },
        { x: 2, y: 4 },
      ],
      baseParams({
        warFactionIds: new Set(),
        allWarPairs: [],
        allianceGroups: [[2, 3]],
        truceFactionTicks: new Map([[3, 5]]),
        encirclementCaptureTicks: 0,
        availableAp: 100,
        costConfig: commonCost,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const step2Truce = planWithTruce.executable.find((s) => s.x === 2 && s.y === 4)!;
    expect(step2Truce.encirclementBonusPct).toBe(50);
    expect(step2Truce.costAp).toBeLessThan(5);

    // 3) 防衛同盟員(勢力3)が既に別戦役で勢力1と交戦中の場合: ON CONFLICT DO NOTHING で合流しないため包囲割引が効く
    const planSeparateWar = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 4 },
        { x: 2, y: 4 },
      ],
      baseParams({
        warFactionIds: new Set([3]),
        allWarPairs: [[1, 3]],
        allianceGroups: [[2, 3]],
        encirclementCaptureTicks: 0,
        availableAp: 100,
        costConfig: commonCost,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const step2Separate = planSeparateWar.executable.find((s) => s.x === 2 && s.y === 4)!;
    expect(step2Separate.encirclementBonusPct).toBe(50);
    expect(step2Separate.costAp).toBeLessThan(5);

    // 4) 開戦しないプラン（既に交戦中・seaSupplySupport なし）は allianceGroups のみでは変わらない
    const planAlreadyAtWar = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 4 },
        { x: 2, y: 4 },
      ],
      baseParams({
        warFactionIds: new Set([2]),
        allWarPairs: [[1, 2]],
        allianceGroups: [[2, 3]],
        encirclementCaptureTicks: 0,
        availableAp: 100,
        costConfig: commonCost,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    const step2Already = planAlreadyAtWar.executable.find((s) => s.x === 2 && s.y === 4)!;
    expect(step2Already.encirclementBonusPct).toBe(50);
    expect(step2Already.costAp).toBeLessThan(5);
  });

  it('mode=2 (開発) で線形AP計算・目標到達済み判定・展開ステップ・ライブ評価が正しく動作する', () => {
    const size = 6;
    const buf = createLandBoard(size);
    const devCells = new Uint8Array(size * size);
    // (1,1) 自勢力中核 dev=2, (2,1) 自勢力中核 dev=4, (3,1) 敵勢力, (4,1) 海
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1, isCore: true });
    devCells[1 * size + 1] = 2;
    setCell(buf, size, 2, 1, { factionId: 1, layers: 1, isCore: true });
    devCells[1 * size + 2] = 4;
    setCell(buf, size, 3, 1, { factionId: 2, layers: 1 });
    setCell(buf, size, 4, 1, { land: false });

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 1, y: 1 },
        { x: 2, y: 1 },
        { x: 3, y: 1 },
        { x: 4, y: 1 },
      ],
      {
        myFactionId: 1,
        mode: 2,
        selectedColorId: 0,
        warFactionIds: new Set(),
        canDeclareWar: true,
        canRecolor: true,
        phase: 'active',
        maxDevelopment: 5,
        devCells,
        targetLayers: 4,
        availableAp: 1000,
      },
      () => 0
    );
    expect(plan.executable.length).toBe(1);
    expect(plan.executable[0].x).toBe(1);
    expect(plan.executable[0].kind).toBe('develop');
    // 2 -> 3 (200 AP) + 3 -> 4 (300 AP) = 500 AP
    expect(plan.totalCostAp).toBe(500);
    expect(plan.totalActionCount).toBe(2);
    expect(plan.alreadySatisfied?.length).toBe(1);
    expect(plan.skipped.length).toBe(2);

    const steps = buildMultiSelectExecutionSteps(plan.executable, 4);
    expect(steps.map((s) => [s.stepTargetLayer, s.stepCostAp])).toEqual([
      [3, 200],
      [4, 300],
    ]);

    const dSend = evaluateLiveBatchStep(
      plan.executable[0],
      { terrain: 1, colorId: 1, layers: 1, isCore: true, factionId: 1, adjacent: true },
      {
        mode: 2,
        recolorTargetColorId: 0,
        myFactionId: 1,
        maxLayers: 100,
        maxDevelopment: 5,
        liveDev: 2,
        targetLayers: 4,
        warFactionIds: new Set(),
        approvedWarFactionIds: new Set(),
        hasPendingBatchAdjacent: false,
      }
    );
    expect(dSend).toEqual({ action: 'send', confirmWar: false, expectedCostAp: 200 });
  });

  it('一括開発の +1 モードは確認時の実開発度から目標を固定し塗り層と混同しない', () => {
    const devItem = {
      x: 1,
      y: 2,
      key: 201,
      kind: 'develop' as const,
      isEnclave: false,
      targetFactionId: 1,
      startLayers: 3,
      costAp: 300,
      firstStepCostAp: 300,
      baseCostAp: 300,
      coreDistance: 0,
      coreDistanceAddedAp: 0,
      colorId: null,
      needsWarConfirm: false,
      order: 0,
    };
    const steps = buildMultiSelectExecutionSteps([devItem], null);
    expect(steps).toHaveLength(1);
    expect(steps[0].stepTargetLayer).toBe(4);
    expect(steps[0].finalTargetLayer).toBe(4);

    // 塗り1層だが他人の先行開発で開発度4に到達済みなら目標4に対してスキップ・解除
    const dAlready = evaluateLiveBatchStep(
      devItem,
      { terrain: 1, colorId: 1, layers: 1, isCore: true, factionId: 1, adjacent: true },
      {
        mode: 2,
        recolorTargetColorId: 0,
        myFactionId: 1,
        maxLayers: 100,
        maxDevelopment: 5,
        liveDev: 4,
        targetLayers: steps[0].finalTargetLayer,
        warFactionIds: new Set(),
        approvedWarFactionIds: new Set(),
        hasPendingBatchAdjacent: false,
      }
    );
    expect(dAlready).toEqual({
      action: 'skip',
      removeSelection: true,
      reason: '目標開発度4に到達済みです',
    });

    // 1→4 の展開で全ステップが目標 4 を保持する
    const steps1to4 = buildMultiSelectExecutionSteps([{ ...devItem, startLayers: 1, costAp: 600, firstStepCostAp: 100 }], 4);
    expect(steps1to4.map((s) => [s.stepTargetLayer, s.finalTargetLayer, s.stepCostAp])).toEqual([
      [2, 4, 100],
      [3, 4, 200],
      [4, 4, 300],
    ]);
  });

  it('色変更と開発で重複座標・範囲外・実行不可・達成済みが混在しても順序と見積もりを維持する', () => {
    const size = 6;
    const buf = createLandBoard(size);
    const devCells = new Uint8Array(size * size);

    // 色変更: (3,1)と(1,1)が対象、(2,1)は同色、(4,1)は他勢力、(5,1)は海域、(1,1)は重複
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1, colorId: 2, isCore: true });
    devCells[1 * size + 1] = 1;
    setCell(buf, size, 2, 1, { factionId: 1, layers: 1, colorId: 5, isCore: true });
    devCells[1 * size + 2] = 4;
    setCell(buf, size, 3, 1, { factionId: 1, layers: 1, colorId: 3, isCore: true });
    devCells[1 * size + 3] = 2;
    setCell(buf, size, 4, 1, { factionId: 2, layers: 1, colorId: 1 });
    setCell(buf, size, 5, 1, { land: false });
    // 非中核自領土 (0,1)
    setCell(buf, size, 0, 1, { factionId: 1, layers: 1, colorId: 1, isCore: false });

    const mixedSelection: MultiSelectCell[] = [
      { x: 3, y: 1 },
      { x: -1, y: 0 },
      { x: 1, y: 1 },
      { x: 3, y: 1 }, // 重複
      { x: 2, y: 1 },
      { x: 0, y: 1 },
      { x: 4, y: 1 },
      { x: 5, y: 1 },
    ];

    const recolorPlan = planMultiSelectExecution(
      buf,
      size,
      mixedSelection,
      baseParams({ mode: 1, selectedColorId: 5, availableAp: 0 }),
      () => -1
    );
    expect(recolorPlan.executable.map((e) => [e.x, e.y, e.order])).toEqual([
      [3, 1, 1],
      [1, 1, 2],
      [0, 1, 3],
    ]);
    expect(recolorPlan.totalCostAp).toBe(0);
    expect(recolorPlan.totalActionCount).toBe(3);
    expect(recolorPlan.counts).toEqual({ claim: 0, reinforce: 0, capture: 0, recolor: 3 });
    expect(recolorPlan.skipped.map((s) => [s.x, s.y, s.reason])).toEqual([
      [-1, 0, '盤面範囲外です'],
      [2, 1, '現在と同じ色です'],
      [4, 1, '自勢力のマスのみ色変更可能です'],
      [5, 1, '海域'],
    ]);

    const developPlan = planMultiSelectExecution(
      buf,
      size,
      mixedSelection,
      baseParams({
        mode: 2,
        selectedColorId: 0,
        maxDevelopment: 5,
        devCells,
        targetLayers: 4,
        availableAp: 500,
      }),
      () => 0
    );
    expect(developPlan.executable.map((e) => [e.x, e.y, e.order, e.startLayers, e.targetLayers, e.costAp])).toEqual([
      [3, 1, 1, 2, 4, 500],
      [1, 1, 2, 1, 4, 600],
    ]);
    expect(developPlan.totalCostAp).toBe(1100);
    expect(developPlan.totalActionCount).toBe(5);
    expect(developPlan.insufficientAp).toBe(true);
    expect(developPlan.counts.develop).toBe(2);
    expect(developPlan.alreadySatisfied).toEqual([
      { x: 2, y: 1, key: cellKey(2, 1, size), layers: 4 },
    ]);
    expect(developPlan.skipped.map((s) => [s.x, s.y, s.reason])).toEqual([
      [-1, 0, '盤面範囲外です'],
      [0, 1, '中核マスのみ開発できます'],
      [4, 1, '自勢力のマスのみ開発可能です'],
      [5, 1, '海域'],
    ]);
    const steps = buildMultiSelectExecutionSteps(developPlan.executable, developPlan.targetLayers);
    expect(steps.map((s) => [s.x, s.y, s.stepTargetLayer, s.stepCostAp])).toEqual([
      [1, 1, 2, 100],
      [3, 1, 3, 200],
      [1, 1, 3, 200],
      [3, 1, 4, 300],
      [1, 1, 4, 300],
    ]);
  });
});
