import { createContext } from 'preact';
import { useContext, useMemo } from 'preact/hooks';
import type { PendingApGrant } from './adminApGrant';
import type { PendingManualTickOp } from './manualTick';

export interface PendingCaptureOp {
  entityGeneration: string;
  operationId: string;
  adminKey: string;
}

// 起動ごとに変わる部分は照合キーから外し、照会には記録時の完全な世代を送る。
// 形式を確認できない世代は文字列全体の一致だけを許す。
export function adminBoardScope(generation: string) {
  const match = /^s(\d+)-b[0-9a-f]{16}-m\d+-e(\d+)$/.exec(generation);
  return match ? ['board', match[1], match[2]] : ['exact', generation];
}

// 上限は初回の楽観ロック条件。利用者が指定した生成内容だけで照合先を探す。
export function seedOperationKey(input: {
  entity_generation: string; faction_count: number; members_per_faction: number;
  initial_ap: number; place_initial_core: boolean;
}) {
  return JSON.stringify([adminBoardScope(input.entity_generation), input.faction_count,
    input.members_per_faction, input.initial_ap, input.place_initial_core]);
}

export interface PendingSeedOp {
  expectedMaxAp: number;
  entityGeneration: string;
  adminId: string;
  key: string;
  operationId: string;
}

interface PendingAdminOperations {
  pendingManualTickOpRef: { current: PendingManualTickOp | null };
  pendingCaptures: Map<string, PendingCaptureOp>;
  pendingSeedOps: Map<string, PendingSeedOp>;
  pendingApGrants: Map<string, PendingApGrant>;
}

// 地図と管理画面の往復でコンポーネントが破棄されても、同じアプリ内では結果不明の操作を照合する。
export const PendingAdminOperationsContext = createContext<PendingAdminOperations | null>(null);

export function usePendingAdminOperations(): PendingAdminOperations {
  const shared = useContext(PendingAdminOperationsContext);
  return useMemo(() => shared ?? {
    pendingManualTickOpRef: { current: null },
    pendingCaptures: new Map<string, PendingCaptureOp>(),
    pendingSeedOps: new Map<string, PendingSeedOp>(),
    pendingApGrants: new Map<string, PendingApGrant>(),
  }, [shared]);
}
