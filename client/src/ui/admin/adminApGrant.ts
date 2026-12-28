import { adminBoardScope } from './pendingAdminOperations';
import { api } from '../../shared/api';
import { isUncertainAdminOperation } from './adminSession';

interface ApGrant {
  adminId?: string;
  entityGeneration: string;
  userId: number | null;
  amount: number;
  mode: 'set' | 'add';
}

export interface PendingApGrant extends ApGrant {
  operationId: string;
  startedAt: number;
  expectedCount?: number;
}

// サーバーの ADMIN_AP_OP_RETENTION_SECS を過ぎると同じIDでも再適用され得る。
const AP_OPERATION_RETENTION_MS = 7 * 24 * 60 * 60 * 1000;

function createAdminApOperationId(): string {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  return `ap-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;
}

function grantKey(grant: ApGrant) {
  return JSON.stringify([grant.adminId, adminBoardScope(grant.entityGeneration), grant.userId, grant.amount, grant.mode]);
}

export function matchesPendingApGrant(pending: Map<string, PendingApGrant>, grant: ApGrant): boolean {
  return pending.has(grantKey(grant));
}

/** 再認証を挟んでも、同じ管理者・盤面・操作の結果が不明な間は同じIDで照合する。 */
export async function runAdminApGrant(
  pending: Map<string, PendingApGrant>, grant: ApGrant, userCount: number,
  isCurrent: () => boolean = () => true
) {
  const key = grantKey(grant);
  const previous = pending.get(key);
  if (previous && Date.now() - previous.startedAt >= AP_OPERATION_RETENTION_MS) {
    pending.delete(key);
    return {
      kind: 'error' as const, uncertain: false,
      error: new Error('前回のAP操作の照合期間（7日）を過ぎたため送信を中止しました。残高と管理ログを確認してください。次回は新規操作になります。'),
    };
  }
  // 同じIDでも要求ごとに参照を分け、移動前の遅い応答で再照合中のIDを消さない。
  const op = previous ? { ...previous } : { ...grant, expectedCount: grant.userId === null ? userCount : undefined, operationId: createAdminApOperationId(), startedAt: Date.now() };
  pending.set(key, op);
  const release = () => {
    if (pending.get(key) === op && isCurrent()) pending.delete(key);
  };
  try {
    const result = await api.adminDebugGrantAp({
      entity_generation: op.entityGeneration,
      expected_max_ap: op.mode === 'set' ? op.amount : undefined,
      expected_user_count: op.expectedCount,
      user_id: op.userId,
      amount: op.amount,
      mode: op.mode,
      operation_id: op.operationId,
    });
    release();
    return { kind: 'ok' as const, result };
  } catch (error) {
    const uncertain = isUncertainAdminOperation(error, previous !== undefined);
    if (!uncertain) release();
    return { kind: 'error' as const, error, uncertain };
  }
}
