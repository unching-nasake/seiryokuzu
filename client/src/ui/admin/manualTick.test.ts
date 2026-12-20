import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../shared/api';
import {
  buildManualTickConfirmMessage,
  ManualTickBoardGuard,
  ManualTickResult,
  matchesManualTickBoardGuard,
  PendingManualTickOp,
  runManualTickOperation,
} from './manualTick';

const sampleResult = (tickNumber: number): ManualTickResult => ({
  tick_number: tickNumber,
  promoted_cores: 2,
  expired_old_cores: 0,
  changed_cell_count: 5,
  newly_extinct_factions: [],
});

const boardA: ManualTickBoardGuard = {
  adminId: 'admin-a',
  expectedSeasonId: 1,
  entityGeneration: 's1-b01-m0-e1',
};

const boardB: ManualTickBoardGuard = {
  adminId: 'admin-a',
  expectedSeasonId: 1,
  entityGeneration: 's1-b01-m1-e2',
};

describe('manualTick (Issue 4 & 9)', () => {
  it('再試行時に画面のTickや上限が変わっても元の確認内容を送り、別操作を解放しない', async () => {
    const original = { ...boardA, expectedTickNumber: 4, expectedMaxTicks: 10 };
    const next = { ...boardB, opId: 'new' };
    const pendingOpRef: { current: PendingManualTickOp | null } = { current: { ...original, opId: 'pending' } };
    const refresh = vi.fn();
    await runManualTickOperation({
      pendingOpRef,
      boardGuard: { ...boardA, expectedTickNumber: 5, expectedMaxTicks: 11 },
      triggerTick: async (id, guard) => {
        expect(id).toBe('pending');
        expect(guard).toEqual(original);
        pendingOpRef.current = next;
        return sampleResult(5);
      },
      refreshAfterTick: refresh,
    });
    expect(pendingOpRef.current).toBe(next);
    expect(refresh).not.toHaveBeenCalled();
  });

  it.each([new ApiError(409, '切替', 'admin_session_changed'), new ApiError(403, '認証不可')])(
    '再確認が認証段階で拒否されたら、再認証後も元の操作IDを使う', async error => {
      const pendingOpRef = { current: { ...boardA, opId: 'pending' } };
      const triggerTick = vi.fn().mockRejectedValueOnce(error).mockResolvedValueOnce(sampleResult(8));
      const job = { pendingOpRef, boardGuard: boardA, triggerTick, refreshAfterTick: vi.fn() };
      expect(await runManualTickOperation(job)).toMatchObject({ kind: 'error', uncertain: true });
      await runManualTickOperation(job);
      expect(triggerTick).toHaveBeenLastCalledWith('pending', boardA);
      expect(pendingOpRef.current).toBeNull();
    }
  );

  it('再認証後は管理者・シーズン・盤面世代の一致が必要', () => {
    const pending = { ...boardA, opId: 'old' };
    expect(matchesManualTickBoardGuard(pending, { ...boardA })).toBe(true);
    expect(matchesManualTickBoardGuard(pending, { ...boardA, adminId: 'other' })).toBe(false);
    expect(matchesManualTickBoardGuard(pending, { ...boardA, expectedSeasonId: 2 })).toBe(false);
    expect(matchesManualTickBoardGuard(pending, boardB)).toBe(false);
  });

  it('タイムアウト等の結果不明エラー後に同一盤面で再試行すると同一の操作IDを再利用し、確定後は新IDへ切り替える', async () => {
    const pendingOpRef = { current: null as PendingManualTickOp | null };
    const sentCalls: Array<{ opId: string; guard: ManualTickBoardGuard }> = [];
    let seq = 0;
    const createOpId = () => `op-${++seq}`;

    // 1回目: タイムアウト（status=0）で結果不明
    const first = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId, guard) => {
        sentCalls.push({ opId, guard });
        throw new ApiError(0, '通信がタイムアウトしました');
      },
      refreshAfterTick: vi.fn(),
    });
    expect(first.kind).toBe('error');
    if (first.kind === 'error') {
      expect(first.uncertain).toBe(true);
    }
    expect(pendingOpRef.current).toEqual({ opId: 'op-1', ...boardA });
    expect(matchesManualTickBoardGuard(pendingOpRef.current, boardA)).toBe(true);
    expect(matchesManualTickBoardGuard(pendingOpRef.current, boardB)).toBe(false);

    // 2回目（同一盤面での再試行）: 同じ op-1 を再利用して確定結果を受け取る
    const refresh = vi.fn().mockResolvedValue(undefined);
    const second = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId, guard) => {
        sentCalls.push({ opId, guard });
        return sampleResult(11);
      },
      refreshAfterTick: refresh,
    });
    expect(second).toEqual({ kind: 'ok', result: sampleResult(11) });
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(pendingOpRef.current).toBeNull();

    // 3回目（意図した連続実行）: 新しい op-2 を発行する
    const third = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId, guard) => {
        sentCalls.push({ opId, guard });
        return sampleResult(12);
      },
      refreshAfterTick: vi.fn().mockResolvedValue(undefined),
    });
    expect(third).toEqual({ kind: 'ok', result: sampleResult(12) });
    expect(sentCalls.map((c) => c.opId)).toEqual(['op-1', 'op-1', 'op-2']);
  });

  it('結果不明エラー後に盤面世代が変わった場合は旧操作IDを引き継がず新操作IDを発行する', async () => {
    const pendingOpRef = { current: null as PendingManualTickOp | null };
    const sentOpIds: string[] = [];
    let seq = 0;
    const createOpId = () => `op-${++seq}`;

    await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId) => {
        sentOpIds.push(opId);
        throw new ApiError(0, 'network error');
      },
      refreshAfterTick: vi.fn(),
    });
    expect(pendingOpRef.current?.opId).toBe('op-1');

    // 別盤面での実行では op-1 を再利用せず op-2 を使う
    const second = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardB,
      createOpId,
      triggerTick: async (opId) => {
        sentOpIds.push(opId);
        return sampleResult(1);
      },
      refreshAfterTick: vi.fn().mockResolvedValue(undefined),
    });
    expect(second).toEqual({ kind: 'ok', result: sampleResult(1) });
    expect(sentOpIds).toEqual(['op-1', 'op-2']);
    expect(pendingOpRef.current).toBeNull();
  });

  it('Tick確定後の画面再取得だけ失敗した場合は確定結果と再取得失敗を分離し、操作IDも解放する', async () => {
    const pendingOpRef = { current: null as PendingManualTickOp | null };
    const refreshErr = new Error('adminMe failed');

    const outcome = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId: () => 'op-confirmed',
      triggerTick: async () => sampleResult(7),
      refreshAfterTick: async () => {
        throw refreshErr;
      },
    });

    expect(outcome.kind).toBe('ok');
    if (outcome.kind === 'ok') {
      expect(outcome.result.tick_number).toBe(7);
      expect(outcome.refreshError).toBe(refreshErr);
    }
    expect(pendingOpRef.current).toBeNull();
  });

  it('4xx（403/409等）の明確な拒否では操作IDを保持しない', async () => {
    const pendingOpRef = { current: null as PendingManualTickOp | null };
    const outcome = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId: () => 'op-rejected',
      triggerTick: async () => {
        throw new ApiError(409, '盤面またはシーズンが変更されています');
      },
      refreshAfterTick: vi.fn(),
    });
    expect(outcome.kind).toBe('error');
    if (outcome.kind === 'error') {
      expect(outcome.uncertain).toBe(false);
    }
    expect(pendingOpRef.current).toBeNull();
  });

  it('最終回と通常回の確認文言がAP補充・自動塗り省略仕様と一致する', () => {
    const finalMsg = buildManualTickConfirmMessage(99, 100);
    expect(finalMsg).toContain('最終Tick');
    expect(finalMsg).toContain('AP補充・自動塗りは行われません');

    const normalMsg = buildManualTickConfirmMessage(10, 100);
    expect(normalMsg).toContain('最終Tickに到達した場合はAP補充・自動塗りは省略され');

    const retryMsg = buildManualTickConfirmMessage(10, 100, true);
    expect(retryMsg).toContain('同じ操作IDで再確認・再試行します');
  });

  it('408 や 499 は結果不明として同じ操作IDを保持する', async () => {
    for (const status of [408, 499]) {
      const pendingOpRef = { current: null as PendingManualTickOp | null };
      const outcome = await runManualTickOperation({
        pendingOpRef,
        boardGuard: boardA,
        createOpId: () => `op-${status}`,
        triggerTick: async () => {
          throw new ApiError(status, 'timeout');
        },
        refreshAfterTick: vi.fn(),
      });
      expect(outcome.kind).toBe('error');
      if (outcome.kind === 'error') {
        expect(outcome.uncertain).toBe(true);
      }
      expect(pendingOpRef.current?.opId).toBe(`op-${status}`);
    }
  });

  it('初回の429は未実行確定でIDを解放し、結果不明後の再確認429は元IDと結果不明を維持して同じIDで確定後に次だけ新IDになる', async () => {
    const pendingOpRef = { current: null as PendingManualTickOp | null };
    const sentOpIds: string[] = [];
    let seq = 0;
    const createOpId = () => `op-${++seq}`;

    // 初回の429は明確な未実行拒否
    const initial429 = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId) => {
        sentOpIds.push(opId);
        throw new ApiError(429, 'リクエストが多すぎます');
      },
      refreshAfterTick: vi.fn(),
    });
    expect(initial429.kind).toBe('error');
    if (initial429.kind === 'error') {
      expect(initial429.uncertain).toBe(false);
    }
    expect(pendingOpRef.current).toBeNull();

    // 結果不明(504)の後に再確認で429が返っても元ID(op-2)と結果不明を維持する
    const uncertain = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId) => {
        sentOpIds.push(opId);
        throw new ApiError(504, 'Gateway Timeout');
      },
      refreshAfterTick: vi.fn(),
    });
    expect(uncertain.kind).toBe('error');
    if (uncertain.kind === 'error') {
      expect(uncertain.uncertain).toBe(true);
    }
    expect(pendingOpRef.current?.opId).toBe('op-2');

    const retry429 = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId) => {
        sentOpIds.push(opId);
        throw new ApiError(429, 'リクエストが多すぎます');
      },
      refreshAfterTick: vi.fn(),
    });
    expect(retry429.kind).toBe('error');
    if (retry429.kind === 'error') {
      expect(retry429.uncertain).toBe(true);
    }
    expect(pendingOpRef.current?.opId).toBe('op-2');

    // 同じ op-2 で確定結果を取得してID解放
    const confirmed = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId) => {
        sentOpIds.push(opId);
        return sampleResult(20);
      },
      refreshAfterTick: vi.fn().mockResolvedValue(undefined),
    });
    expect(confirmed).toEqual({ kind: 'ok', result: sampleResult(20) });
    expect(pendingOpRef.current).toBeNull();

    // 次の意図した実行だけが新ID(op-3)になる
    const nextRun = await runManualTickOperation({
      pendingOpRef,
      boardGuard: boardA,
      createOpId,
      triggerTick: async (opId) => {
        sentOpIds.push(opId);
        return sampleResult(21);
      },
      refreshAfterTick: vi.fn().mockResolvedValue(undefined),
    });
    expect(nextRun).toEqual({ kind: 'ok', result: sampleResult(21) });
    expect(sentOpIds).toEqual(['op-1', 'op-2', 'op-2', 'op-2', 'op-3']);
  });
});
