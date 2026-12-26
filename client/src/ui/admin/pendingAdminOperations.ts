import { createContext } from 'preact';
import { useContext, useMemo } from 'preact/hooks';
import type { PendingApGrant } from './adminApGrant';
import type { PendingManualTickOp } from './manualTick';

export interface PendingCaptureOp {
  entityGeneration: string;
  operationId: string;
  adminKey: string;
}

export interface PendingSeedOp {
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
