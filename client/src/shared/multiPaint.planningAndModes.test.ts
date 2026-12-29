import { describe, expect, it } from 'vitest';
import {
  cellKey,
  clampRectToBoard,
  collectRectAddCells,
  collectRectRemoveCells,
  collectRectUpsertCells,
  computeBatchStepDelayMs,
  computeRateLimitBackoffMs,
  DEFAULT_COST_CONFIG,
  estimateBatchDurationSec,
  evaluateLiveBatchStep,
  isApShortageErrorMessage,
  isFatalBatchErrorMessage,
  isGlobalRecolorRateLimitMessage,
  isRateLimitErrorMessage,
  isStrictRecolorRateLimitMessage,
  MAX_MULTI_SELECT_CELLS,
  resolveMultiSelectMaxCells,
  MultiSelectCell,
  MultiSelectPlannedItem,
  planMultiSelectExecution,
  scanNearestCoreChebyshevDistWithCutoff,
} from './multiPaint';
import { baseParams, createLandBoard, naiveNearestOwnedDist, setCell } from './multiPaint.testHelpers';

describe('multiPaint (planning & modes)', () => {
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

  it('resolveMultiSelectMaxCells がシーズンやユーザーのAP上限にかかわらず固定値 100_000 を返す', () => {
    expect(MAX_MULTI_SELECT_CELLS).toBe(100_000);
    expect(
      resolveMultiSelectMaxCells({ effective_max_ap: 250, ap_config: { max_ap: 200 } }, { max_ap: 150 })
    ).toBe(100_000);
    expect(resolveMultiSelectMaxCells({ ap_config: { max_ap: 500 } }, { max_ap: 150 })).toBe(100_000);
    expect(resolveMultiSelectMaxCells(undefined, { max_ap: 80 })).toBe(100_000);
    expect(resolveMultiSelectMaxCells({ effective_max_ap: 120.9 })).toBe(100_000);
    expect(
      resolveMultiSelectMaxCells({ effective_max_ap: 0, ap_config: { max_ap: -10 } }, { max_ap: NaN })
    ).toBe(100_000);
    expect(resolveMultiSelectMaxCells({ effective_max_ap: 2000 })).toBe(100_000);
    expect(resolveMultiSelectMaxCells()).toBe(100_000);
  });

  it('レート制御ディレイ・エラー分類ヘルパーが仕様通り動作する', () => {
    expect(MAX_MULTI_SELECT_CELLS).toBe(100_000);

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
      fullMap.set(x, { x: x % 1000, y: Math.floor(x / 1000) });
    }
    expect(collectRectAddCells(0, 0, 5, 0, 1000, fullMap)).toEqual({
      cells: [],
      hitLimit: false,
    });
    expect(collectRectAddCells(0, 0, 5, 100, 1000, fullMap)).toEqual({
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
      fullMap.set(x, { x: x % 1000, y: Math.floor(x / 1000), colorId: x === 0 ? 1 : 9 });
    }
    const resFull = collectRectUpsertCells(0, 0, 2, 100, 1000, fullMap, 9, MAX_MULTI_SELECT_CELLS);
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

});
