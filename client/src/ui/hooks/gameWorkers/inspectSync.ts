import type { DiplomacyState, FactionSummary } from '../../../shared/protocol';

// Worker ごとに直近の送信条件だけを保持し、接続・盤面の切替時には同サイズでも破棄する。
export const inspectContexts = new WeakMap<Worker, {
  revision: number;
  diplomacy: DiplomacyState;
  factions: FactionSummary[];
  userId?: number;
  factionId?: number;
  canDeclareWar?: boolean;
  canRecolor?: boolean;
  singleSupport?: boolean;
  width: number;
  height: number;
}>();
