import { DiplomacyState, UserProfile } from '../../shared/protocol';
import type { BatchDiscountDebtMeta } from '../multiSelect/types';
import type { WsAuthIdentity } from './gameWorkers/types';

/** `/api/auth/me` 取得開始時点のクライアント状態スナップショット */
export interface UserFetchContext {
  userGen: number;
  refreshGen?: number;
  apVerAtStart: number;
  seasonStatusGenAtStart?: number;
  autoPaintVerAtStart: number;
  factionRoleVerAtStart?: number;
  discountDebtVerAtStart?: number;
  startedBeforeWsConnect: boolean;
  seqAtStart: number;
  diplomacySeqAtStart?: number;
  userFetchStartMs: number;
  diplomacyFetchStartMs: number;
}

/** 応答適用時点の最新クライアント状態 */
export interface UserSyncLatestState {
  userGen: number;
  refreshGen: number;
  currentUser: UserProfile | null;
  apVersion: number;
  seasonStatusGen?: number;
  latestEffectiveMaxAp?: number;
  autoPaintVersion: number;
  factionRoleVersion?: number;
  wsGen: number;
  wsAuthIdentity: WsAuthIdentity | null | undefined;
  wsIdentityMismatchReconnectCount: number;
  wsIdentityMismatchNoticeShown: boolean;
  maxWsIdentityMismatchReconnects: number;
}

export type WsIdentitySyncAction =
  | 'reset_to_new_user'
  | 'reconnect'
  | 'show_mismatch_notice'
  | 'clear_mismatch'
  | 'none';

export interface DiscountDebtSyncPayload {
  debtX100: number;
  ttlMs: number;
  meta: BatchDiscountDebtMeta;
}

export type UserSyncDecision =
  | { valid: false }
  | {
      valid: true;
      switched: boolean;
      wasGuest: boolean;
      nextUser: UserProfile;
      wsIdentityAction: WsIdentitySyncAction;
      discountDebtUpdate: DiscountDebtSyncPayload | null;
    };

/** 取得開始時の世代が最新の世代と一致し、応答・エラーを適用してよいか判定する */
export function isUserFetchContextCurrent(
  ctx: Pick<UserFetchContext, 'userGen' | 'refreshGen'>,
  latest: { userGen: number; refreshGen: number }
): boolean {
  if (ctx.userGen !== latest.userGen) return false;
  if (ctx.refreshGen !== undefined && ctx.refreshGen !== latest.refreshGen) return false;
  return true;
}

/**
 * 取得した `/api/auth/me` 応答を、取得開始時のバージョンと適用時の最新状態と照合してマージする。
 * 飛行中に WS 等で更新された AP・所属/役職・自動塗り設定の巻き戻りを防ぐ。
 */
