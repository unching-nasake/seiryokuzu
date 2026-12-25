import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  CELL_BYTES,
  STATUS_ERROR,
  STATUS_OK,
  STATUS_WAR_CONFIRM,
} from '../../../shared/protocol';
import type { SharedBoardBuffers } from '../../../shared/sab';
import type {
  SentBatchActionQueueItem,
  UnknownOutcomeBatchCell,
} from '../../useMultiSelectController';
import {
  createBatchCellReconciler,
  pickBatchCellReconcilerDeps,
  shouldRemoveTimedOutBatchCell,
} from './batchCellReconciler';
import type { BatchCellReconcilerDeps } from './types';

function makeBoard(opts?: { sabEnabled?: boolean; bw?: number; bh?: number }) {
  const bw = opts?.bw ?? 4;
  const bh = opts?.bh ?? 4;
  const rawCells = new Uint8Array(bw * bh * CELL_BYTES);
  const gpuTex = new Uint8Array(bw * bh * 4);
  const sabEnabled = Boolean(opts?.sabEnabled);
  const ctrlBuffer = sabEnabled ? new SharedArrayBuffer(16) : undefined;
  const ctrl = ctrlBuffer ? new Int32Array(ctrlBuffer) : undefined;
  const buf: SharedBoardBuffers = {
    sabEnabled,
    boardWidth: bw,
    boardHeight: bh,
    rawCellsBuffer: rawCells.buffer,
    gpuTexBuffer: gpuTex.buffer,
    rawCells,
    gpuTex,
    ...(ctrl && ctrlBuffer ? { ctrl, ctrlBuffer } : {}),
    fallbackRev: 0,
    terrainRev: 0,
  };
  const setCell = (x: number, y: number, factionId: number, layers: number) => {
    const off = (y * bw + x) * CELL_BYTES;
    rawCells[off + 2] = layers;
    rawCells[off + 4] = factionId & 0xff;
    rawCells[off + 5] = (factionId >> 8) & 0xff;
  };
  return { buf, ctrl, setCell };
}

function makeDeps(buf: SharedBoardBuffers, overrides?: Partial<BatchCellReconcilerDeps>) {
  const removeMultiSelectCells = vi.fn(() => 1);
  const restoreMultiSelectCells = vi.fn(() => 1);
  const scheduleMultiSelectPlan = vi.fn();
  const unknownBatchCells = new Map<string, UnknownOutcomeBatchCell>();
  const deps: BatchCellReconcilerDeps = {
    buffersRef: { current: buf },
    bufferGenRef: { current: 1 },
    wsGenRef: { current: 1 },
    unmountedRef: { current: false },
    timelapseModeRef: { current: false },
    stateRef: { current: { user: { faction_id: 2 } } },
    unknownBatchCellsRef: { current: unknownBatchCells },
    multiSelectSelectionGenRef: { current: 10 },
    removeMultiSelectCellsRef: { current: removeMultiSelectCells },
    restoreMultiSelectCellsRef: { current: restoreMultiSelectCells },
    scheduleMultiSelectPlanRef: { current: scheduleMultiSelectPlan },
    ...overrides,
  };
  return {
    deps,
    unknownBatchCells,
    removeMultiSelectCells,
    restoreMultiSelectCells,
    scheduleMultiSelectPlan,
  };
}

function makeSentBatch(overrides?: Partial<SentBatchActionQueueItem>): SentBatchActionQueueItem {
  return {
    id: 1,
    x: 1,
    y: 1,
    mode: 0,
    colorId: 1,
    costAp: 1,
    costKnown: true,
    wasBatch: true,
    batchSelectionGen: 10,
    batchTargetLayer: 2,
    batchExpectedNextLayer: 2,
    batchMaxLayers: 10,
    ...overrides,
  };
}

afterEach(() => {
  vi.useRealTimers();
});

