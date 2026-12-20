import { createContext } from 'preact';
import { useContext, useMemo } from 'preact/hooks';
import type { PendingApGrant } from './adminApGrant';
import type { PendingManualTickOp } from './manualTick';

interface PendingAdminOperations {
  pendingManualTickOpRef: { current: PendingManualTickOp | null };
  pendingApGrants: Map<string, PendingApGrant>;
}

// 地図と管理画面の往復でコンポーネントが破棄されても、同じアプリ内では結果不明の操作を照合する。
export const PendingAdminOperationsContext = createContext<PendingAdminOperations | null>(null);

export function usePendingAdminOperations(): PendingAdminOperations {
  const shared = useContext(PendingAdminOperationsContext);
  return useMemo(() => shared ?? {
    pendingManualTickOpRef: { current: null },
    pendingApGrants: new Map<string, PendingApGrant>(),
  }, [shared]);
}
