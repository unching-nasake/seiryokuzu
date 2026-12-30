import { describe, expect, it } from 'vitest';
import {
  buildMultiSelectExecutionSteps,
  cellKey,
  classifyBatchOwnedNeighbor,
  DEFAULT_COST_CONFIG,
  ENEMY_REQUIRES_ADJACENCY_REASON,
  evaluateLiveBatchStep,
  mergePendingCoreDist,
  MultiSelectCell,
  MultiSelectPlannedItem,
  normalizeMultiSelectTargetLayers,
  planMultiSelectExecution,
  scanNearestCoreChebyshevDistWithCutoff,
  shouldRetryPendingReflectSkip,
} from './multiPaint';
import { baseParams, createLandBoard, naiveNearestOwnedDist, setCell } from './multiPaint.testHelpers';

describe('multiPaint (core distance & layers)', () => {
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
      actionCount: 1,
      costAp: 4,
      firstStepCostAp: 4,
      startLayers: 1,
      targetLayers: 5,
    });
    expect(plan.executable[1]).toMatchObject({
      x: 2,
      y: 1,
      kind: 'reinforce',
      actionCount: 1,
      costAp: 2,
      firstStepCostAp: 2,
      startLayers: 3,
      targetLayers: 5,
    });
    expect(plan.totalActionCount).toBe(2);
    expect(plan.totalCostAp).toBe(6);
    expect(plan.counts.reinforce).toBe(2);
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
      [3, 5, 2, 2, 4],
      [4, 5, 2, 1, 3],
    ]);
    expect(plan.totalCostAp).toBe(7);
    expect(plan.totalActionCount).toBe(4);
    expect(plan.counts).toEqual({ claim: 1, reinforce: 2, capture: 1, recolor: 0 });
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
    expect(clampedPlan.executable[0].actionCount).toBe(1);
    expect(clampedPlan.executable[0].targetLayers).toBe(6);
  });

  it('buildMultiSelectExecutionSteps は目標層指定時に占領後にマスごとに一括強化する', () => {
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
      { x: 1, y: 1, kind: 'reinforce', layer: 3, first: true, final: true },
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

    // 別の操作で層数が変わった場合、残り分だけ精算し、承認APを超えるときは送らない。
    const live = { terrain: 1, colorId: 5, layers: 40, isCore: false, factionId: 1, adjacent: true };
    const bulk = { ...baseOpts, maxLayers: 100, targetLayers: 100, plannedStepCostAp: 160,
      costConfig: { ...DEFAULT_COST_CONFIG, reinforce_cost: 2 } };
    expect(evaluateLiveBatchStep(reinforceItem, live, bulk))
      .toMatchObject({ action: 'send', expectedCostAp: 120 });
    expect(evaluateLiveBatchStep(reinforceItem, { ...live, layers: 19 }, bulk))
      .toMatchObject({ action: 'skip' });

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

});

import { portCoreDistances } from './multiPaint/cost';

it('同じ発進港では仮中核の追加分だけ比較し、別の敵には流用しない', () => {
  const cores = Array.from({ length: 100 }, (_,i) => 200-i);
  let visits = 0;
  const dist = portCoreDistances(1000,500,()=>cores.length,()=>300,
    (x,_y,target,best,start) => {
      for (let i=start;i<cores.length;i++) {
        visits++;
        if (target === 2) best = Math.min(best, Math.abs(cores[i]-x));
      }
      return best;
    });
  let baseline = 0;
  for (let i=0;i<500;i++) {
    let best = 300;
    for (const x of cores) { baseline++; best = Math.min(best, Math.abs(x-1)); }
    expect(dist(1,1,2)).toBe(best);
  }
  expect(baseline).toBe(50000);
  expect(visits).toBe(100);
  cores.push(3);
  expect(dist(1,1,2)).toBe(2);
  expect(visits).toBe(101);
  expect(dist(1,1,3)).toBe(300);
});