export function mergeFetchedUserProfile(
  me: UserProfile,
  ctx: Pick<
    UserFetchContext,
    'apVerAtStart' | 'seasonStatusGenAtStart' | 'autoPaintVerAtStart' | 'factionRoleVerAtStart'
  >,
  latest: Pick<
    UserSyncLatestState,
    | 'currentUser'
    | 'apVersion'
    | 'seasonStatusGen'
    | 'latestEffectiveMaxAp'
    | 'autoPaintVersion'
    | 'factionRoleVersion'
  >
): UserProfile {
  const curUser = latest.currentUser;
  const maxApStale =
    ctx.seasonStatusGenAtStart !== undefined &&
    latest.seasonStatusGen !== undefined &&
    ctx.seasonStatusGenAtStart !== latest.seasonStatusGen;
  if (!curUser || curUser.id !== me.id) {
    if (
      maxApStale &&
      typeof latest.latestEffectiveMaxAp === 'number' &&
      Number.isFinite(latest.latestEffectiveMaxAp) &&
      latest.latestEffectiveMaxAp > 0
    ) {
      return { ...me, max_ap: Math.round(latest.latestEffectiveMaxAp) };
    }
    return me;
  }
  let result = me;
  if (ctx.apVerAtStart !== latest.apVersion) {
    result = { ...result, ap: curUser.ap };
  }
  // AP残高版(apVersion)とは別に、飛行中に設定通知や終盤変更で上限が進んだ場合は旧/meのmax_apで巻き戻さない
  if (maxApStale) {
    const newerMaxAp =
      typeof latest.latestEffectiveMaxAp === 'number' &&
      Number.isFinite(latest.latestEffectiveMaxAp) &&
      latest.latestEffectiveMaxAp > 0
        ? Math.round(latest.latestEffectiveMaxAp)
        : curUser.max_ap;
    result = { ...result, max_ap: newerMaxAp };
  }
  // /api/auth/me 飛行中に WS で所属・役職・勢力方針の変更を受けた場合は、古い応答での巻き戻りを防ぐ
  if (
    ctx.factionRoleVerAtStart !== undefined &&
    latest.factionRoleVersion !== undefined &&
    ctx.factionRoleVerAtStart !== latest.factionRoleVersion
  ) {
    result = {
      ...result,
      faction_id: curUser.faction_id,
      permissions: curUser.permissions,
      faction_allow_auto_paint: curUser.faction_allow_auto_paint,
      faction_allow_member_declare_war: curUser.faction_allow_member_declare_war,
      faction_allow_member_recolor: curUser.faction_allow_member_recolor,
      incoming_join_requests: curUser.incoming_join_requests,
    };
  }
  // 同一勢力所属のまま /api/auth/me 飛行中に新しい自動塗り設定を受信した場合、
  // または応答の auto_paint_version が現在より古い場合は巻き戻りを防ぐ
  if (curUser.faction_id === result.faction_id) {
    const curVer =
      typeof curUser.auto_paint_version === 'number' && Number.isFinite(curUser.auto_paint_version)
        ? curUser.auto_paint_version
        : undefined;
    const meVer =
      typeof me.auto_paint_version === 'number' && Number.isFinite(me.auto_paint_version)
        ? me.auto_paint_version
        : undefined;
    const shouldKeepCurrentAutoPaint =
      curUser.faction_id !== me.faction_id ||
      (curVer !== undefined && meVer !== undefined && meVer < curVer) ||
      (ctx.autoPaintVerAtStart !== undefined &&
        ctx.autoPaintVerAtStart !== latest.autoPaintVersion &&
        !(curVer !== undefined && meVer !== undefined && meVer > curVer));
    if (shouldKeepCurrentAutoPaint) {
      result = {
        ...result,
        auto_paint_enabled: curUser.auto_paint_enabled,
        auto_paint_pct: curUser.auto_paint_pct,
        auto_paint_ap_mode: curUser.auto_paint_ap_mode,
        auto_paint_reserve_ap: curUser.auto_paint_reserve_ap,
        auto_paint_mode: curUser.auto_paint_mode,
        auto_paint_target_layers: curUser.auto_paint_target_layers,
        auto_paint_targets: curUser.auto_paint_targets,
        auto_paint_strategy: curUser.auto_paint_strategy,
        auto_paint_strategy_faction_id: curUser.auto_paint_strategy_faction_id,
        ...(curVer !== undefined ? { auto_paint_version: curVer } : {}),
      };
    }
  }
  return result;
}

/**
 * `/api/auth/me` 応答の有効性・本人切替・WS 本人照合・端数債務・外交照合を一括で純粋判定する。
 * 開始時コンテキスト (`ctx`) と適用時最新状態 (`latest`) を分離して扱う。
 */
