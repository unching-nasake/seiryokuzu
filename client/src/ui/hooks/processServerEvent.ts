import { handleDiplomacyServerEvent } from './serverEvent/diplomacyEvents';
import { handleFactionMemberServerEvent } from './serverEvent/factionMemberEvents';
import { handleLifecycleNotificationServerEvent } from './serverEvent/lifecycleEvents';
import { handleSeasonRulesServerEvent } from './serverEvent/seasonRulesEvents';
import { ServerEventDeps } from './serverEvent/types';

export type { ServerEventDeps } from './serverEvent/types';

const ONLINE_USERS_MODAL_REFRESH_EVENTS = new Set([
  'online_users',
  'faction_member_joined',
  'faction_member_left',
  'faction_member_kicked',
  'faction_created',
  'faction_seceded',
  'faction_deleted',
  'faction_extinct',
  'faction_updated',
  'cession_accepted',
  'season_reset',
  'map_regenerated',
  'resync_required',
  'metadata_resync_required',
]);

/**
 * WebSocket 経由で受信したサーバーイベントを種別ごとのハンドラへディスパッチする
 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function processServerEvent(e: any, deps: ServerEventDeps): void {
  if (e.type === 'encirclement_changed') {
    if (Number.isSafeInteger(e.board_version)) {
      deps.refreshEncirclementTicks?.(false, true, e.board_version);
    } else {
      deps.refreshEncirclementTicks?.(true, true);
    }
    return;
  }
  if (['faction_extinct', 'faction_seceded', 'cession_accepted', 'faction_deleted'].includes(e.type)) {
    deps.refreshEncirclementTicks?.(true, true);
  }
  if (
    deps.modalRef.current === 'logs' &&
    e.type !== 'resync_required' &&
    e.type !== 'map_regenerated' &&
    e.type !== 'season_reset' &&
    e.type !== 'ap_granted' &&
    e.type !== 'ap_synced' &&
    e.type !== 'online_users' &&
    e.type !== 'encirclement_collapsed'
  ) {
    deps.setLogsLiveSignal((n) => n + 1);
  }

  if (
    deps.modalRef.current === 'online' &&
    typeof e.type === 'string' &&
    ONLINE_USERS_MODAL_REFRESH_EVENTS.has(e.type)
  ) {
    deps.setOnlineUsersLiveSignal((n) => n + 1);
  }

  if (e.type === 'batch_discount_debt_updated') {
    if (
      typeof e.debt_x100 === 'number' &&
      Number.isFinite(e.debt_x100) &&
      typeof e.ttl_ms === 'number' &&
      Number.isFinite(e.ttl_ms)
    ) {
      const replayCtx = deps.replayContextRef.current;
      let effectiveDebt = e.debt_x100;
      let effectiveTtlMs = e.ttl_ms;
      if (replayCtx) {
        const queuedAtMs = deps.replayItemQueuedAtRef.current;
        if (queuedAtMs <= 0) {
          // 保留時刻が不明で /me との前後関係を確定できない場合は再取得する
          deps.scheduleUserRefresh();
          return;
        }
        if (queuedAtMs < replayCtx.userFetchStartMs) {
          // /me 開始より前に届いた通知はすでに /me 応答へ反映済みのため上書きしない
          return;
        }
        // /me 飛行中に届いた通知は保留時間ぶん残期限を減算して適用し、
        // サーバー側の評価順序が曖昧なため最新残高も再取得する
        const elapsedMs = Math.max(0, Date.now() - queuedAtMs);
        effectiveTtlMs = Math.max(0, Math.trunc(e.ttl_ms) - elapsedMs);
        if (effectiveDebt > 0 && effectiveTtlMs <= 0) {
          effectiveDebt = 0;
        }
      }
      deps.updateBatchDiscountDebt?.(effectiveDebt, effectiveTtlMs, {
        source: 'ws',
        ...(typeof e.user_id === 'number' && Number.isFinite(e.user_id)
          ? { userId: e.user_id }
          : {}),
        ...(typeof e.faction_id === 'number' && Number.isFinite(e.faction_id)
          ? { factionId: e.faction_id }
          : {}),
        ...(typeof e.season_id === 'number' && Number.isFinite(e.season_id)
          ? { seasonId: e.season_id }
          : {}),
        ...(typeof e.map_generation === 'number' && Number.isFinite(e.map_generation)
          ? { mapGeneration: e.map_generation }
          : {}),
        ...(typeof e.batch_id === 'number' && Number.isFinite(e.batch_id)
          ? { batchId: e.batch_id }
          : {}),
        ...(typeof e.debt_version === 'number' && Number.isFinite(e.debt_version)
          ? { debtVersion: e.debt_version }
          : {}),
      });
      if (replayCtx) {
        deps.scheduleUserRefresh();
      }
    }
    return;
  }

  if (handleDiplomacyServerEvent(e, deps)) return;
  if (handleFactionMemberServerEvent(e, deps)) return;
  if (handleSeasonRulesServerEvent(e, deps)) return;
  handleLifecycleNotificationServerEvent(e, deps);
}
