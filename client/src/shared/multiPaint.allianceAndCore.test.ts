import { describe, expect, it } from 'vitest';
import { createEncirclementScanCache, ensureFactionCoreConnectedCells } from './encirclement';
import {
  buildMultiSelectExecutionSteps,
  DEFAULT_COST_CONFIG,
  MultiSelectPlanParams,
  planMultiSelectExecution,
} from './multiPaint';
import { CELL_BYTES } from './protocol';
import { baseParams, createLandBoard, naiveNearestOwnedDist, setCell } from './multiPaint.testHelpers';

describe('multiPaint (alliance & core)', () => {
  it('同盟国の補給がある領土だけを指定層まで重ね塗りする', () => {
    const size = 12;
    const buf = createLandBoard(size);
    setCell(buf, size, 1, 1, { factionId: 1, isCore: true, layers: 1 });
    setCell(buf, size, 8, 1, { factionId: 2, isCore: true, layers: 1 });
    setCell(buf, size, 9, 1, { factionId: 2, layers: 1 });
    setCell(buf, size, 2, 1, { factionId: 2, layers: 1 });
    const plan = planMultiSelectExecution(
      buf, size, [{ x: 9, y: 1 }, { x: 2, y: 1 }],
      baseParams({ targetLayers: 3, support: { allies: { 0: [2] }, reinforceAllies: [2], invitations: [] } }),
      (x, y, id) => naiveNearestOwnedDist(buf, size, x, y, id)
    );
    expect(plan.executable).toHaveLength(1);
    expect(plan.executable[0]).toMatchObject({
      x: 9, kind: 'reinforce', supportOwner: 2, actionCount: 2, needsWarConfirm: false,
    });
    expect(buildMultiSelectExecutionSteps(plan.executable, plan.targetLayers)
      .map(s => s.stepTargetLayer)).toEqual([2, 3]);
  });

  it.each([1, 2])('中核連結済み10万マスの縁を%dマス取得しても既存領土を再走査しない', (count) => {
    const width = 1000;
    const height = 500;
    const raw = new Uint8Array(width * height * CELL_BYTES);
    for (let i = 0; i < width * height; i++) raw[i * CELL_BYTES] = 1;
    for (let i = 0; i < 100_000; i++) {
      setCell(raw, width, i % width, Math.floor(i / width), { factionId: 1, layers: 1, isCore: i === 0 });
    }
    const cache = createEncirclementScanCache(width, height);
    const connected = ensureFactionCoreConnectedCells(raw, width, height, 1, cache);
    expect(connected.size).toBe(100_000);
    let reads = 0;
    const counted = new Proxy(raw, {
      get(target, prop) {
        if (typeof prop === 'string' && Number(prop) >= 0) reads++;
        return Reflect.get(target, prop, target);
      },
    });
    const cells = Array.from({ length: count }, (_, i) => ({ x: 500, y: 100 + i }));
    const plan = planMultiSelectExecution(counted, width, cells, baseParams({ encirclementCache: cache }),
      (_, y) => y - 99, () => 500, height);
    expect(plan.executable.map(({ x, y }) => ({ x, y }))).toEqual(cells);
    expect(connected.size).toBe(100_000);
    expect(reads).toBeLessThan(500);
  });

  it('橋が開通すると孤立成分の遠端の重ね塗りと隣接取得を解放する', () => {
    const raw = createLandBoard(12);
    for (const x of [0, 1, 3, 4, 5, 6, 7, 8]) {
      setCell(raw, 12, x, 1, { factionId: 1, layers: 1, isCore: x === 0 });
    }
    const plan = planMultiSelectExecution(raw, 12, [9, 8, 2].map(x => ({ x, y: 1 })),
      baseParams(), () => 1, x => x);
    expect(plan.executable.map(c => [c.x, c.kind, c.costAp])).toEqual([
      [2, 'claim', DEFAULT_COST_CONFIG.claim_cost],
      [9, 'claim', DEFAULT_COST_CONFIG.claim_cost],
      [8, 'reinforce', DEFAULT_COST_CONFIG.reinforce_cost],
    ]);
  });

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

  it('保護国への先行開戦で非同盟の宗主国が自動防衛参戦し、宗主国の同盟員は任意参戦のままとなる', () => {
    const buf = createLandBoard(6);
    setCell(buf, 6, 1, 1, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, 6, 2, 1, { factionId: 2, layers: 1 }); // 保護国
    setCell(buf, 6, 1, 2, { factionId: 3, layers: 1 }); // 非同盟の宗主国（設立保護中）
    setCell(buf, 6, 0, 1, { factionId: 4, layers: 1 }); // 宗主国の同盟員（設立保護中）
    const cells = [
      { x: 1, y: 2 },
      { x: 2, y: 1 },
      { x: 0, y: 1 },
    ];
    const plan = (options: Partial<MultiSelectPlanParams> = {}, selected = cells) =>
      planMultiSelectExecution(
        buf,
        6,
        selected,
        baseParams({
          protectedFactionTicks: new Map([
            [3, 5],
            [4, 5],
          ]),
          allianceGroups: [[3, 4]], // 宗主国と 4 は同盟だが保護国 2 とは非同盟
          protectorates: [{ suzerain_faction_id: 3, protectorate_faction_id: 2 }],
          ...options,
        }),
        (x, y, fid) => naiveNearestOwnedDist(buf, 6, x, y, fid)
      );

    // 保護国 2 への先行開戦 -> 宗主国 3 は自動参戦で解放、宗主国の同盟員 4 は保護中のまま拒否
    const joined = plan();
    expect(joined.executable.map((c) => c.targetFactionId)).toEqual([2, 3]);
    expect(joined.executable[1]).toMatchObject({ needsWarConfirm: false, requiresAutoJoin: true });
    expect(joined.skipped.map((s) => [s.x, s.y])).toEqual([[0, 1]]);
    expect(joined.skipped[0].reason).toContain('保護期間中');

    const neutral = { x: 1, y: 0 };
    const peaceful = plan({ allianceGroups: [] }, [cells[0], cells[1], neutral]).withoutWar!;
    expect(peaceful.blockedCount).toBe(0);
    expect(peaceful.executable.map(({ x, y }) => ({ x, y }))).toEqual([neutral]);
    expect(peaceful.totalCostAp).toBe(peaceful.executable[0].costAp);
    expect(peaceful.executable[0].needsWarConfirm).toBe(false);
    const distant = plan({ allianceGroups: [] }, [cells[0], cells[1], { x: 3, y: 1 }]);
    expect(distant.withoutWar!.blockedCount).toBe(1);

    // 宗主国 3 単独選択では保護中のまま拒否
    const suzAlone = plan({}, [{ x: 1, y: 2 }]);
    expect(suzAlone.executable).toHaveLength(0);
    expect(suzAlone.skipped[0].reason).toContain('保護期間中');

    // 宗主国 3 が停戦中の場合は待機となり解放しない
    const suzTruce = plan({ truceFactionTicks: new Map([[3, 2]]) }, [{ x: 1, y: 2 }, { x: 2, y: 1 }]);
    expect(suzTruce.executable.map((c) => c.targetFactionId)).toEqual([2]);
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
    // y=0 を海にして勢力3の中核(1,1)と(7,1)を海上補給で繋ぐ（余計な非中核マスを作らないので距離期待値・昇格順とも不変）
    for (let x = 0; x < size; x++) setCell(buf, size, x, 0, { land: false });
    setCell(buf, size, 6, 3, { factionId: 4, layers: 1 });
    setCell(buf, size, 6, 4, { factionId: 1, layers: 1 });
    // 勢力1の中核(0,1)と(6,4)を y=4 左側経由で陸続きにする
    for (let x = 1; x <= 5; x++) setCell(buf, size, x, 4, { factionId: 1, layers: 1 });
    setCell(buf, size, 0, 3, { factionId: 1, layers: 1 });
    setCell(buf, size, 0, 2, { factionId: 1, layers: 1 });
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
    // B(2)の中核 (1,1) から (6,1) へ y=2 経由で補給線を通す（走査順で (6,1) が先に昇格する）
    for (let x = 2; x <= 6; x++) {
      setCell(buf, size, x, 2, { factionId: 2, layers: 1 });
    }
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
    // 勢力1の (4,3) を中核 (9,8) と陸続きにして補給を通す
    for (let x = 5; x <= 9; x++) setCell(buf, size, x, 3, { factionId: 1, layers: 1 });
    for (let y = 4; y <= 7; y++) setCell(buf, size, 9, y, { factionId: 1, layers: 1 });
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

  it('新規発進港を使う一括計画は冷キャッシュと温キャッシュで一致する', () => {
    const w = 10;
    const h = 6;
    const buf = new Uint8Array(w * h * CELL_BYTES); // 全面を海(0)で初期化
    // 北側西の陸地: (0..2, 0..2) と (3, 0..2) -> (1,1)=自国中核, (2,1)=既存内陸非中核, (3,1)=空き沿岸A
    for (let y = 0; y <= 2; y++) {
      for (let x = 0; x <= 3; x++) {
        setCell(buf, w, x, y, { land: true });
      }
    }
    setCell(buf, w, 1, 1, { land: true, factionId: 1, layers: 1, isCore: true });
    setCell(buf, w, 2, 1, { land: true, factionId: 1, layers: 1, isCore: false });
    // (3,1) は x=4 の北海に接する空き沿岸A
    // 北側東の陸地: (7,1)=空き沿岸B (x=6 の北海に接する)
    setCell(buf, w, 7, 1, { land: true });
    // 北の海 (y=0..2, x=4..6) と南の海 (y=4..5, x=8..9) を y=3 の陸地帯で完全分断
    for (let x = 0; x < w; x++) {
      setCell(buf, w, x, 3, { land: true });
    }
    // 南の海に接する別海域の空き沿岸 C=(9,5)
    setCell(buf, w, 9, 5, { land: true });

    const findNearestOwned = (x: number, y: number, fid: number) => {
      let best = Number.MAX_SAFE_INTEGER;
      for (let cy = 0; cy < h; cy++) {
        for (let cx = 0; cx < w; cx++) {
          const off = (cy * w + cx) * CELL_BYTES;
          if ((buf[off] & 1) === 1 && (buf[off + 4] | (buf[off + 5] << 8)) === fid) {
            const d = Math.max(Math.abs(cx - x), Math.abs(cy - y));
            if (d < best) best = d;
          }
        }
      }
      return best === Number.MAX_SAFE_INTEGER ? -1 : best;
    };

    const selected = [{ x: 3, y: 1 }, { x: 7, y: 1 }];
    const coldCache = createEncirclementScanCache(w, h);
    const coldPlan = planMultiSelectExecution(
      buf,
      w,
      selected,
      baseParams({ encirclementCache: coldCache, initialCoreRemaining: 0 }),
      findNearestOwned,
      undefined,
      h
    );

    const warmCache = createEncirclementScanCache(w, h);
    ensureFactionCoreConnectedCells(buf, w, h, 1, warmCache);
    const warmPlan = planMultiSelectExecution(
      buf,
      w,
      selected,
      baseParams({ encirclementCache: warmCache, initialCoreRemaining: 0 }),
      findNearestOwned,
      undefined,
      h
    );

    // 初回(冷キャッシュ)から A→B の両方が計画に入り、温キャッシュと完全一致する
    expect(coldPlan.executable.map((e) => [e.x, e.y])).toEqual([
      [3, 1],
      [7, 1],
    ]);
    expect(warmPlan.executable.map((e) => [e.x, e.y])).toEqual(
      coldPlan.executable.map((e) => [e.x, e.y])
    );

    // 別海域の空き沿岸 C は A を取得しても到達できない
    const separateSeaPlan = planMultiSelectExecution(
      buf,
      w,
      [{ x: 3, y: 1 }, { x: 9, y: 5 }],
      baseParams({ encirclementCache: createEncirclementScanCache(w, h), initialCoreRemaining: 0 }),
      findNearestOwned,
      undefined,
      h
    );
    expect(separateSeaPlan.executable.map((e) => [e.x, e.y])).toEqual([[3, 1]]);
    expect(separateSeaPlan.skipped.map((s) => [s.x, s.y])).toEqual([[9, 5]]);
  });

  it('仮接続で中核連結した同盟国の既存孤立港を、対象敵との共同参戦条件で絞って発進港に使う', () => {
    const size = 12;
    const buf = createLandBoard(size);
    // y=2..3 を海にし、y=1 が沿岸になるようにする
    for (let x = 0; x < size; x++) {
      setCell(buf, size, x, 2, { land: false });
      setCell(buf, size, x, 3, { land: false });
    }
    // A(1)は離れた中核(0,0)のみ（当該海域の港なし）。
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });
    // B(2)は中核(2,0)と、孤立した既存沿岸港(4,1)を持つ。間の(3,1)はC(3)の橋。
    setCell(buf, size, 2, 0, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 3, 1, { factionId: 3, layers: 1 });
    setCell(buf, size, 4, 1, { factionId: 2, layers: 1 });
    // 遠方の D(4) 沿岸 (10,1)
    setCell(buf, size, 10, 1, { factionId: 4, layers: 1 });

    const runWithAllies = (dAllies: number[]) =>
      planMultiSelectExecution(
        buf,
        size,
        [
          { x: 3, y: 1 },
          { x: 10, y: 1 },
        ],
        baseParams({
          warFactionIds: new Set([3, 4]),
          support: { allies: { 3: [2], 4: dAllies }, invitations: [] },
          initialCoreRemaining: 0,
          costConfig: {
            ...DEFAULT_COST_CONFIG,
            core_distance_threshold: 1,
            core_distance_step: 1,
            core_distance_rate: 1,
          },
        }),
        (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
      );

    // D(4) には A 単独交戦 -> B の既存孤立港(4,1)が中核連結しても D への発進港にはできない
    const soloD = runWithAllies([]);
    expect(soloD.executable.map((e) => [e.x, e.y])).toEqual([[3, 1]]);
    expect(soloD.skipped.map((s) => [s.x, s.y])).toEqual([[10, 1]]);

    // 対照: B も D(4) と共同参戦中 -> B の港(4,1)から D(10,1) への侵攻が見積もれる
    const jointD = runWithAllies([2]);
    expect(jointD.executable.map((e) => [e.x, e.y])).toEqual([
      [3, 1],
      [10, 1],
    ]);
    expect(jointD.skipped).toHaveLength(0);
  });

  it('仮同盟港の新設による補給回復を選択順[Q,P]でも[P→Q]として反映し、共同参戦外・異海域・非連結では不可を維持する', () => {
    const size = 12;
    const buf = createLandBoard(size);
    // y=2..3 を海1、y=4 を陸の堤防にして y=5 を海2（異海域）に分ける
    for (let x = 0; x < size; x++) {
      setCell(buf, size, x, 2, { land: false });
      setCell(buf, size, x, 3, { land: false });
      setCell(buf, size, x, 5, { land: false });
    }
    // A(1)の中核は海1に面さない内陸(0,0)。遠隔の非中核島Q(9,1)は敵C(3)(10,1)に隣接し海1に面する
    setCell(buf, size, 0, 0, { factionId: 1, layers: 1, isCore: true });
    setCell(buf, size, 9, 1, { factionId: 1, layers: 1 });
    setCell(buf, size, 10, 1, { factionId: 3, layers: 1 });
    // B(2)の中核(2,0)に隣接する敵C(3)沿岸P(3,1)は海1に面する
    setCell(buf, size, 2, 0, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 3, 1, { factionId: 3, layers: 1 });

    const run = (opts: { jointWithC: boolean; seaSupplySupport?: Record<string, number[]> }) =>
      planMultiSelectExecution(
        buf,
        size,
        [
          { x: 9, y: 1 }, // Q: 当初無補給の自領重ね塗り
          { x: 3, y: 1 }, // P: B領として取得するC沿岸
        ],
        baseParams({
          warFactionIds: new Set([3]),
          support: { allies: { 3: opts.jointWithC ? [2] : [] }, invitations: [] },
          seaSupplySupport: opts.seaSupplySupport ?? (opts.jointWithC ? { '1:3': [2] } : {}),
          initialCoreRemaining: 0,
        }),
        (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid)
      );

    // 共同参戦中: [Q, P] の選択順でも P→Q で両方実行可能
    const ok = run({ jointWithC: true });
    expect(ok.executable.map((e) => [e.x, e.y])).toEqual([
      [3, 1],
      [9, 1],
    ]);
    expect(ok.skipped).toHaveLength(0);

    // 共同参戦外: Q は補給回復せず不可を維持（P も B 隣接を使えないため不可）
    const noSupport = run({ jointWithC: false });
    expect(noSupport.executable).toHaveLength(0);
    expect(noSupport.skipped.map((s) => [s.x, s.y])).toEqual([
      [9, 1],
      [3, 1],
    ]);
  });
});

it('共同敵との最後の接触を失うと共同港だけでは内陸に進めない', () => {
  for (const [contact, ownPort] of [[false, false], [true, false], [false, true]]) {
    const size = 50;
    const buf = createLandBoard(size);
    for (let x = 0; x < size; x++) setCell(buf, size, x, 2, { land: false });
    for (const [x, y, factionId, isCore] of [
      [1, 10, 1, true], [4, 3, 1, false], [5, 3, 3, false],
      [4, 1, 2, true], [10, 10, 3, true],
      [3, 3, contact ? 3 : 0, false], [10, 1, ownPort ? 1 : 0, ownPort],
    ] as const) {
      if (factionId) setCell(buf, size, x, y, { factionId, layers: 1, isCore });
    }
    const plan = planMultiSelectExecution(buf, size, [{ x: 5, y: 3 }, { x: 6, y: 4 }],
      baseParams({ warFactionIds: new Set([3]), initialCoreRemaining: 0,
        support: { allies: { 3: [2] }, invitations: [] }, seaSupplySupport: { '1:3': [2] } }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid));
    const layered = planMultiSelectExecution(buf, size, [{ x: 5, y: 3 }],
      baseParams({ targetLayers: 3, warFactionIds: new Set([3]), initialCoreRemaining: 0,
        support: { allies: { 3: [2] }, invitations: [] }, seaSupplySupport: { '1:3': [2] } }),
      (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid));
    const steps = buildMultiSelectExecutionSteps(layered.executable, layered.targetLayers);
    expect(steps).toHaveLength(contact || ownPort ? 3 : 1);
    expect(layered.totalActionCount).toBe(steps.length);
    expect(layered.totalCostAp).toBe(steps.reduce((sum, s) => sum + s.stepCostAp, 0));
    expect(steps.at(-1)?.isFinalStepForCell).toBe(true);
    expect(plan.executable.map(e => e.x)).toEqual(contact || ownPort ? [5, 6] : [5]);
    if (!contact && !ownPort) {
      // 初回取得で自国港が開通すれば、追加層の実行時には補給できる。
      setCell(buf, size, 10, 0, { factionId: 1, layers: 1, isCore: true });
      const opened = planMultiSelectExecution(buf, size, [{ x: 5, y: 3 }, { x: 10, y: 1 }],
        baseParams({ targetLayers: 3, warFactionIds: new Set([3]), initialCoreRemaining: 0,
          support: { allies: { 3: [2] }, invitations: [] }, seaSupplySupport: { '1:3': [2] } }),
        (x, y, fid) => naiveNearestOwnedDist(buf, size, x, y, fid));
      const actions = buildMultiSelectExecutionSteps(opened.executable, opened.targetLayers);
      expect(actions.filter(s => s.x === 5).map(s => s.stepTargetLayer)).toEqual([1, 2, 3]);
      expect(actions.slice(0, 2).map(s => s.x).sort((a, b) => a - b)).toEqual([5, 10]);
    }
  }
});

it.each([false, true])('初中核成立後は孤立した既存領の追加層を除く（逆順 %s）', reverse => {
  for (const [slots, port] of [[1, false], [0, false], [1, true]] as const) {
    const raw = createLandBoard(12);
    if (port) for (let x = 0; x < 12; x++) setCell(raw, 12, x, 2, { land: false });
    for (const x of [1, 8]) setCell(raw, 12, x, 3, { factionId: 1, layers: 1 });
    const cells = [1, 9].map(x => ({ x, y: 3 }));
    const plan = planMultiSelectExecution(raw, 12, reverse ? cells.reverse() : cells,
      baseParams({ initialCoreRemaining: slots, targetLayers: 2 }), () => 1, () => -1);
    const supplied = !slots || port;
    expect(plan.executable.map(item => item.x).sort()).toEqual(supplied ? [1, 9] : [9]);
    expect(plan.totalActionCount).toBe(supplied ? 3 : 2);
    expect(plan.totalCostAp).toBe(DEFAULT_COST_CONFIG.claim_cost +
      (supplied ? 2 : 1) * DEFAULT_COST_CONFIG.reinforce_cost);
    if (!supplied) expect(plan.skipped).toMatchObject([{ x: 1, reason: expect.stringContaining('補給') }]);
  }
});

it.each(['滅亡', '別中核', '自国港', '別の共同敵'])('最後の敵中核取得後に未選択の敵境界と共同港を再判定する（%s）', scenario => {
  const raw = createLandBoard(16);
  for (let x = 0; x < 16; x++) setCell(raw, 16, x, 2, { land: false });
  for (const [x, y, factionId, isCore] of [
    [1, 10, 1, true], [2, 10, 3, true], [7, 3, 1, false], [8, 3, 3, false], [7, 1, 2, true],
  ] as const) setCell(raw, 16, x, y, { factionId, layers: 1, isCore });
  if (scenario === '別中核') setCell(raw, 16, 13, 13, { factionId: 3, layers: 1, isCore: true });
  if (scenario === '自国港') setCell(raw, 16, 13, 1, { factionId: 1, layers: 1, isCore: true });
  if (scenario === '別の共同敵') setCell(raw, 16, 6, 3, { factionId: 4, layers: 1, isCore: true });
  const params = baseParams({ targetLayers: 2, warFactionIds: new Set([3, 4]),
    support: { allies: { 3: [2], 4: [2] }, invitations: [] },
    seaSupplySupport: { '1:3': [2], '1:4': [2] } });
  const core = { x: 2, y: 10 };
  for (const cells of [[core, { x: 7, y: 4 }], [{ x: 7, y: 3 }, core]]) {
    const plan = planMultiSelectExecution(raw, 16, cells, params,
      (x, y, fid) => naiveNearestOwnedDist(raw, 16, x, y, fid));
    expect(plan.executable.some(c => c.x === 2)).toBe(true);
    expect(plan.executable.some(c => c.x === 7)).toBe(scenario !== '滅亡');
    const steps = buildMultiSelectExecutionSteps(plan.executable, plan.targetLayers);
    expect(plan.totalCostAp).toBe(steps.reduce((sum, s) => sum + s.stepCostAp, 0));
  }
});

it.each([false, true])('最終手で両海域に面した旧中核を奪還すると追加層に補給できる（履歴 %s）', history => {
  const raw = createLandBoard(16);
  for (let x = 0; x < 16; x++) {
    setCell(raw, 16, x, 2, { land: false });
    if (x >= 9) setCell(raw, 16, x, 4, { land: false });
  }
  for (const [x, y, factionId, isCore] of [
    [14, 5, 1, true], [3, 3, 1, false], [4, 3, 3, false], [3, 1, 2, true], [12, 12, 3, true],
  ] as const) setCell(raw, 16, x, y, { factionId, layers: 1, isCore });
  if (history) setCell(raw, 16, 10, 3, { oldCoreFaction: 1, oldCoreTtl: 3 });
  const plan = planMultiSelectExecution(raw, 16, [4, 10].map(x => ({ x, y: 3 })),
    baseParams({ targetLayers: 2, warFactionIds: new Set([3]),
      support: { allies: { 3: [2] }, invitations: [] }, seaSupplySupport: { '1:3': [2] } }),
    (x, y, fid) => naiveNearestOwnedDist(raw, 16, x, y, fid));
  expect(plan.executable.map(c => [c.x, c.targetLayers])).toEqual([[4, history ? 2 : 1], [10, 2]]);
  const steps = buildMultiSelectExecutionSteps(plan.executable, plan.targetLayers);
  expect(plan.totalActionCount).toBe(history ? 4 : 3);
  expect(plan.totalCostAp).toBe(steps.reduce((sum, s) => sum + s.stepCostAp, 0));
});

it.each([0, 1])('中核0で仮取得した両面沿岸から敵領だけに出撃でき、初中核で失効する（距離加算 %d）', rate => {
  for (const scenario of ['敵領', '中立', '初中核']) {
    const raw = createLandBoard(16);
    for (let x = 0; x < 16; x++) {
      setCell(raw, 16, x, 2, { land: false });
      if (x >= 4) setCell(raw, 16, x, 4, { land: false });
    }
    const q = { x: 4, y: 3 };
    const r = { x: 12, y: 5 };
    const t = { x: 1, y: 1 };
    // 通常はP→Qも海越え。旧中核Tがある対照ではQを先に取るためPを隣接させる。
    setCell(raw, 16, scenario === '初中核' ? 3 : 0, 3, { factionId: 1, layers: 1 });
    setCell(raw, 16, q.x, q.y, { factionId: 3, layers: 1 });
    setCell(raw, 16, 14, 14, { factionId: 3, layers: 1, isCore: true });
    if (scenario !== '中立') setCell(raw, 16, r.x, r.y, { factionId: 3, layers: 1 });
    if (scenario === '初中核') {
      setCell(raw, 16, t.x, t.y, { factionId: 3, layers: 1, oldCoreFaction: 1, oldCoreTtl: 3 });
    }
    const params = baseParams({ initialCoreRemaining: 0, warFactionIds: new Set([3]),
      costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: rate } });
    const plan = (cells: typeof q[]) => planMultiSelectExecution(raw, 16, cells, params,
      (x, y, fid) => naiveNearestOwnedDist(raw, 16, x, y, fid));
    const batch = plan(scenario === '初中核' ? [q, t, r] : [q, r]);
    expect(batch.executable.map(c => c.x)).toEqual(
      scenario === '初中核' ? [4, 1] : scenario === '中立' ? [4] : [4, 12]);
    setCell(raw, 16, q.x, q.y, { factionId: 1, layers: 1 });
    if (scenario === '初中核') setCell(raw, 16, t.x, t.y, { factionId: 1, layers: 1, isCore: true });
    const single = plan([r]);
    const costs = (items: typeof batch.executable) => items.map(c => [c.x, c.costAp, c.isEnclave, c.coreDistance]);
    expect(costs(batch.executable.filter(c => c.x === r.x))).toEqual(costs(single.executable));
  }
});