describe('batchCellReconciler', () => {
  it('pickBatchCellReconcilerDeps は最小限の依存キーだけを抽出する', () => {
    const { buf } = makeBoard();
    const { deps } = makeDeps(buf);
    const bloated = { ...deps, extraHugeField: { big: true }, setModal: vi.fn() };
    const picked = pickBatchCellReconcilerDeps(bloated as unknown as BatchCellReconcilerDeps);
    expect(Object.keys(picked).sort()).toEqual([
      'bufferGenRef',
      'buffersRef',
      'multiSelectSelectionGenRef',
      'removeMultiSelectCellsRef',
      'restoreMultiSelectCellsRef',
      'scheduleMultiSelectPlanRef',
      'stateRef',
      'timelapseModeRef',
      'unknownBatchCellsRef',
      'unmountedRef',
      'wsGenRef',
    ]);
    expect('extraHugeField' in picked).toBe(false);
    expect('setModal' in picked).toBe(false);
  });

  it('非SABの全量・差分照合で目標層到達マスを解除し未到達マスを復元する', () => {
    const { buf, setCell } = makeBoard({ sabEnabled: false });
    setCell(1, 1, 2, 2); // 目標層2に到達
    setCell(2, 2, 2, 1); // 目標層3に未到達
    const { deps, unknownBatchCells, removeMultiSelectCells, restoreMultiSelectCells } =
      makeDeps(buf);
    unknownBatchCells.set('1,1', {
      x: 1,
      y: 1,
      actionId: 1,
      wsGen: 1,
      selectionGen: 10,
      expectedNextLayer: 2,
      targetLayer: 2,
      maxLayers: 10,
    });
    unknownBatchCells.set('2,2', {
      x: 2,
      y: 2,
      actionId: 2,
      wsGen: 1,
      selectionGen: 10,
      colorId: 5,
      expectedNextLayer: 1,
      targetLayer: 3,
      maxLayers: 10,
    });

    const reconciler = createBatchCellReconciler(deps);
    // 差分だけでは recheck 未設定の unknown は処理されない
    reconciler.reconcile(buf, false);
    expect(unknownBatchCells.size).toBe(2);

    // 全量盤面到着で recheck='snapshot' となり照合確定する
    reconciler.noteSnapshot(1, 100, 1);
    reconciler.reconcile(buf, true);

    expect(unknownBatchCells.size).toBe(0);
    expect(removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
    expect(restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 2, y: 2, colorId: 5 }]);
  });

  it('SAB 書き込み競合中は指数バックオフで再試行し、解消後に確定と計画再計算を行う', () => {
    vi.useFakeTimers();
    const { buf, ctrl, setCell } = makeBoard({ sabEnabled: true });
    setCell(1, 1, 2, 2);
    // 奇数 seq = Writer が書き込み中（読み取り競合）
    ctrl![0] = 1;

    const { deps, unknownBatchCells, removeMultiSelectCells, scheduleMultiSelectPlan } =
      makeDeps(buf);
    unknownBatchCells.set('1,1', {
      x: 1,
      y: 1,
      actionId: 1,
      wsGen: 1,
      selectionGen: 10,
      expectedNextLayer: 2,
      targetLayer: 2,
      maxLayers: 10,
      recheck: 'snapshot',
    });

    const reconciler = createBatchCellReconciler(deps);
    reconciler.reconcile(buf, false);
    expect(unknownBatchCells.size).toBe(1);
    expect(removeMultiSelectCells).not.toHaveBeenCalled();

    // Writer 完了（偶数 seq）後にタイマー発火で確定
    ctrl![0] = 2;
    vi.advanceTimersByTime(32);

    expect(unknownBatchCells.size).toBe(0);
    expect(removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
    expect(scheduleMultiSelectPlan).toHaveBeenCalledTimes(1);
  });

  it('応答順の逆転：成功応答が差分より先着したときは保留し、後続の差分または確定版で復元・解除する', () => {
    const { buf, setCell } = makeBoard({ sabEnabled: false });
    // 盤面はまだ未反映（layer=1）
    setCell(1, 1, 2, 1);
    const {
      deps,
      unknownBatchCells,
      removeMultiSelectCells,
      restoreMultiSelectCells,
      scheduleMultiSelectPlan,
    } = makeDeps(buf);
    const pending: UnknownOutcomeBatchCell = {
      x: 1,
      y: 1,
      actionId: 1,
      wsGen: 1,
      selectionGen: 10,
      colorId: 4,
      expectedNextLayer: 2,
      targetLayer: 3,
      maxLayers: 10,
    };
    unknownBatchCells.set('1,1', pending);

    const reconciler = createBatchCellReconciler(deps);
    reconciler.noteSnapshot(1, 10, 5);

    // タイムアウト後に成功応答が先着（盤面版 12 で適用予定だがまだ版 10）
    reconciler.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent: makeSentBatch({ batchExpectedNextLayer: 2, batchTargetLayer: 3 }),
      pendingCell: pending,
      buf,
      snapshotGen: 1,
      boardVersion: 12,
      wsConnSeq: 5,
    });

    // 盤面差分が追いつくまでは保留し、解除も復元もしない
    expect(unknownBatchCells.has('1,1')).toBe(true);
    expect(pending.recheck).toBe('success');
    expect(removeMultiSelectCells).not.toHaveBeenCalled();
    expect(restoreMultiSelectCells).not.toHaveBeenCalled();
    expect(scheduleMultiSelectPlan).toHaveBeenCalledTimes(1);

    // 差分が到着して layer=2 になった → 目標層3には未達なので復元する
    setCell(1, 1, 2, 2);
    reconciler.noteDiff(12);
    reconciler.reconcile(buf, false);

    expect(unknownBatchCells.size).toBe(0);
    expect(removeMultiSelectCells).not.toHaveBeenCalled();
    expect(restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1, colorId: 4 }]);
  });

  it('再接続で wsConnSeq が変わると旧接続の boardVersion 比較を誤確定しない', () => {
    const { buf, setCell } = makeBoard({ sabEnabled: false });
    setCell(1, 1, 2, 1); // 未反映
    const { deps, unknownBatchCells, restoreMultiSelectCells } = makeDeps(buf);
    const pending: UnknownOutcomeBatchCell = {
      x: 1,
      y: 1,
      actionId: 1,
      wsGen: 1,
      selectionGen: 10,
      expectedNextLayer: 2,
      targetLayer: 3,
      maxLayers: 10,
      recheck: 'success',
      successSnapshotGen: 2,
      successBoardVersion: 50,
      successWsConnSeq: 5,
    };
    unknownBatchCells.set('1,1', pending);

    const reconciler = createBatchCellReconciler(deps);
    // 再接続して wsConnSeq=6 のスナップショット（snapshotGen=2, boardVersion=60）が到着
    // wsConnSeq が異なるため boardVersion>=50 では確定せず、snapshotGen>2 でもないため保留される
    reconciler.noteSnapshot(2, 60, 6);
    reconciler.reconcile(buf, true);
    expect(unknownBatchCells.has('1,1')).toBe(true);
    expect(restoreMultiSelectCells).not.toHaveBeenCalled();

    // 成功応答後に取得開始された新スナップショット (snapshotGen=3) が到着すれば確定し復元される
    reconciler.noteSnapshot(3, 61, 6);
    reconciler.reconcile(buf, true);
    expect(unknownBatchCells.size).toBe(0);
    expect(restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
  });

  it('旧選択世代の遅延応答では新しい選択を解除・復元せず、未送信の選択を保持する', () => {
    const { buf, setCell } = makeBoard({ sabEnabled: false });
    setCell(1, 1, 2, 2);
    const { deps, unknownBatchCells, removeMultiSelectCells, restoreMultiSelectCells } =
      makeDeps(buf, { multiSelectSelectionGenRef: { current: 20 } });

    // 旧世代 (selectionGen=10) の成功応答（pendingCell あり・目標層到達）
    const oldPending: UnknownOutcomeBatchCell = {
      x: 1,
      y: 1,
      actionId: 1,
      wsGen: 1,
      selectionGen: 10,
      expectedNextLayer: 2,
      targetLayer: 2,
      maxLayers: 10,
    };
    unknownBatchCells.set('1,1', oldPending);

    const reconciler = createBatchCellReconciler(deps);
    reconciler.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent: makeSentBatch({ batchSelectionGen: 10 }),
      pendingCell: oldPending,
      buf,
    });
    expect(unknownBatchCells.size).toBe(0);
    expect(removeMultiSelectCells).not.toHaveBeenCalled();

    // 旧世代の失敗応答（STATUS_ERROR / STATUS_WAR_CONFIRM）でも新選択へ復元しない
    const oldFailed: UnknownOutcomeBatchCell = {
      x: 2,
      y: 2,
      actionId: 2,
      wsGen: 1,
      selectionGen: 10,
      expectedNextLayer: 1,
      targetLayer: 1,
    };
    unknownBatchCells.set('2,2', oldFailed);
    reconciler.reconcileDelayedActionResult({
      status: STATUS_ERROR,
      sent: makeSentBatch({ x: 2, y: 2, batchSelectionGen: 10 }),
      pendingCell: oldFailed,
      buf,
    });
    expect(unknownBatchCells.size).toBe(0);
    expect(restoreMultiSelectCells).not.toHaveBeenCalled();

    // 現世代 (selectionGen=20) の失敗応答は再実行候補へ復元される
    const curFailed: UnknownOutcomeBatchCell = {
      x: 3,
      y: 3,
      actionId: 3,
      wsGen: 1,
      selectionGen: 20,
      colorId: 7,
      expectedNextLayer: 1,
      targetLayer: 1,
    };
    unknownBatchCells.set('3,3', curFailed);
    reconciler.reconcileDelayedActionResult({
      status: STATUS_WAR_CONFIRM,
      sent: makeSentBatch({ x: 3, y: 3, batchSelectionGen: 20 }),
      pendingCell: curFailed,
      buf,
    });
    expect(restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 3, y: 3, colorId: 7 }]);
  });

  it('pendingCell なしのタイムアウト後成功はライブ盤面と目標層・選択世代を照合して解除可否を決める', () => {
    const { buf, setCell } = makeBoard({ sabEnabled: false });
    setCell(1, 1, 2, 3);
    const { deps, removeMultiSelectCells, scheduleMultiSelectPlan } = makeDeps(buf);
    const reconciler = createBatchCellReconciler(deps);

    // 目標層3に到達済み → 解除する
    reconciler.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent: makeSentBatch({
        batchSelectionGen: 10,
        batchTargetLayer: 3,
        batchExpectedNextLayer: 3,
      }),
      pendingCell: undefined,
      buf,
    });
    expect(removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
    expect(scheduleMultiSelectPlan).toHaveBeenCalledTimes(1);

    // 目標層4に未達（ライブ層=3）→ 解除しない
    removeMultiSelectCells.mockClear();
    reconciler.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent: makeSentBatch({
        batchSelectionGen: 10,
        batchTargetLayer: 4,
        batchExpectedNextLayer: 4,
      }),
      pendingCell: undefined,
      buf,
    });
    expect(removeMultiSelectCells).not.toHaveBeenCalled();

    // 純粋関数 shouldRemoveTimedOutBatchCell の境界（色塗り mode=1 は層数不要で解除）
    expect(
      shouldRemoveTimedOutBatchCell(
        { wasBatch: true, mode: 1, batchSelectionGen: 10 },
        10,
        2,
        null
      )
    ).toBe(true);
    expect(
      shouldRemoveTimedOutBatchCell(
        { wasBatch: true, mode: 1, batchSelectionGen: 9 },
        10,
        2,
        null
      )
    ).toBe(false);
  });

  it('ユーザーまたはセッションが切り替わった後は旧ユーザーの保留セルを復元せず破棄し、同一ユーザーの再接続復旧は維持する', () => {
    const { buf, setCell } = makeBoard({ sabEnabled: false });
    setCell(1, 1, 0, 0); // 未反映
    const {
      deps,
      unknownBatchCells,
      restoreMultiSelectCells,
      removeMultiSelectCells,
    } = makeDeps(buf);
    deps.stateRef.current = { user: { id: 10, logout_id: 'sess-a', faction_id: 2 } };

    // 1) 別ユーザー (id=10, sess-a) の保留セルが、ユーザー切替後 (id=20, sess-b) に照合されても復元されない
    unknownBatchCells.set('1,1', {
      x: 1,
      y: 1,
      actionId: 1,
      wsGen: 1,
      userId: 10,
      logoutId: 'sess-a',
      factionId: 2,
      selectionGen: 10,
      colorId: 3,
      expectedNextLayer: 1,
      targetLayer: 1,
      maxLayers: 10,
    });
    deps.stateRef.current = { user: { id: 20, logout_id: 'sess-b', faction_id: 2 } };

    const reconciler = createBatchCellReconciler(deps);
    reconciler.reconcile(buf, true);

    expect(unknownBatchCells.size).toBe(0);
    expect(restoreMultiSelectCells).not.toHaveBeenCalled();
    expect(removeMultiSelectCells).not.toHaveBeenCalled();

    // 2) 同じユーザー・同じセッション・同じ wsGen・同じ選択世代での再接続全量スナップショットでは未反映セルが復元される
    unknownBatchCells.set('1,1', {
      x: 1,
      y: 1,
      actionId: 2,
      wsGen: 1,
      userId: 20,
      logoutId: 'sess-b',
      factionId: 2,
      selectionGen: 10,
      colorId: 5,
      expectedNextLayer: 1,
      targetLayer: 1,
      maxLayers: 10,
    });
    reconciler.reconcile(buf, true);

    expect(unknownBatchCells.size).toBe(0);
    expect(restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1, colorId: 5 }]);
  });
});