export function evaluateUserSyncDecision(
  me: UserProfile,
  ctx: UserFetchContext,
  latest: UserSyncLatestState
): UserSyncDecision {
  if (!isUserFetchContextCurrent(ctx, latest)) {
    return { valid: false };
  }

  const previous = latest.currentUser;
  const switched =
    previous !== null && (previous.id !== me.id || previous.logout_id !== me.logout_id);
  const wasGuest = previous === null || switched;
  const nextUser = switched
    ? me
    : mergeFetchedUserProfile(me, ctx, {
        currentUser: previous,
        apVersion: latest.apVersion,
        autoPaintVersion: latest.autoPaintVersion,
        factionRoleVersion: latest.factionRoleVersion,
      });

  let wsIdentityAction: WsIdentitySyncAction = 'none';
  if (switched) {
    wsIdentityAction = 'reset_to_new_user';
  } else {
    const wsIdentity = latest.wsAuthIdentity;
    if (!wsIdentity?.unverifiedLegacy) {
      const wsIdentityMismatch =
        wsIdentity !== undefined &&
        wsIdentity !== null &&
        wsIdentity.wsGen === latest.wsGen &&
        (wsIdentity.userId !== nextUser.id ||
          (wsIdentity.logoutId !== null &&
            nextUser.logout_id !== undefined &&
            wsIdentity.logoutId !== nextUser.logout_id));
      if (wsIdentityMismatch) {
        if (latest.wsIdentityMismatchReconnectCount < latest.maxWsIdentityMismatchReconnects) {
          wsIdentityAction = 'reconnect';
        } else if (!latest.wsIdentityMismatchNoticeShown) {
          wsIdentityAction = 'show_mismatch_notice';
        }
      } else if (
        wsIdentity !== undefined &&
        wsIdentity !== null &&
        wsIdentity.wsGen === latest.wsGen
      ) {
        wsIdentityAction = 'clear_mismatch';
      }
    }
  }

  let discountDebtUpdate: DiscountDebtSyncPayload | null = null;
  if (
    typeof me.batch_discount_debt_x100 === 'number' &&
    typeof me.batch_discount_debt_ttl_ms === 'number'
  ) {
    discountDebtUpdate = {
      debtX100: me.batch_discount_debt_x100,
      ttlMs: me.batch_discount_debt_ttl_ms,
      meta: {
        source: 'profile',
        userId: nextUser.id,
        factionId: nextUser.faction_id,
        seasonId: me.batch_discount_debt_season_id,
        // 初回 WS 接続前に開始した /me は接続後の盤面世代・残高版を確定させない（再起動後の 0 世代受理を妨げない）
        ...(ctx.startedBeforeWsConnect
          ? {}
          : {
              mapGeneration: me.batch_discount_debt_map_generation,
              debtVersion: me.batch_discount_debt_version,
            }),
        ...(Array.isArray(me.batch_discount_active_batches)
          ? { activeBatches: me.batch_discount_active_batches }
          : {}),
        versionAtStart: ctx.discountDebtVerAtStart,
      },
    };
  }

  return {
    valid: true,
    switched,
    wasGuest,
    nextUser,
    wsIdentityAction,
    discountDebtUpdate,
  };
}

/**
 * 外交データと対応する適用済み版番号が、現在のユーザー・所属に対する有効な一覧かを判定し、
 * 通知照合に使える版番号を返す（未取得・初期化直後・別本人/別所属の場合は -1）。
 */
export function resolveAuthoritativeDiplomacySeq(
  diplomacy: DiplomacyState | null | undefined,
  user: Pick<UserProfile, 'id' | 'faction_id'>,
  seqAtStart: number,
  appliedDiplomacySeq: number
): number {
  if (!diplomacy || appliedDiplomacySeq < 0) {
    return -1;
  }
  const dipMatchesViewer =
    (diplomacy.viewer_user_id === undefined || diplomacy.viewer_user_id === user.id) &&
    (diplomacy.viewer_faction_id === undefined || diplomacy.viewer_faction_id === user.faction_id);
  return dipMatchesViewer ? Math.min(seqAtStart, appliedDiplomacySeq) : -1;
}
