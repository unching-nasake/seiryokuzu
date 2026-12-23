import { describe, expect, it } from 'vitest';
import type { DiplomacyState, UserProfile } from '../../shared/protocol';
import {
  evaluateUserSyncDecision,
  isUserFetchContextCurrent,
  mergeFetchedUserProfile,
  resolveAuthoritativeDiplomacySeq,
  type UserFetchContext,
  type UserSyncLatestState,
} from './userSyncHelpers';

function makeUser(overrides?: Partial<UserProfile>): UserProfile {
  return {
    id: 1,
    username: 'alice',
    faction_id: 10,
    ap: 50,
    logout_id: 'logout-1',
    permissions: {
      is_leader: true,
      is_vice_leader: false,
      can_recolor: true,
      can_declare_war: true,
      can_ceasefire: true,
      can_approve_join: true,
      can_kick: true,
      can_edit_auto_paint: true,
      can_manage_diplomacy: true,
      can_manage_faction: true,
    },
    faction_allow_auto_paint: true,
    faction_allow_member_declare_war: false,
    faction_allow_member_recolor: true,
    incoming_join_requests: 0,
    auto_paint_enabled: true,
    auto_paint_pct: 50,
    auto_paint_ap_mode: 'percent',
    auto_paint_reserve_ap: 10,
    auto_paint_mode: 'all',
    auto_paint_target_layers: 1,
    auto_paint_targets: { rects: [], cells: [] },
    auto_paint_strategy: 'expand',
    auto_paint_strategy_faction_id: 0,
    auto_paint_version: 2,
    ...overrides,
  } as unknown as UserProfile;
}

function makeCtx(overrides?: Partial<UserFetchContext>): UserFetchContext {
  return {
    userGen: 3,
    refreshGen: 5,
    apVerAtStart: 1,
    autoPaintVerAtStart: 1,
    factionRoleVerAtStart: 1,
    discountDebtVerAtStart: 1,
    startedBeforeWsConnect: false,
    seqAtStart: 10,
    diplomacySeqAtStart: 10,
    userFetchStartMs: 1000,
    diplomacyFetchStartMs: 1000,
    ...overrides,
  };
}

function makeLatest(overrides?: Partial<UserSyncLatestState>): UserSyncLatestState {
  return {
    userGen: 3,
    refreshGen: 5,
    currentUser: makeUser(),
    apVersion: 1,
    autoPaintVersion: 1,
    factionRoleVersion: 1,
    wsGen: 4,
    wsAuthIdentity: { wsGen: 4, userId: 1, logoutId: 'logout-1' },
    wsIdentityMismatchReconnectCount: 0,
    wsIdentityMismatchNoticeShown: false,
    maxWsIdentityMismatchReconnects: 2,
    ...overrides,
  };
}

