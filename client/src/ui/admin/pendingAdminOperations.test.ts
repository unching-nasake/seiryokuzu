import { afterEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import { seedOperationKey } from './pendingAdminOperations';
import { runAdminApGrant, type PendingApGrant } from './adminApGrant';
import { runManualTickOperation, type PendingManualTickOp } from './manualTick';

const board = { adminId: 'admin', entityGeneration: 'board', expectedSeasonId: 1 };
const grant = { ...board, userId: 7, amount: 10, mode: 'add' as const };
const tickResult = {
  tick_number: 7, promoted_cores: 0, expired_old_cores: 0,
  changed_cell_count: 0, newly_extinct_factions: [],
};

afterEach(() => { vi.restoreAllMocks(); });

it('同じIDで再照合した後、先に送った要求の遅い401が再照合中のIDを消さない', async () => {
  const ap = new Map<string, PendingApGrant>();
  const pendingOpRef = { current: null as PendingManualTickOp | null };
  let rejectAp!: (reason: unknown) => void;
  let rejectTick!: (reason: unknown) => void;
  const lost = new ApiError(0, '応答なし');
  const send = vi.spyOn(api, 'adminDebugGrantAp')
    .mockImplementationOnce(() => new Promise((_, reject) => { rejectAp = reject; }))
    .mockRejectedValueOnce(lost);
  const triggerTick = vi.fn()
    .mockImplementationOnce(() => new Promise((_, reject) => { rejectTick = reject; }))
    .mockRejectedValueOnce(lost);
  const job = { pendingOpRef, boardGuard: board, triggerTick, refreshAfterTick: vi.fn() };
  const firstGrant = runAdminApGrant(ap, grant, 1);
  const firstTick = runManualTickOperation(job);
  await runAdminApGrant(ap, grant, 1);
  await runManualTickOperation(job);
  rejectAp(new ApiError(401, '失効'));
  rejectTick(new ApiError(401, '失効'));
  await Promise.all([firstGrant, firstTick]);
  expect([...ap.values()][0]?.operationId).toBe(send.mock.calls[0][0].operation_id);
  expect(pendingOpRef.current?.opId).toBe(triggerTick.mock.calls[0][0]);
});

it('移動元で表示できなかった確定応答は、移動先で照合してから解放する', async () => {
  const ap = new Map<string, PendingApGrant>();
  const pendingOpRef = { current: null as PendingManualTickOp | null };
  const send = vi.spyOn(api, 'adminDebugGrantAp').mockResolvedValue({ ok: true, updated_count: 1, ap: 60 });
  const triggerTick = vi.fn().mockResolvedValue(tickResult);
  const job = { pendingOpRef, boardGuard: board, triggerTick, refreshAfterTick: vi.fn() };
  await runAdminApGrant(ap, grant, 1, () => false);
  await runManualTickOperation({ ...job, isCurrent: () => false });
  expect(job.refreshAfterTick).not.toHaveBeenCalled();
  await runAdminApGrant(ap, grant, 1);
  await runManualTickOperation(job);
  expect(send.mock.calls[1][0].operation_id).toBe(send.mock.calls[0][0].operation_id);
  expect(triggerTick.mock.calls[1][0]).toBe(triggerTick.mock.calls[0][0]);
  expect(ap.size).toBe(0);
  expect(pendingOpRef.current).toBeNull();
  expect(job.refreshAfterTick).toHaveBeenCalledOnce();
});

it('Tick確定後も画面再取得中に離脱したら、再照合まで操作IDを保持する', async () => {
  const pendingOpRef = { current: null as PendingManualTickOp | null };
  let active = true;
  await runManualTickOperation({
    pendingOpRef, boardGuard: board, triggerTick: async () => tickResult,
    createOpId: () => 'pending', isCurrent: () => active,
    refreshAfterTick: async () => { active = false; },
  });
  expect(pendingOpRef.current?.opId).toBe('pending');
});

it('別のAP操作を挟んでも対象ごとに未確定のIDを照合する', async () => {
  const ap = new Map<string, PendingApGrant>();
  const send = vi.spyOn(api, 'adminDebugGrantAp')
    .mockRejectedValueOnce(new ApiError(0, '応答なし'))
    .mockResolvedValue({ ok: true, updated_count: 1, ap: 60 });
  await runAdminApGrant(ap, grant, 1);
  await runAdminApGrant(ap, { ...grant, amount: 30 }, 1);
  await runAdminApGrant(ap, { ...grant, userId: 8 }, 1);
  await runAdminApGrant(ap, grant, 1);
  const ids = send.mock.calls.map(([request]) => request.operation_id);
  expect(new Set(ids.slice(0, 3)).size).toBe(3);
  expect(ids[3]).toBe(ids[0]);
  expect(ap.size).toBe(0);
});

it('AP操作の保存期間を過ぎた再試行は送らず、明示した次の操作だけ新規に送る', async () => {
  const ap = new Map<string, PendingApGrant>();
  const send = vi.spyOn(api, 'adminDebugGrantAp')
    .mockRejectedValueOnce(new ApiError(0, '応答なし'))
    .mockResolvedValue({ ok: true, updated_count: 1, ap: 60 });
  const now = vi.spyOn(Date, 'now').mockReturnValue(0);
  await runAdminApGrant(ap, grant, 1);
  now.mockReturnValue(7 * 24 * 60 * 60 * 1000);
  const expired = await runAdminApGrant(ap, grant, 1);
  expect(expired).toMatchObject({ kind: 'error', error: expect.objectContaining({ message: expect.stringContaining('照合期間') }) });
  expect(send).toHaveBeenCalledOnce();
  await runAdminApGrant(ap, grant, 1);
  expect(send.mock.calls[1][0].operation_id).not.toBe(send.mock.calls[0][0].operation_id);
});

it('再起動後も初回の確認条件で照合し、盤面再生成時には分離する', async () => {
  const pending = new Map<string, PendingApGrant>();
  const send = vi.spyOn(api, 'adminDebugGrantAp').mockRejectedValue(new ApiError(0, '応答なし'));
  for (const userId of [null, 7]) {
    const start = send.mock.calls.length;
    const action = { ...grant, userId, mode: userId === null ? 'set' as const : 'add' as const };
    await runAdminApGrant(pending, { ...action, entityGeneration: 's1-b1111111111111111-m4-e5' }, 2);
    await runAdminApGrant(pending, { ...action, entityGeneration: 's1-b2222222222222222-m0-e5' }, 3);
    await runAdminApGrant(pending, { ...action, entityGeneration: 's1-b2222222222222222-m1-e6' }, 3);
    expect(send.mock.calls[start + 1]).toEqual(send.mock.calls[start]);
    expect(send.mock.calls[start + 2][0].operation_id).not.toBe(send.mock.calls[start][0].operation_id);
  }
});

it('初期AP固定の勢力生成は上限だけ変わっても照合できる', () => {
  const seed = { entity_generation: 's1-b1111111111111111-m0-e1', faction_count: 4, members_per_faction: 1,
    initial_ap: 100, place_initial_core: true, expected_max_ap: 1000 };
  const changed = { ...seed, expected_max_ap: 1100 };
  expect(seedOperationKey(changed)).toBe(seedOperationKey(seed));
  expect(seedOperationKey({ ...changed, initial_ap: 101 })).not.toBe(seedOperationKey(seed));
  expect(seedOperationKey({ ...changed, entity_generation: 's1-b1111111111111111-m1-e2' })).not.toBe(seedOperationKey(seed));
});
