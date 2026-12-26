import { beginMapDevelopment, developmentSynced, noteMapDevelopment } from '../renderer/mapDevelopment';
import { describe, expect, it } from 'vitest';
import { createEncirclementScanCache } from './encirclement';
import {
  buildMultiSelectExecutionSteps,
  cellKey,
  DEFAULT_COST_CONFIG,
  ENEMY_REQUIRES_ADJACENCY_REASON,
  evaluateLiveBatchStep,
  MultiSelectCell,
  planMultiSelectExecution,
  scanNearestCoreChebyshevDistWithCutoff,
} from './multiPaint';
import { CELL_BYTES } from './protocol';
import { baseParams, createLandBoard, naiveNearestOwnedDist, setCell } from './multiPaint.testHelpers';

describe('multiPaint (encirclement, overseas & develop)', () => {
  it('混在による解囲後、同じ一括操作で再包囲しても経過を再使用しない', () => {
    for (const mixed of [true, false]) {
      const size = 12;
      const buf = createLandBoard(size);
      setCell(buf, size, 0, 0, { factionId: 2, layers: 10 });
      setCell(buf, size, 1, 1, { land: false });
      for (const [x, y] of [[1, 0], [0, 1]]) setCell(buf, size, x, y, { factionId: 3, layers: 1 });
      for (const [x, y] of [[2, 0], [0, 2]]) setCell(buf, size, x, y, { factionId: 1, layers: 1, isCore: true });
      setCell(buf, size, 8, 8, { factionId: 3, layers: 1, isCore: true });
      const plan = planMultiSelectExecution(buf, size, [{ x: 1, y: 0 }, { x: 0, y: 1 }, { x: 0, y: 0 }],
        baseParams({ warFactionIds: new Set([2, 3]), allWarPairs: [[1, 2], [2, 3], [1, 3]],
          supplyCutAbandonTicks: mixed ? 0 : 10, encirclementCaptureTicks: 5,
          encirclementTicksMap: new Map([[0, { ownerFactionId: 2, ticks: 4 }]]) }),
        (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid));
      expect(plan.executable.map(e => [e.x, e.y])).toEqual([[1, 0], [0, 1], [0, 0]]);
      expect(plan.executable[2].costAp).toBe(mixed ? 10 : 6);
      const live = evaluateLiveBatchStep(plan.executable[2], {
        terrain: 1, colorId: 2, layers: 10, isCore: false, factionId: 2,
        adjacent: true, adjacentCore: false,
      }, {
        mode: 0, recolorTargetColorId: 1, myFactionId: 1, maxLayers: 10,
        costConfig: DEFAULT_COST_CONFIG, warFactionIds: new Set([2, 3]),
        approvedWarFactionIds: new Set(), hasPendingBatchAdjacent: false,
        isEncircled: true, encirclementCaptureTicks: 5, encirclementElapsedTicks: mixed ? 0 : 4,
      });
      expect(live).toMatchObject({ action: 'send', expectedCostAp: mixed ? 10 : 6 });
    }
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
    // 勢力1の包囲リングのうち1マスを中核にして、包囲側からの補給を成立させる
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setCell(buf, size, 10 + dx, 12 + dy, {
          factionId: 1,
          layers: 1,
          isCore: dx === -1 && dy === -1,
        });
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
    // 本土に勢力1の沿岸 P=(10, 20)（非中核・T から距離 10）と中核 C2=(2, 20)（P から距離 8）を陸続きで配置
    for (let x = 2; x <= 10; x++) {
      setLand(x, 20, 1, 1, x === 2);
    }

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
    // 勢力1の中核と包囲の7方向を配置し、(6,5) の空き地だけ空けておく（包囲リングの1マスを中核にして補給を通す）
    setCell(buf, size, 1, 1, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 10, 10, { factionId: 2, layers: 1, isCore: true });
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if ((dx === 0 && dy === 0) || (dx === 1 && dy === 0)) continue;
        setCell(buf, size, 5 + dx, 5 + dy, {
          factionId: 1,
          layers: 1,
          isCore: dx === -1 && dy === -1,
        });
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
    // (0,5) の中核から陸続きに (1,5) を配置し、補給が通った状態で (2,5) 敵中核へ隣接させる
    setCell(buf, size, 0, 5, { factionId: 1, layers: 1, isCore: true });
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
    // 2 -> 3 (100 AP) + 3 -> 4 (150 AP) = 250 AP
    expect(plan.totalCostAp).toBe(250);
    expect(plan.totalActionCount).toBe(2);
    expect(plan.alreadySatisfied?.length).toBe(1);
    expect(plan.skipped.length).toBe(2);

    const steps = buildMultiSelectExecutionSteps(plan.executable, 4);
    expect(steps.map((s) => [s.stepTargetLayer, s.stepCostAp])).toEqual([
      [3, 100],
      [4, 150],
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
    expect(dSend).toEqual({ action: 'send', confirmWar: false, expectedCostAp: 100 });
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
    const steps1to4 = buildMultiSelectExecutionSteps([{ ...devItem, startLayers: 1, costAp: 300, firstStepCostAp: 50 }], 4);
    expect(steps1to4.map((s) => [s.stepTargetLayer, s.finalTargetLayer, s.stepCostAp])).toEqual([
      [2, 4, 50],
      [3, 4, 100],
      [4, 4, 150],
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
      [3, 1, 1, 2, 4, 250],
      [1, 1, 2, 1, 4, 300],
    ]);
    expect(developPlan.totalCostAp).toBe(550);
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
      [1, 1, 2, 50],
      [3, 1, 3, 100],
      [1, 1, 3, 100],
      [3, 1, 4, 150],
      [1, 1, 4, 150],
    ]);
  });

  it('孤立自領への重ね塗り・隣接空き地・隣接敵地は塗れず、繋ぐマスがあれば補給できる順に並べて塗る', () => {
    const size = 20;
    const buf = createLandBoard(size);
    // 勢力1の中核 (2, 5)
    setCell(buf, size, 2, 5, { factionId: 1, layers: 1, isCore: true });
    // 孤立自領 (4, 5)（(3, 5) が空き地で分断されている）
    setCell(buf, size, 4, 5, { factionId: 1, layers: 1, isCore: false });
    // 孤立自領の隣の敵地 (5, 5)
    setCell(buf, size, 5, 5, { factionId: 2, layers: 1, isCore: false });
    setCell(buf, size, 18, 18, { factionId: 2, layers: 1, isCore: true });

    // 1. 繋ぐマス (3, 5) を含まない場合は、孤立自領・その隣の空き地・敵地・遠方空き地がすべて除外される
    const blockedPlan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 4, y: 5 }, // 孤立自領（重ね塗り）
        { x: 4, y: 6 }, // 孤立自領に隣接する空き地
        { x: 5, y: 5 }, // 孤立自領に隣接する敵地
        { x: 10, y: 10 }, // 完全に離れた内陸空き地
      ],
      baseParams({ warFactionIds: new Set([2]), availableAp: 20 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(blockedPlan.executable).toHaveLength(0);
    expect(blockedPlan.skipped).toHaveLength(4);

    // 2. 繋ぐマス (3, 5) を末尾に含めて複数選択した場合、補給できる順に並べ替えてすべて実行可能になる
    const rescuePlan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 5, y: 5 }, // 孤立自領の隣の敵地
        { x: 4, y: 6 }, // 孤立自領の隣の空き地
        { x: 4, y: 5 }, // 孤立自領の重ね塗り
        { x: 3, y: 5 }, // 中核と孤立自領を繋ぐ空き地（これだけ初期状態で補給可能）
        { x: 15, y: 15 }, // 最後まで補給が届かない空き地
      ],
      baseParams({ warFactionIds: new Set([2]), availableAp: 20 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    // まず繋ぐマス (3, 5) が選ばれ、その後は補給が通った残り3マスが元の選択順で塗られる
    expect(rescuePlan.executable[0]).toMatchObject({ x: 3, y: 5 });
    expect(rescuePlan.executable.map((e) => [e.x, e.y])).toEqual([
      [3, 5],
      [5, 5],
      [4, 6],
      [4, 5],
    ]);
    expect(rescuePlan.reorderedForAdjacency).toBe(true);
    expect(rescuePlan.skipped).toHaveLength(1);
    expect(rescuePlan.skipped[0]).toMatchObject({ x: 15, y: 15 });
  });

  it('海越えの敵地奪取で孤立沿岸は発進港として使えず、有効港のみを最近接比較する', () => {
    const size = 20;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    const setLand = (x: number, y: number, factionId = 0, layers = 0, isCore = false) => {
      const off = (y * size + x) * CELL_BYTES;
      buf[off] = 1;
      buf[off + 1] = factionId;
      buf[off + 2] = layers;
      buf[off + 3] = isCore ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    };
    // 海で隔てた2つの島
    for (let y = 2; y <= 6; y++) {
      for (let x = 2; x <= 4; x++) setLand(x, y);
      for (let x = 8; x <= 10; x++) setLand(x, y);
    }
    // 勢力1の中核 (15, 15) を全海盤面上に直接置く場合は正規港となり、対岸 (8, 4) を奪取可能
    setLand(15, 15, 1, 1, true);
    setLand(4, 4, 1, 1, false);
    setLand(8, 4, 2, 1, false);
    setLand(10, 4, 2, 1, true);

    const allowedWhenCoreOnSea = planMultiSelectExecution(
      buf,
      size,
      [{ x: 8, y: 4 }],
      baseParams({ warFactionIds: new Set([2]), availableAp: 20 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(allowedWhenCoreOnSea.executable).toHaveLength(1);
    expect(allowedWhenCoreOnSea.executable[0]).toMatchObject({ x: 8, y: 4, isEnclave: true });

    // (15, 15) の四近傍を中立陸地で囲んで内陸化すると、正規港がなく孤立沿岸 (4, 4) も使えないため不可
    for (const [nx, ny] of [
      [14, 15],
      [16, 15],
      [15, 14],
      [15, 16],
    ]) {
      setLand(nx, ny, 0, 0, false);
    }
    const blockedWhenInland = planMultiSelectExecution(
      buf,
      size,
      [{ x: 8, y: 4 }],
      baseParams({ warFactionIds: new Set([2]), availableAp: 20 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(blockedWhenInland.executable).toHaveLength(0);
    expect(blockedWhenInland.skipped).toHaveLength(1);
    expect(blockedWhenInland.skipped[0]).toMatchObject({
      x: 8,
      y: 4,
      reason: ENEMY_REQUIRES_ADJACENCY_REASON,
    });
  });

  it.each([3, 4])('勢力%dの港で補給される同盟領1万マスに隣接する100候補を一度の探索で評価する', (portOwner) => {
    const w = 1000, h = 500;
    const buf = new Uint8Array(w * h * CELL_BYTES);
    // y=0 の海に北端だけが面し、南端の100候補からは陸地を縦断する。
    for (let y = 1; y <= 100; y++) for (let x = 0; x < 100; x++) {
      setCell(buf, w, x, y, { land: true, factionId: 4, layers: 1 });
    }
    const targets = Array.from({length: 100}, (_, x) => {
      setCell(buf, w, x, 101, { land: true, factionId: 2, layers: 3 });
      return { x, y: 101 };
    });
    for (let y = 1; y <= 101; y++) setCell(buf, w, 100, y, { land: true });
    setCell(buf, w, 100, 1, { land: true, factionId: 2, layers: 1 });
    setCell(buf, w, 200, 0, { land: true, factionId: portOwner, layers: 1, isCore: true });
    for (let y = 200; y <= 202; y++) for (let x = 0; x < 3; x++) setCell(buf, w, x, y, { land: true });
    setCell(buf, w, 1, 201, { land: true, factionId: 4, layers: 1, isCore: true });
    const cache = createEncirclementScanCache(w, h);
    let visits = 0;
    cache.onSupplyVisit = () => visits++;
    let initialVisits = 0;
    cache.onInitialSupplyComplete = () => { initialVisits = visits; };
    const plan = planMultiSelectExecution(buf, w, targets,
      baseParams({ encirclementCache: cache, seaSupplySupport: { '4:2': [4, 3] },
        warFactionIds: new Set([2]), support: { allies: { 2: [4] }, invitations: [] }, initialCoreRemaining: 0, availableAp: 0 }), () => 1, () => 1, h);

    expect(plan.executable).toHaveLength(100);
    expect(initialVisits).toBeGreaterThan(0);
    expect(initialVisits).toBeLessThanOrEqual(10_000);
    expect(visits).toBeLessThanOrEqual(10_500);
    expect(plan.executable.every(item => item.supportOwner === 4)).toBe(true);
    expect(cache.alliedSupply?.size ?? 0).toBe(0);
  });

  it('無関係な20海域の仮港では孤立2万マスを再探索しない', () => {
    const w = 1000, h = 500;
    const buf = new Uint8Array(w * h * CELL_BYTES);
    for (let i = 0; i < w * h; i++) buf[i * CELL_BYTES] = 1;
    for (let x = 0; x < 200; x++) for (let y = 0; y < 100; y++) {
      setCell(buf, w, x, y, { factionId: 1, layers: 1 });
    }
    setCell(buf, w, 200, 1, { land: false });
    const ports = Array.from({ length: 20 }, (_, i) => {
      const x = 300 + 5 * i;
      setCell(buf, w, x, 4, { factionId: 1, layers: 1, isCore: true });
      setCell(buf, w, x, 6, { land: false });
      return { x, y: 5 };
    });
    const cache = createEncirclementScanCache(w, h);
    let visits = 0;
    cache.onSupplyVisit = () => visits++;
    const plan = planMultiSelectExecution(buf, w, [{ x: 0, y: 0 }, ...ports],
      baseParams({ encirclementCache: cache, initialCoreRemaining: 0, availableAp: 200 }),
      () => 1, () => 1, h);
    expect(plan.executable).toHaveLength(20);
    expect(visits).toBe(20_000);
  });

  it('港取得で補給回復した既存の遠方島を再評価し、[Q,P]選択でも[P,Q]で計画する', () => {
    const size = 20;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    const setLand = (x: number, y: number, factionId = 0, layers = 0, isCore = false) => {
      const off = (y * size + x) * CELL_BYTES;
      buf[off] = 1;
      buf[off + 1] = factionId;
      buf[off + 2] = layers;
      buf[off + 3] = isCore ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    };
    // 本土: (2..=4, 2..=4)、内陸中核 (3, 3) の四近傍はすべて中立陸地（港なし）
    for (let y = 2; y <= 4; y++) {
      for (let x = 2; x <= 4; x++) setLand(x, y);
    }
    setLand(3, 3, 1, 1, true);
    // 同じ海域の遠方非中核島 Q=(12, 3)（1層）
    setLand(12, 3, 1, 1, false);
    const P = { x: 4, y: 3 }; // 中核 (3,3) に隣接する沿岸空き地（取得すると発進港になる）
    const Q = { x: 12, y: 3 };

    // 港未取得の対照では Q の重ね塗りは不可
    const blocked = planMultiSelectExecution(
      buf,
      size,
      [Q],
      baseParams({ initialCoreRemaining: 0, availableAp: 20 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(blocked.executable).toHaveLength(0);
    expect(blocked.skipped).toHaveLength(1);

    // [Q, P] の逆順選択でも [P, Q] で計画される
    const plan = planMultiSelectExecution(
      buf,
      size,
      [Q, P],
      baseParams({ initialCoreRemaining: 0, availableAp: 20 }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.map((e) => [e.x, e.y])).toEqual([
      [P.x, P.y],
      [Q.x, Q.y],
    ]);
    expect(plan.reorderedForAdjacency).toBe(true);
  });

  it('仮取得した味方領を経由して先の敵地を支援取得でき、支援関係失効時は不可となる', () => {
    const size = 20;
    const buf = createLandBoard(size);
    // A(1)は離れた中核(0,0)、B(2)中核(2,5) - C(3)橋(3,5) - B既存領(4,5)(5,5) - C目的地(6,5)
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 2, 5, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 3, 5, { factionId: 3, layers: 1, isCore: false });
    setCell(buf, size, 4, 5, { factionId: 2, layers: 1, isCore: false });
    setCell(buf, size, 5, 5, { factionId: 2, layers: 1, isCore: false });
    setCell(buf, size, 6, 5, { factionId: 3, layers: 1, isCore: false });
    // C中核は別途生存
    setCell(buf, size, 15, 15, { factionId: 3, layers: 1, isCore: true });

    const supported = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 6, y: 5 },
        { x: 3, y: 5 },
      ],
      baseParams({
        warFactionIds: new Set([3]),
        support: { allies: { 0: [2], 3: [2] }, invitations: [] },
        initialCoreRemaining: 0,
        allyInitialCoreRemaining: { 2: 0 },
        availableAp: 20,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(supported.executable.map((e) => [e.x, e.y, e.supportOwner])).toEqual([
      [3, 5, 2],
      [6, 5, 2],
    ]);
    expect(supported.totalCostAp).toBe(2);

    // 支援関係失効時は不可
    const unsupported = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 6, y: 5 },
        { x: 3, y: 5 },
      ],
      baseParams({
        warFactionIds: new Set([3]),
        initialCoreRemaining: 0,
        availableAp: 20,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(unsupported.executable).toHaveLength(0);
    expect(unsupported.skipped).toHaveLength(2);
  });

  it('仮取得した海上補給のみの橋頭堡を別海域の発進港にしない', () => {
    const size = 20;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    const setLand = (x: number, y: number, factionId = 0, layers = 0, isCore = false) => {
      const off = (y * size + x) * CELL_BYTES;
      buf[off] = 1;
      buf[off + 1] = factionId;
      buf[off + 2] = layers;
      buf[off + 3] = isCore ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    };
    // 海域1(北) と 海域2(南) を中央の横帯陸地で分断
    for (let x = 0; x < size; x++) setLand(x, 10, 0, 0, false);
    // 左端の本土に勢力1の中核港 (2, 10) は北・南どちらにも接するのを避け、北側のみに配置
    setLand(2, 5, 1, 1, true);
    // 北と南の海域を隔てる島（(10, 10) は北と南の両方の海に接する空き地）
    // 南の海域にだけ接する敵地 (15, 15) を選択
    setLand(15, 15, 2, 1, false);
    setLand(17, 15, 2, 1, true);

    // (10, 10) を海上補給で仮取得しても中核と陸路接続しないため、南の海域の発進港にはならない
    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 10, y: 10 },
        { x: 15, y: 15 },
      ],
      baseParams({
        warFactionIds: new Set([2]),
        initialCoreRemaining: 0,
        availableAp: 20,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.map((e) => [e.x, e.y])).toEqual([[10, 10]]);
    expect(plan.skipped).toHaveLength(1);
    expect(plan.skipped[0]).toMatchObject({ x: 15, y: 15, reason: ENEMY_REQUIRES_ADJACENCY_REASON });
  });

  it('A/B共同交戦で味方Bの内陸中核隣の敵沿岸Pを非中核で仮取得するとPが正規港になり対岸Qも[P,Q]でB領取得できる', () => {
    const size = 20;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    const setLand = (x: number, y: number, factionId = 0, layers = 0, isCore = false) => {
      const off = (y * size + x) * CELL_BYTES;
      buf[off] = 1;
      buf[off + 1] = factionId;
      buf[off + 2] = layers;
      buf[off + 3] = isCore ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    };
    // 本土: (2..=4, 2..=4)、B(2)の内陸中核 (3,3)（周囲は中立陸地と敵沿岸P）
    for (let y = 2; y <= 4; y++) {
      for (let x = 2; x <= 4; x++) setLand(x, y);
    }
    setLand(3, 3, 2, 1, true);
    // 敵沿岸 P=(4,3)（Bの中核に隣接）、対岸の敵沿岸 Q=(10,3)、敵C(3)の本拠中核 (15,15)
    setLand(4, 3, 3, 1, false);
    setLand(10, 3, 3, 1, false);
    setLand(15, 15, 3, 1, true);
    // A(1)は離れた内陸中核 (2,12)（周囲を中立陸地で囲む）
    for (let y = 11; y <= 13; y++) {
      for (let x = 1; x <= 3; x++) setLand(x, y);
    }
    setLand(2, 12, 1, 1, true);

    const plan = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 10, y: 3 },
        { x: 4, y: 3 },
      ],
      baseParams({
        warFactionIds: new Set([3]),
        support: { allies: { 0: [2], 3: [2] }, invitations: [] },
        initialCoreRemaining: 0,
        allyInitialCoreRemaining: { 2: 0 },
        availableAp: 20,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(plan.executable.map((e) => [e.x, e.y, e.supportOwner])).toEqual([
      [4, 3, 2],
      [10, 3, 2],
    ]);

    // 支援OFFでは不可
    const noSupport = planMultiSelectExecution(
      buf,
      size,
      [
        { x: 10, y: 3 },
        { x: 4, y: 3 },
      ],
      baseParams({
        warFactionIds: new Set([3]),
        initialCoreRemaining: 0,
        availableAp: 20,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(noSupport.executable).toHaveLength(0);
    expect(noSupport.skipped).toHaveLength(2);
  });

  it('中核0・領土ありの生存勢力は距離加算ON/OFFとも既存沿岸から同一海域の敵沿岸を奪取できる', () => {
    const size = 20;
    const buf = new Uint8Array(size * size * CELL_BYTES);
    const setLand = (x: number, y: number, factionId = 0, layers = 0, isCore = false) => {
      const off = (y * size + x) * CELL_BYTES;
      buf[off] = 1;
      buf[off + 1] = factionId;
      buf[off + 2] = layers;
      buf[off + 3] = isCore ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    };
    // 勢力1: 中核なしの沿岸 P=(3,3) のみ
    setLand(3, 3, 1, 1, false);
    // 勢力2: 離れた同一海域の沿岸 Q=(12,3) と中核 (15,15)
    setLand(12, 3, 2, 1, false);
    setLand(15, 15, 2, 1, true);

    for (const rate of [0, 1]) {
      const plan = planMultiSelectExecution(
        buf,
        size,
        [{ x: 12, y: 3 }],
        baseParams({
          warFactionIds: new Set([2]),
          initialCoreRemaining: 0,
          costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: rate },
          availableAp: 20,
        }),
        (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
      );
      expect(plan.executable).toHaveLength(1);
      expect(plan.executable[0]).toMatchObject({ x: 12, y: 3, kind: 'capture', isEnclave: true });
    }

    // 非隣接空き地への例外拡大は不可
    const neutralPlan = planMultiSelectExecution(
      buf,
      size,
      [{ x: 8, y: 8 }],
      baseParams({
        initialCoreRemaining: 0,
        costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: 0 },
        availableAp: 20,
      }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
    );
    expect(neutralPlan.executable).toHaveLength(0);
    expect(neutralPlan.skipped).toHaveLength(1);

    // 内陸で最初の中核を得ると、離れた既存沿岸Pからは出撃できなくなる。
    for (let y = 8; y <= 10; y++) {
      for (let x = 6; x <= 9; x++) setLand(x, y);
    }
    setLand(7, 9, 1, 1);
    for (const rate of [0, 1]) {
      for (const [quota, port] of [[0, false], [1, false], [1, true]] as const) {
        setLand(6, 9, port ? 1 : 0, port ? 1 : 0);
        const plan = planMultiSelectExecution(
          buf, size, [{ x: 8, y: 9 }, { x: 12, y: 3 }],
          baseParams({
            warFactionIds: new Set([2]), initialCoreRemaining: quota,
            costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: rate },
            availableAp: 1000,
          }),
          (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
        );
        expect(plan.executable.map(c => c.x)).toEqual(quota && !port ? [8] : [8, 12]);
      }
    }
  });
});

it('同寸法再接続で旧Lv5を退け正式同期後は両方のLv1から開発する', () => {
  const board = createLandBoard(6);
  for (const x of [1, 2]) setCell(board, 6, x, 1, { factionId: 1, layers: 10, isCore: true });
  const devCells = new Uint8Array(36);
  devCells[7] = 5;
  devCells[8] = 1;
  const source = { wsGen: 2, wsConnSeq: 3, snapshotGen: 4, bufferGen: 1 };
  const old = { ...source, wsConnSeq: 2 };
  beginMapDevelopment(devCells, old);
  noteMapDevelopment(devCells, old, true);
  const plan = () => developmentSynced(devCells, 2, 3)
    ? planMultiSelectExecution(board, 6, [{ x: 1, y: 1 }, { x: 2, y: 1 }], {
        myFactionId: 1, mode: 2, selectedColorId: 0, warFactionIds: new Set(), canDeclareWar: true,
        canRecolor: true, phase: 'active', maxDevelopment: 5, devCells, targetLayers: 3, availableAp: 1000,
      }, () => 0)
    : null;
  expect(plan()).toBeNull();
  beginMapDevelopment(devCells, source);
  noteMapDevelopment(devCells, old, true);
  expect(plan()).toBeNull();
  devCells[7] = 1;
  noteMapDevelopment(devCells, source, true);
  expect(plan()?.executable.map(item => item.x)).toEqual([1, 2]);
  expect(plan()?.totalActionCount).toBe(4);
  devCells[7] = 3;
  expect(plan()?.alreadySatisfied?.map(item => item.x)).toEqual([1]);
  beginMapDevelopment(devCells, { ...source, snapshotGen: 5 });
  expect(plan()).toBeNull();
});

it('50万マスの1万セル包囲を100手の各盤面で一度だけ探索する', () => {
  const w = 1000, h = 500;
  const buf = new Uint8Array(w * h * CELL_BYTES);
  const ticks = new Map<number, {ownerFactionId: number; ticks: number}>();
  for (let y = 0; y <= 101; y++) for (let x = 0; x <= 101; x++) {
    const border = !x || !y || x === 101 || y === 101;
    setCell(buf, w, x, y, { land: true, factionId: border ? 1 : 2, layers: 1, isCore: border });
    if (!border) ticks.set(y*w+x, { ownerFactionId: 2, ticks: 4 });
  }
  const cache = createEncirclementScanCache(w, h);
  let visits = 0;
  cache.onEncirclementVisit = () => visits++;
  const plan = planMultiSelectExecution(buf, w, Array.from({length: 100}, (_, i) => ({x: i+1, y: 1})),
    baseParams({ encirclementCache: cache, warFactionIds: new Set([2]), allWarPairs: [[1,2]],
      supplyCutAbandonTicks: 0, encirclementCaptureTicks: 5, encirclementTicksMap: ticks,
      initialCoreRemaining: 0, availableAp: 0 }), () => 1, () => 1, h);
  expect(plan.executable).toHaveLength(100);
  expect(visits).toBe(995050);
});