describe('同盟支援の一括操作の照合', () => {
  const actor = { wsGen: 1, userId: 10, logoutId: 'a', factionId: 2 };
  const pending = { ...actor, actionId: 1, x: 1, y: 1, selectionGen: 10,
    expectedOwner: 3, expectedNextLayer: 1, targetLayer: 1 };
  const sent = makeSentBatch({ batchActor: actor, batchExpectedOwner: 3,
    batchExpectedNextLayer: 1, batchTargetLayer: 1 });
  const setup = () => {
    const board = makeBoard();
    const ctx = makeDeps(board.buf);
    ctx.deps.stateRef.current.user = { id: 10, logout_id: 'a', faction_id: 2 };
    ctx.unknownBatchCells.set('1,1', { ...pending });
    return { ...board, ...ctx, rec: createBatchCellReconciler(ctx.deps) };
  };

  it.each([3, 2, 4])('応答喪失後の全量同期で領有者 %i を照合する', owner => {
    const t = setup();
    t.setCell(1, 1, owner, 1);
    t.rec.reconcile(t.buf);
    expect(t.unknownBatchCells.size).toBe(1);
    t.rec.reconcile(t.buf, true);
    expect(t.removeMultiSelectCells).toHaveBeenCalledTimes(owner === 3 ? 1 : 0);
    expect(t.restoreMultiSelectCells).toHaveBeenCalledTimes(owner === 3 ? 0 : 1);
  });

  it.each([true, false])('遅延成功を優先する（全量同期が先 %s）', snapshotFirst => {
    const t = setup();
    t.setCell(1, 1, 4, 1);
    if (snapshotFirst) t.rec.reconcile(t.buf, true);
    t.rec.reconcileDelayedActionResult({ status: STATUS_OK, sent, buf: t.buf,
      pendingCell: t.unknownBatchCells.get('1,1') });
    expect(t.removeMultiSelectCells).toHaveBeenCalledTimes(1);
    t.setCell(1, 1, 3, 1);
    t.rec.reconcile(t.buf, true);
    expect(t.restoreMultiSelectCells).toHaveBeenCalledTimes(snapshotFirst ? 1 : 0);
  });

  it('同じ勢力の別ユーザーには旧操作の選択を復元しない', () => {
    const t = setup();
    t.deps.stateRef.current.user = { id: 11, logout_id: 'b', faction_id: 2 };
    t.rec.reconcile(t.buf, true);
    t.rec.reconcileDelayedActionResult({ status: STATUS_OK, sent, buf: t.buf, pendingCell: undefined });
    expect(t.removeMultiSelectCells).not.toHaveBeenCalled();
    expect(t.restoreMultiSelectCells).not.toHaveBeenCalled();
  });

  it('応答先着（確定値あり）：旧盤面3層→遅延成功応答（確定2層）で誤解除せず全量同期を待たずに復元する', () => {
    const board = makeBoard({ sabEnabled: false });
    // 操作反映前の古い盤面がすでに目標3層になっている
    board.setCell(1, 1, 2, 3);
    const ctx = makeDeps(board.buf);
    ctx.deps.stateRef.current.user = { id: 10, logout_id: 'a', faction_id: 2 };
    const pending: UnknownOutcomeBatchCell = {
      ...actor,
      actionId: 1,
      x: 1,
      y: 1,
      colorId: 4,
      selectionGen: 10,
      expectedOwner: 2,
      expectedNextLayer: 3,
      targetLayer: 3,
      maxLayers: 10,
    };
    ctx.unknownBatchCells.set('1,1', pending);
    const rec = createBatchCellReconciler(ctx.deps);
    rec.noteSnapshot(1, 10, 5);

    // 確定時は1層→2層だったため、遅延成功応答の確定値は2層
    rec.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent: makeSentBatch({
        batchActor: actor,
        batchExpectedOwner: 2,
        batchExpectedNextLayer: 3,
        batchTargetLayer: 3,
        batchMaxLayers: 10,
      }),
      pendingCell: pending,
      buf: board.buf,
      snapshotGen: 1,
      boardVersion: 12,
      wsConnSeq: 5,
      appliedOwner: 2,
      appliedLayers: 2,
    });

    // 古い3層では解除せず、全量同期を待たずに未達として復元する
    expect(ctx.unknownBatchCells.size).toBe(0);
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();
    expect(ctx.restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1, colorId: 4 }]);
    expect(ctx.scheduleMultiSelectPlan).toHaveBeenCalledTimes(1);
  });

  it('応答先着（版のみ）：旧盤面3層→遅延成功応答（版12）→確定盤面2層で古い3層では解除せず復元する', () => {
    const board = makeBoard({ sabEnabled: false });
    board.setCell(1, 1, 2, 3);
    const ctx = makeDeps(board.buf);
    ctx.deps.stateRef.current.user = { id: 10, logout_id: 'a', faction_id: 2 };
    const pending: UnknownOutcomeBatchCell = {
      ...actor,
      actionId: 1,
      x: 1,
      y: 1,
      colorId: 4,
      selectionGen: 10,
      expectedOwner: 2,
      expectedNextLayer: 3,
      targetLayer: 3,
      maxLayers: 10,
    };
    ctx.unknownBatchCells.set('1,1', pending);
    const rec = createBatchCellReconciler(ctx.deps);
    rec.noteSnapshot(1, 10, 5);

    rec.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent: makeSentBatch({
        batchActor: actor,
        batchExpectedOwner: 2,
        batchExpectedNextLayer: 3,
        batchTargetLayer: 3,
        batchMaxLayers: 10,
      }),
      pendingCell: pending,
      buf: board.buf,
      snapshotGen: 1,
      boardVersion: 12,
      wsConnSeq: 5,
    });

    // 版12未満なので古い3層では絶対に解除しない
    expect(ctx.unknownBatchCells.has('1,1')).toBe(true);
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();
    expect(ctx.restoreMultiSelectCells).not.toHaveBeenCalled();

    // 確定盤面（版12・2層）の差分が到着したら、全量同期を待たずに復元する
    board.setCell(1, 1, 2, 2);
    rec.noteDiff(12);
    rec.reconcile(board.buf, false);

    expect(ctx.unknownBatchCells.size).toBe(0);
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();
    expect(ctx.restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1, colorId: 4 }]);
  });

  it('対照：確定値が目標3層なら選択を解除する', () => {
    const board = makeBoard({ sabEnabled: false });
    board.setCell(1, 1, 2, 2);
    const ctx = makeDeps(board.buf);
    ctx.deps.stateRef.current.user = { id: 10, logout_id: 'a', faction_id: 2 };
    const pending: UnknownOutcomeBatchCell = {
      ...actor,
      actionId: 1,
      x: 1,
      y: 1,
      colorId: 4,
      selectionGen: 10,
      expectedOwner: 2,
      expectedNextLayer: 3,
      targetLayer: 3,
      maxLayers: 10,
    };
    ctx.unknownBatchCells.set('1,1', pending);
    const rec = createBatchCellReconciler(ctx.deps);
    rec.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent: makeSentBatch({
        batchActor: actor,
        batchExpectedOwner: 2,
        batchExpectedNextLayer: 3,
        batchTargetLayer: 3,
        batchMaxLayers: 10,
      }),
      pendingCell: pending,
      buf: board.buf,
      boardVersion: 12,
      wsConnSeq: 5,
      appliedOwner: 2,
      appliedLayers: 3,
    });

    expect(ctx.unknownBatchCells.size).toBe(0);
    expect(ctx.removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
    expect(ctx.restoreMultiSelectCells).not.toHaveBeenCalled();
  });
});