describe('userSyncHelpers', () => {
  it('世代照合：userGen または refreshGen が進んだ旧 /me 応答は無効と判定する', () => {
    expect(isUserFetchContextCurrent({ userGen: 3, refreshGen: 5 }, { userGen: 3, refreshGen: 5 })).toBe(true);
    expect(isUserFetchContextCurrent({ userGen: 2, refreshGen: 5 }, { userGen: 3, refreshGen: 5 })).toBe(false);
    expect(isUserFetchContextCurrent({ userGen: 3, refreshGen: 4 }, { userGen: 3, refreshGen: 5 })).toBe(false);
    expect(isUserFetchContextCurrent({ userGen: 3 }, { userGen: 3, refreshGen: 99 })).toBe(true);

    const staleDecision = evaluateUserSyncDecision(
      makeUser(),
      makeCtx({ userGen: 2 }),
      makeLatest({ userGen: 3 })
    );
    expect(staleDecision).toEqual({ valid: false });
  });

  it('初回接続（startedBeforeWsConnect）では盤面世代・残高版を固定せずゲストからログインへ遷移する', () => {
    const me = makeUser({
      id: 7,
      faction_id: 20,
      batch_discount_debt_x100: 150,
      batch_discount_debt_ttl_ms: 5000,
      batch_discount_debt_season_id: 2,
      batch_discount_debt_map_generation: 3,
      batch_discount_debt_version: 9,
      batch_discount_active_batches: [[11, 5000]],
    });
    const decision = evaluateUserSyncDecision(
      me,
      makeCtx({ startedBeforeWsConnect: true, discountDebtVerAtStart: 4, seqAtStart: 8 }),
      makeLatest({
        currentUser: null,
        wsAuthIdentity: null,
      })
    );

    expect(decision.valid).toBe(true);
    if (!decision.valid) return;
    expect(decision.switched).toBe(false);
    expect(decision.wasGuest).toBe(true);
    expect(decision.wsIdentityAction).toBe('none');
    expect(decision.discountDebtUpdate).toEqual({
      debtX100: 150,
      ttlMs: 5000,
      meta: {
        source: 'profile',
        userId: 7,
        factionId: 20,
        seasonId: 2,
        activeBatches: [[11, 5000]],
        versionAtStart: 4,
      },
    });
  });

  it('ログイン切替（id または logout_id 変更）では旧ユーザー状態をマージせず新本人へリセットする', () => {
    const prev = makeUser({ id: 1, logout_id: 'logout-old', ap: 99, faction_id: 10 });
    const next = makeUser({ id: 1, logout_id: 'logout-new', ap: 12, faction_id: 30 });
    const decision = evaluateUserSyncDecision(
      next,
      makeCtx({ apVerAtStart: 1, factionRoleVerAtStart: 1 }),
      makeLatest({
        currentUser: prev,
        apVersion: 5,
        factionRoleVersion: 5,
      })
    );

    expect(decision.valid).toBe(true);
    if (!decision.valid) return;
    expect(decision.switched).toBe(true);
    expect(decision.wasGuest).toBe(true);
    expect(decision.nextUser.ap).toBe(12);
    expect(decision.nextUser.faction_id).toBe(30);
    expect(decision.wsIdentityAction).toBe('reset_to_new_user');
  });

  it('resolveAuthoritativeDiplomacySeq は初期化直後(-1)や別所属を拒否し、旧形式・現行形式の一致時のみ版番号を返す', () => {
    const user = { id: 1, faction_id: 20 };
    const legacyDip = { wars: [], truces: [], alliances: [] } as unknown as DiplomacyState;
    const currentDipMatch = {
      wars: [],
      truces: [],
      alliances: [],
      viewer_user_id: 1,
      viewer_faction_id: 20,
    } as unknown as DiplomacyState;
    const currentDipOldFaction = {
      wars: [],
      truces: [],
      alliances: [],
      viewer_user_id: 1,
      viewer_faction_id: 10,
    } as unknown as DiplomacyState;

    // 初期化直後 (appliedDiplomacySeq = -1) は旧形式・現行形式とも照合不可
    expect(resolveAuthoritativeDiplomacySeq(legacyDip, user, 10, -1)).toBe(-1);
    expect(resolveAuthoritativeDiplomacySeq(currentDipMatch, user, 10, -1)).toBe(-1);

    // 旧形式（viewer_* 省略）は appliedDiplomacySeq >= 0 のとき最小値を返す
    expect(resolveAuthoritativeDiplomacySeq(legacyDip, user, 10, 8)).toBe(8);
    expect(resolveAuthoritativeDiplomacySeq(legacyDip, user, 6, 8)).toBe(6);

    // 現行形式は本人・所属一致時のみ返し、別所属では -1
    expect(resolveAuthoritativeDiplomacySeq(currentDipMatch, user, 10, 12)).toBe(10);
    expect(resolveAuthoritativeDiplomacySeq(currentDipOldFaction, user, 10, 12)).toBe(-1);
  });

  it('再接続・WS 本人照合：不一致時は上限まで再接続し、上限到達後は通知のみ、旧サーバー未確認は再接続しない', () => {
    const me = makeUser({ id: 1, logout_id: 'logout-new' });

    const dReconnect = evaluateUserSyncDecision(
      me,
      makeCtx(),
      makeLatest({
        currentUser: me,
        wsAuthIdentity: { wsGen: 4, userId: 1, logoutId: 'logout-stale' },
        wsIdentityMismatchReconnectCount: 1,
        maxWsIdentityMismatchReconnects: 2,
      })
    );
    expect(dReconnect.valid && dReconnect.wsIdentityAction).toBe('reconnect');

    const dNotice = evaluateUserSyncDecision(
      me,
      makeCtx(),
      makeLatest({
        currentUser: me,
        wsAuthIdentity: { wsGen: 4, userId: 999, logoutId: 'other' },
        wsIdentityMismatchReconnectCount: 2,
        wsIdentityMismatchNoticeShown: false,
        maxWsIdentityMismatchReconnects: 2,
      })
    );
    expect(dNotice.valid && dNotice.wsIdentityAction).toBe('show_mismatch_notice');

    const dLegacy = evaluateUserSyncDecision(
      me,
      makeCtx(),
      makeLatest({
        currentUser: me,
        wsAuthIdentity: { wsGen: 4, userId: null, logoutId: null, unverifiedLegacy: true },
      })
    );
    expect(dLegacy.valid && dLegacy.wsIdentityAction).toBe('none');

    const dMatched = evaluateUserSyncDecision(
      me,
      makeCtx(),
      makeLatest({
        currentUser: me,
        wsAuthIdentity: { wsGen: 4, userId: 1, logoutId: 'logout-new' },
      })
    );
    expect(dMatched.valid && dMatched.wsIdentityAction).toBe('clear_mismatch');
  });

  it('遅延した /me と WS 通知の到着順：飛行中に WS で更新された AP・所属/役職・自動塗りを巻き戻さず、新しい auto_paint_version は採用する', () => {
    const curUser = makeUser({
      id: 1,
      ap: 80,
      faction_id: 20,
      faction_allow_auto_paint: false,
      auto_paint_enabled: false,
      auto_paint_pct: 30,
      auto_paint_version: 5,
    });
    const staleMe = makeUser({
      id: 1,
      ap: 50,
      faction_id: 10,
      faction_allow_auto_paint: true,
      auto_paint_enabled: true,
      auto_paint_pct: 90,
      auto_paint_version: 4,
    });

    // WS 通知が先に到着して apVersion / factionRoleVersion / autoPaintVersion が進んだ後に古い /me が到着
    const mergedStale = mergeFetchedUserProfile(
      staleMe,
      { apVerAtStart: 1, autoPaintVerAtStart: 1, factionRoleVerAtStart: 1 },
      { currentUser: curUser, apVersion: 2, autoPaintVersion: 2, factionRoleVersion: 2 }
    );
    expect(mergedStale.ap).toBe(80);
    expect(mergedStale.faction_id).toBe(20);
    expect(mergedStale.faction_allow_auto_paint).toBe(false);
    expect(mergedStale.auto_paint_enabled).toBe(false);
    expect(mergedStale.auto_paint_pct).toBe(30);
    expect(mergedStale.auto_paint_version).toBe(5);

    // 同一勢力で /me の auto_paint_version が最新より大きい場合は /me 側を採用する
    const newerMe = makeUser({
      id: 1,
      ap: 50,
      faction_id: 20,
      auto_paint_enabled: true,
      auto_paint_pct: 75,
      auto_paint_version: 6,
    });
    const mergedNewer = mergeFetchedUserProfile(
      newerMe,
      { apVerAtStart: 1, autoPaintVerAtStart: 1, factionRoleVerAtStart: 1 },
      { currentUser: curUser, apVersion: 1, autoPaintVersion: 2, factionRoleVersion: 1 }
    );
    expect(mergedNewer.auto_paint_enabled).toBe(true);
    expect(mergedNewer.auto_paint_pct).toBe(75);
    expect(mergedNewer.auto_paint_version).toBe(6);
  });

  it('旧 /me（上限10000）を保留→AP設定通知で上限5000→旧応答解放でも max_ap が10000に戻らず、後続の最新 /me や設定変更は適用する', () => {
    const curUser = makeUser({ id: 1, ap: 4000, max_ap: 5000 });
    const staleMe = makeUser({ id: 1, ap: 4500, max_ap: 10000 });

    // 1) apVersion は同じでも seasonStatusGen が進んでいるため、実残高は /me の値を受け入れつつ max_ap は 5000 を維持する
    const mergedStale = mergeFetchedUserProfile(
      staleMe,
      { apVerAtStart: 3, seasonStatusGenAtStart: 1, autoPaintVerAtStart: 1 },
      {
        currentUser: curUser,
        apVersion: 3,
        seasonStatusGen: 2,
        latestEffectiveMaxAp: 5000,
        autoPaintVersion: 1,
      }
    );
    expect(mergedStale.max_ap).toBe(5000);
    expect(mergedStale.ap).toBe(4500);

    // 2) 未ログイン状態から初回 /me 飛行中に設定通知で 5000 に変わった場合も 5000 を採用する
    const mergedFromGuest = mergeFetchedUserProfile(
      staleMe,
      { apVerAtStart: 0, seasonStatusGenAtStart: 1, autoPaintVerAtStart: 0 },
      {
        currentUser: null,
        apVersion: 0,
        seasonStatusGen: 2,
        latestEffectiveMaxAp: 5000,
        autoPaintVersion: 0,
      }
    );
    expect(mergedFromGuest.max_ap).toBe(5000);

    // 3) 以降の正当な /me（開始世代が最新と一致）では新しい上限（終盤倍率 15000 等）をそのまま適用する
    const freshMe = makeUser({ id: 1, ap: 4500, max_ap: 15000 });
    const mergedFresh = mergeFetchedUserProfile(
      freshMe,
      { apVerAtStart: 3, seasonStatusGenAtStart: 2, autoPaintVerAtStart: 1 },
      {
        currentUser: curUser,
        apVersion: 3,
        seasonStatusGen: 2,
        latestEffectiveMaxAp: 15000,
        autoPaintVersion: 1,
      }
    );
    expect(mergedFresh.max_ap).toBe(15000);
  });
});