describe('重ね塗りの遅延成功応答と確定層数の照合', () => {
  it('送信時2層 → 確定直前1層 → 補強後2層 → 全量再同期 → 遅延成功応答では選択を維持する', () => {
    const board = makeBoard({ sabEnabled: false });
    // 1) 送信時は自勢力2層で、3層到達を予測して送信・タイムアウトした
    board.setCell(1, 1, 2, 2);
    const ctx = makeDeps(board.buf);
    const actor = { wsGen: 1, userId: 10, logoutId: 'a', factionId: 2 };
    ctx.deps.stateRef.current.user = { id: 10, logout_id: 'a', faction_id: 2 };
    const sent = makeSentBatch({
      batchActor: actor,
      batchSelectionGen: 10,
      batchTargetLayer: 3,
      batchExpectedNextLayer: 3,
      batchExpectedOwner: 2,
      batchMaxLayers: 10,
    });
    ctx.unknownBatchCells.set('1,1', {
      ...actor,
      actionId: 1,
      x: 1,
      y: 1,
      colorId: 4,
      selectionGen: 10,
      expectedOwner: 2,
      expectedNextLayer: 3,
      targetLayer: 3,
      maxLayers: 10,
    });
    const rec = createBatchCellReconciler(ctx.deps);

    // 2) 確定直前に1層へ落ち、サーバー補強後は2層にとどまる
    // 3) 全量再同期で確定盤面（2層）が届き、未達として選択を復元する
    board.setCell(1, 1, 2, 2);
    rec.noteSnapshot(2, 20, 1);
    rec.reconcile(board.buf, true);
    expect(ctx.unknownBatchCells.size).toBe(0);
    expect(ctx.restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1, colorId: 4 }]);
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();

    // 4) 後着の成功応答が届いても、盤面が2層（目標3層未達）なので選択を解除しない
    rec.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent,
      pendingCell: undefined,
      buf: board.buf,
    });
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();
  });

  it('対照ケース：全量再同期で確定結果が3層なら選択を解除する', () => {
    const board = makeBoard({ sabEnabled: false });
    const ctx = makeDeps(board.buf);
    const actor = { wsGen: 1, userId: 10, logoutId: 'a', factionId: 2 };
    ctx.deps.stateRef.current.user = { id: 10, logout_id: 'a', faction_id: 2 };
    const sent = makeSentBatch({
      batchActor: actor,
      batchSelectionGen: 10,
      batchTargetLayer: 3,
      batchExpectedNextLayer: 3,
      batchExpectedOwner: 2,
      batchMaxLayers: 10,
    });
    ctx.unknownBatchCells.set('1,1', {
      ...actor,
      actionId: 1,
      x: 1,
      y: 1,
      colorId: 4,
      selectionGen: 10,
      expectedOwner: 2,
      expectedNextLayer: 3,
      targetLayer: 3,
      maxLayers: 10,
    });
    const rec = createBatchCellReconciler(ctx.deps);

    board.setCell(1, 1, 2, 3);
    rec.noteSnapshot(2, 20, 1);
    rec.reconcile(board.buf, true);
    expect(ctx.unknownBatchCells.size).toBe(0);
    expect(ctx.restoreMultiSelectCells).not.toHaveBeenCalled();
    expect(ctx.removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);

    // pendingCell が無い経路の遅延成功でも3層確定済みなら解除可否は true
    ctx.removeMultiSelectCells.mockClear();
    rec.reconcileDelayedActionResult({
      status: STATUS_OK,
      sent,
      pendingCell: undefined,
      buf: board.buf,
    });
    expect(ctx.removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
  });

  it('開発 (isDevelop) の再照合は塗り層ではなく実開発度 (devCells) を基準に復元・解除する', () => {
    const board = makeBoard({ bw: 4, bh: 4 });
    const devCells = new Uint8Array(16);
    board.buf.devCells = devCells;
    board.buf.devCellsBuffer = devCells.buffer;
    const actor = { wsGen: 1, userId: 7, logoutId: 's1', factionId: 2 };
    const ctx = makeDeps(board.buf, {
      stateRef: { current: { user: { id: 7, logout_id: 's1', faction_id: 2 } } },
    });

    // 塗り10層・開発度0→目標3（expectedNextLayer=1）でタイムアウト後、開発度1だけ反映された場合:
    // 塗り層(10)ではなく開発度(1)で判定して選択に復元し、残り 1→3 を続けられるようにする
    board.setCell(1, 1, 2, 10);
    devCells[1 * 4 + 1] = 1;
    ctx.unknownBatchCells.set('1,1', {
      ...actor,
      actionId: 5,
      x: 1,
      y: 1,
      colorId: null,
      selectionGen: 10,
      expectedOwner: 2,
      expectedNextLayer: 1,
      targetLayer: 3,
      maxLayers: 100,
      isDevelop: true,
    });
    const rec = createBatchCellReconciler(ctx.deps);
    rec.noteSnapshot(2, 20, 1, 1);
    // 通常盤面だけでは開発度未同期のため結果不明のまま維持する
    rec.reconcile(board.buf, true);
    expect(ctx.unknownBatchCells.size).toBe(1);
    expect(ctx.restoreMultiSelectCells).not.toHaveBeenCalled();
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();

    // 旧世代の devSnapshot は無視される
    expect(rec.noteDevSnapshot(0, 1)).toBe(false);
    expect(rec.noteDevSnapshot(1, 0)).toBe(false);
    rec.reconcile(board.buf, true);
    expect(ctx.unknownBatchCells.size).toBe(1);

    // 正式な開発度同期後に再照合して復元する
    expect(rec.noteDevSnapshot(1, 1)).toBe(true);
    rec.reconcile(board.buf, true);
    expect(ctx.unknownBatchCells.size).toBe(0);
    expect(ctx.restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1, colorId: null }]);
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();

    devCells[5] = 2;
    const sent = makeSentBatch({ id: 5, mode: 3, batchActor: actor,
      batchTargetLayer: 3, batchExpectedNextLayer: 2, batchMaxLayers: 5 });
    rec.reconcileDelayedActionResult({ sent, pendingCell: undefined, buf: board.buf, status: STATUS_OK,
      appliedOwner: 2, appliedLayers: 2, boardVersion: 4, wsConnSeq: 1 });
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();
    rec.noteDevDiff(4);
    rec.reconcileDelayedActionResult({ sent: { ...sent, batchExpectedNextLayer: 3 },
      pendingCell: undefined, buf: board.buf, status: STATUS_OK, boardVersion: 4, wsConnSeq: 1 });
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();

    // 開発度3到達時は選択から解除する
    ctx.restoreMultiSelectCells.mockClear();
    devCells[1 * 4 + 1] = 3;
    ctx.unknownBatchCells.set('1,1', {
      ...actor,
      actionId: 6,
      x: 1,
      y: 1,
      colorId: null,
      selectionGen: 10,
      expectedOwner: 2,
      expectedNextLayer: 3,
      targetLayer: 3,
      maxLayers: 100,
      isDevelop: true,
    });
    rec.reconcile(board.buf, true);
    expect(ctx.removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
    expect(ctx.restoreMultiSelectCells).not.toHaveBeenCalled();
  });

  it('再接続時に通常盤面(Lv1)→開発度(Lv2)の順で届いた場合、正式な開発度受信まで保留しLv2到達後は復元しない', () => {
    const board = makeBoard({ bw: 4, bh: 4 });
    const devCells = new Uint8Array(16);
    board.buf.devCells = devCells;
    board.buf.devCellsBuffer = devCells.buffer;
    board.setCell(2, 2, 2, 1);
    devCells[2 * 4 + 2] = 1; // 通常盤面到着時点ではまだ旧開発度 1
    const actor = { wsGen: 1, userId: 7, logoutId: 's1', factionId: 2 };
    const ctx = makeDeps(board.buf, {
      stateRef: { current: { user: { id: 7, logout_id: 's1', faction_id: 2 } } },
    });
    ctx.unknownBatchCells.set('2,2', {
      ...actor,
      actionId: 9,
      x: 2,
      y: 2,
      colorId: null,
      selectionGen: 10,
      expectedOwner: 2,
      expectedNextLayer: 2,
      targetLayer: 2,
      maxLayers: 5,
      isDevelop: true,
    });

    const rec = createBatchCellReconciler(ctx.deps);
    // 1. 通常盤面が到着しても結果不明を維持する
    rec.noteSnapshot(5, 50, 2, 3);
    rec.reconcile(board.buf, true);
    expect(ctx.unknownBatchCells.has('2,2')).toBe(true);
    expect(ctx.restoreMultiSelectCells).not.toHaveBeenCalled();
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();

    // 2. サーバーで成功していた Lv2 が正式な開発度スナップショットで到着 -> 達成済みとして選択解除（復元しない）
    devCells[2 * 4 + 2] = 2;
    expect(rec.noteDevSnapshot(3, 2)).toBe(true);
    rec.reconcile(board.buf, true);
    expect(ctx.unknownBatchCells.size).toBe(0);
    expect(ctx.removeMultiSelectCells).toHaveBeenCalledWith([{ x: 2, y: 2 }]);
    expect(ctx.restoreMultiSelectCells).not.toHaveBeenCalled();
  });

  it('保留差分がある正式全量では差分再生完了(noteBoardReconcileReady)まで結果不明を確定せず、成功セルを復元しない（SAB/非SAB・正当失敗）', () => {
    for (const sabEnabled of [false, true]) {
      const board = makeBoard({ bw: 4, bh: 4, sabEnabled });
      board.setCell(1, 1, 2, 1); // +1確定前の全量（層1）
      board.setCell(2, 2, 2, 1); // 正当に失敗したセル（層1のまま）
      const actor = { wsGen: 1, userId: 7, logoutId: 's1', factionId: 2 };
      const ctx = makeDeps(board.buf, {
        stateRef: { current: { user: { id: 7, logout_id: 's1', faction_id: 2 } } },
      });
      ctx.unknownBatchCells.set('1,1', {
        ...actor,
        actionId: 10,
        x: 1,
        y: 1,
        colorId: 3,
        selectionGen: 10,
        expectedOwner: 2,
        expectedNextLayer: 2,
        targetLayer: 2,
        maxLayers: 10,
      });
      ctx.unknownBatchCells.set('2,2', {
        ...actor,
        actionId: 11,
        x: 2,
        y: 2,
        colorId: 3,
        selectionGen: 10,
        expectedOwner: 2,
        expectedNextLayer: 2,
        targetLayer: 2,
        maxLayers: 10,
      });

      const rec = createBatchCellReconciler(ctx.deps);
      // 保留差分ありの正式全量（synced = false）ではまだ確定・復元しない
      rec.noteSnapshot(2, 10, 1, 1, false);
      rec.reconcile(board.buf, true);
      expect(ctx.unknownBatchCells.size).toBe(2);
      expect(ctx.restoreMultiSelectCells).not.toHaveBeenCalled();
      expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();

      // 保留差分が適用されて (1,1) が層2になる（(2,2) は層1のまま）
      board.setCell(1, 1, 2, 2);
      // 旧世代の reconcileReady は無視
      expect(rec.noteBoardReconcileReady(0, 1, 11)).toBe(false);
      expect(rec.noteBoardReconcileReady(1, 99, 11)).toBe(false);
      // 現世代の reconcileReady で確定：(1,1) は解除、(2,2) は正当失敗として復元
      expect(rec.noteBoardReconcileReady(1, 1, 11)).toBe(true);
      rec.reconcile(board.buf, true);
      expect(ctx.unknownBatchCells.size).toBe(0);
      expect(ctx.removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
      expect(ctx.restoreMultiSelectCells).toHaveBeenCalledWith([{ x: 2, y: 2, colorId: 3 }]);
    }
  });
});
