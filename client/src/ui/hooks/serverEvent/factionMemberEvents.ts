import { api, ApiError } from '../../../shared/api';
import { sanitizeHighlightCells } from '../../../shared/notifications';
import { confirmPendingSecessionByEvent } from '../../../shared/secessionOutcome';
import {
  FactionSummary,
  getJoinPolicyLabel,
  JOIN_POLICY_CLOSED,
  UserProfile,
} from '../../../shared/protocol';
import { clearUserFactionMembership } from '../../appHelpers';
import { clearCellMetaCache } from '../../HudSubcomponents';
import {
  clearCessionConfirmForFaction,
  clearCessionPreviewIfMatched,
  clearOutgoingJoinAndCooldown,
  filterDiplomacyWithoutFaction,
} from './helpers';
import { ServerEventDeps } from './types';

// 本人情報の取得前に届いたイベントは取得結果に反映済み。再生時に新しい所属や権限を戻さない。
function wasQueuedBeforeUserFetch(deps: ServerEventDeps): boolean {
  const replay = deps.replayContextRef.current;
  if (!replay) return false;
  return replay.hasItemSeq
    ? replay.seqOverride <= (replay.userSeqAtStart ?? replay.seqOverride)
    : deps.replayItemQueuedAtRef.current <= replay.userFetchStartMs;
}

function recordResolvedJoinReqSeq(deps: ServerEventDeps, targetFid: number, applicantUid: number) {
  if (targetFid > 0 && applicantUid > 0) {
    const key = `${targetFid}:${applicantUid}`;
    deps.resolvedJoinReqSeqRef.current.set(key, ++deps.notifSeqRef.current);
    if (deps.resolvedJoinReqSeqRef.current.size > 200) {
      const oldestKey = deps.resolvedJoinReqSeqRef.current.keys().next().value;
      if (oldestKey !== undefined) {
        deps.resolvedJoinReqSeqRef.current.delete(oldestKey);
      }
    }
  }
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function handleFactionMemberServerEvent(e: any, deps: ServerEventDeps): boolean {
  if (e.type === 'protection_expired') {
    const curUser = deps.stateRef.current.user;
    const fid = Number(e.faction_id ?? 0);
    if (fid > 0) {
      // 受信前に開始された旧勢力一覧応答が保護残Tickを巻き戻さないよう世代を進める
      deps.listFactionsGenRef.current += 1;
      const clearProt = (list: FactionSummary[]): FactionSummary[] =>
        list.map((f) => (f.id === fid ? { ...f, protection_remaining_ticks: 0 } : f));
      deps.stateRef.current = {
        ...deps.stateRef.current,
        factions: clearProt(deps.stateRef.current.factions),
      };
      deps.setFactions(clearProt);
    }
    if (curUser && fid > 0 && curUser.faction_id === fid) {
      const expMsg = e.faction_name
        ? `自勢力「${e.faction_name}」の設立後保護期間が終了しました`
        : '自勢力の設立後保護期間が終了しました';
      deps.pushNotification('faction', '保護期間終了', expMsg, 'info', { pushTarget: true });
    }
    deps.setFactionRefreshSeq((n) => n + 1);
    deps.scheduleListFactions();
    return true;
  }

  if (e.type === 'faction_join_request_created') {
    const curUser = deps.stateRef.current.user;
    const targetFid = Number(e.faction_id);
    const applicantUid = Number(e.user_id);
    if (curUser?.id === applicantUid) {
      if (!wasQueuedBeforeUserFetch(deps)) deps.scheduleUserRefresh();
      return true;
    }
    if (curUser && curUser.faction_id === targetFid) {
      const replayCtx = deps.replayContextRef.current;
      if (curUser.permissions.can_manage_members) {
        const arrivedBeforeUserFetch = wasQueuedBeforeUserFetch(deps);
        const skipStaleJoinReq = Boolean(
          arrivedBeforeUserFetch &&
            !(curUser.incoming_join_requests ?? []).some((r) => r.user_id === applicantUid)
        );
        if (!skipStaleJoinReq) {
          deps.pushNotification('join_request', '参加申請', `${e.username} から参加申請が届きました`, 'success', {
            pushTarget: true,
            actionKind: 'join_request',
            actionTargetId: applicantUid,
            ...(replayCtx ? { seqOverride: replayCtx.seqOverride } : {}),
          });
        }
        if (!replayCtx || !arrivedBeforeUserFetch) {
          deps.setFactionRefreshSeq((n) => n + 1);
          deps.scheduleUserRefresh();
        }
      } else {
        // 権限付与直後のレースに備え最新ユーザー情報を取得し、管理権限があれば通知する（他リクエストと世代競合させない）
        deps.setFactionRefreshSeq((n) => n + 1);
        const expectedUid = curUser.id;
        const reqAuthGen = deps.authGenRef.current;
        const reqSeasonId = deps.stateRef.current.season.season_id;
        const startUserGen = deps.userGenRef.current;
        const apVerAtStart = deps.apVersionRef.current;
        const autoPaintVerAtStart = deps.autoPaintVersionRef?.current;
        const factionRoleVerAtStart = deps.factionRoleVersionRef?.current;
        const jGen = ++deps.joinCheckGenRef.current;
        const seqAtStart = deps.notifSeqRef.current;
        void api
          .getMe()
          .then((me) => {
            if (deps.unmountedRef.current || deps.authGenRef.current !== reqAuthGen) return;
            if (deps.stateRef.current.season.season_id !== reqSeasonId) return;
            if (me.id !== expectedUid || me.logout_id !== curUser.logout_id) {
              deps.scheduleUserRefresh();
              return;
            }
            let appliedSelf = false;
            // 開始前・開始後に他の getMe() が動いておらず、自身が最新の参加申請チェックである場合のみ反映する
            if (
              jGen === deps.joinCheckGenRef.current &&
              deps.userGenRef.current === startUserGen &&
              deps.appliedUserGenRef.current === startUserGen
            ) {
              appliedSelf = true;
              const nextUser = deps.applyFetchedUserProfile(
                me,
                apVerAtStart,
                autoPaintVerAtStart,
                factionRoleVerAtStart
              );
              deps.stateRef.current = { ...deps.stateRef.current, user: nextUser };
              deps.setUser(nextUser);
              if (deps.appliedUserSeqRef) {
                deps.appliedUserSeqRef.current = Math.max(deps.appliedUserSeqRef.current, seqAtStart);
              }
              deps.reconcileJoinRequestNotifications(nextUser, seqAtStart);
            }
            const latestUser = deps.stateRef.current.user;
            if (!latestUser || latestUser.id !== expectedUid || latestUser.faction_id !== targetFid) {
              return;
            }
            if (deps.joinPermRevokedSeqRef.current > seqAtStart && !latestUser.permissions.can_manage_members) {
              return;
            }
            const resolvedSeq = deps.resolvedJoinReqSeqRef.current.get(`${targetFid}:${applicantUid}`) ?? 0;
            if (resolvedSeq > seqAtStart) return;
            // 開始後に発行された refreshUserOnly / executeRefreshMetadata が既に反映済みならそちらで判定し、幽霊通知を防ぐ
            const checkUser = deps.appliedUserGenRef.current > startUserGen ? latestUser : me;
            if (
              checkUser.id === expectedUid &&
              checkUser.faction_id === targetFid &&
              checkUser.permissions.can_manage_members &&
              (checkUser.incoming_join_requests ?? []).some((r) => r.user_id === applicantUid)
            ) {
              const hasInFlightNewerGetMe =
                deps.userGenRef.current > startUserGen && deps.appliedUserGenRef.current <= startUserGen;
              deps.pushNotification(
                'join_request',
                '参加申請',
                `${e.username} から参加申請が届きました`,
                'success',
                {
                  pushTarget: true,
                  actionKind: 'join_request',
                  actionTargetId: applicantUid,
                  ...(hasInFlightNewerGetMe ? { seqOverride: seqAtStart } : {}),
                }
              );
            }
            // 開始前から飛行中だった古い getMe() によりスキップされた場合は最新化して UI の申請一覧を補完する
            if (
              !appliedSelf &&
              deps.userGenRef.current === startUserGen &&
              deps.appliedUserGenRef.current < startUserGen
            ) {
              deps.scheduleUserRefresh();
            }
          })
          .catch((err) => {
            if (
              !deps.unmountedRef.current &&
              deps.authGenRef.current === reqAuthGen &&
              deps.userGenRef.current === startUserGen &&
              err instanceof ApiError &&
              err.status === 401
            ) {
              deps.resetPrivateStateOnAuthLoss();
            }
          });
      }
    }
    return true;
  }

  if (e.type === 'faction_join_request_resolved') {
    const curUser = deps.stateRef.current.user;
    const targetFid = Number(e.faction_id ?? 0);
    const applicantUid = Number(e.user_id);
    const reflected = wasQueuedBeforeUserFetch(deps);
    if (!reflected) recordResolvedJoinReqSeq(deps, targetFid, applicantUid);
    if (curUser && curUser.id === applicantUid) {
      const accepted = Boolean(e.accepted);
      deps.pushNotification(
        'join_request',
        accepted ? '参加承認' : '参加拒否',
        `${e.faction_name} への参加申請が${accepted ? '承認' : '拒否'}されました`,
        accepted ? 'success' : 'info',
        { pushTarget: true }
      );
      deps.setFactionRefreshSeq((n) => n + 1);
      void deps.refreshMetadata();
    } else if (curUser && curUser.faction_id === Number(e.faction_id)) {
      if (!reflected) deps.markActionNotificationsRead('join_request', applicantUid);
      deps.setFactionRefreshSeq((n) => n + 1);
      deps.scheduleUserRefresh();
      deps.scheduleListFactions();
    }
    return true;
  }

  if (e.type === 'faction_join_request_invalidated') {
    const curUser = deps.stateRef.current.user;
    const targetFid = Number(e.faction_id ?? 0);
    const applicantUid = Number(e.user_id ?? 0);
    const reflected = wasQueuedBeforeUserFetch(deps);
    if (curUser?.id === applicantUid && e.reason === 'cancelled') {
      if (!reflected) deps.scheduleUserRefresh();
      return true;
    }
    if (!reflected) recordResolvedJoinReqSeq(deps, targetFid, applicantUid);
    if (curUser && curUser.faction_id === targetFid && targetFid > 0) {
      if (!reflected) deps.markActionNotificationsRead('join_request', applicantUid);
      if (e.reason === 'joined_other') {
        const joinedName =
          typeof e.joined_faction_name === 'string' && e.joined_faction_name.length > 0
            ? e.joined_faction_name
            : '他の勢力';
        deps.pushNotification(
          'join_request',
          '参加申請無効',
          `${e.username} は別勢力「${joinedName}」へ参加したため、勢力「${e.faction_name}」への参加申請は無効になりました`,
          'info',
          { pushTarget: true }
        );
      }
      deps.setFactionRefreshSeq((n) => n + 1);
      deps.scheduleUserRefresh();
    } else if (e.reason === 'policy_changed' && curUser && curUser.faction_id <= 0 && targetFid > 0) {
      if (!reflected) clearOutgoingJoinAndCooldown(deps, curUser, targetFid);
      const fname =
        typeof e.faction_name === 'string' && e.faction_name.length > 0
          ? e.faction_name
          : `勢力#${targetFid}`;
      const cancelMsg =
        Number(e.join_policy) === JOIN_POLICY_CLOSED
          ? `勢力「${fname}」が参加禁止に変更されたため、参加申請が取り消されました`
          : `勢力「${fname}」が自由参加に変更されたため、参加申請は取り消されました（直接参加できます）`;
      deps.pushNotification('join_request', '参加申請取り消し', cancelMsg, 'info');
      deps.setFactionRefreshSeq((n) => n + 1);
      deps.scheduleUserRefresh();
    }
    return true;
  }

  if (e.type === 'faction_member_joined') {
    const curUser = deps.stateRef.current.user;
    if (curUser && curUser.faction_id === Number(e.faction_id) && curUser.id !== Number(e.user_id)) {
      deps.pushNotification('faction', 'メンバー参加', `${e.username} が勢力「${e.faction_name}」に参加しました`, 'success');
    }
    return true;
  }

  if (e.type === 'faction_member_left') {
    const curUser = deps.stateRef.current.user;
    if (curUser && curUser.faction_id === Number(e.faction_id) && curUser.id !== Number(e.user_id)) {
      deps.pushNotification('faction', 'メンバー脱退', `${e.username} が勢力「${e.faction_name}」から脱退しました`, 'info');
    }
    clearCellMetaCache();
    return true;
  }

  if (e.type === 'faction_member_kicked') {
    const curUser = deps.stateRef.current.user;
    const kickedUid = Number(e.user_id);
    if (curUser && curUser.id === kickedUid) {
      const kickedFid = Number(e.faction_id);
      if (curUser.faction_id === kickedFid && !wasQueuedBeforeUserFetch(deps)) {
        deps.markActionNotificationsRead('join_request');
        deps.markActionNotificationsRead('ceasefire_offer');
        deps.markActionNotificationsRead('cession_offer');
        if (deps.factionRoleVersionRef) deps.factionRoleVersionRef.current += 1;
        deps.stateRef.current = { ...deps.stateRef.current, user: clearUserFactionMembership(curUser) };
        deps.setUser((prev) =>
          prev && prev.id === kickedUid && prev.faction_id === kickedFid ? clearUserFactionMembership(prev) : prev
        );
      }
      deps.pushNotification('faction', '勢力追放', `勢力「${e.faction_name}」から追放されました`, 'error', { pushTarget: true });
      deps.setFactionRefreshSeq((n) => n + 1);
      void deps.refreshMetadata();
    } else if (
      curUser &&
      curUser.faction_id === Number(e.faction_id) &&
      curUser.id !== Number(e.actor_user_id)
    ) {
      deps.pushNotification('faction', 'メンバー追放', `${e.username} が勢力「${e.faction_name}」から追放されました`, 'info');
    }
    clearCellMetaCache();
    return true;
  }

  if (e.type === 'faction_leader_transferred') {
    const curUser = deps.stateRef.current.user;
    if (
      curUser &&
      (curUser.faction_id === Number(e.faction_id) || curUser.id === Number(e.new_leader_user_id))
    ) {
      if (Number(e.actor_user_id ?? 0) !== curUser.id) {
        if (curUser.id === Number(e.new_leader_user_id)) {
          deps.pushNotification('faction', '勢力主就任', `あなたが勢力「${e.faction_name}」の新しい勢力主になりました`, 'success', { pushTarget: true });
        } else {
          deps.pushNotification(
            'faction',
            '勢力主交代',
            `${e.new_leader_username} が勢力「${e.faction_name}」の新しい勢力主になりました`,
            'info'
          );
        }
      }
      deps.setFactionRefreshSeq((n) => n + 1);
      deps.scheduleUserRefresh();
    }
    return true;
  }

  if (e.type === 'faction_permissions_updated') {
    const curUser = deps.stateRef.current.user;
    if (curUser && curUser.faction_id === Number(e.faction_id) && curUser.id === Number(e.user_id)) {
      const nextIsVice = Boolean(e.is_vice_leader);
      const roleText = nextIsVice ? '副主に任命されました' : '副主を解任されました';
      const applyPermUpdate = (prev: UserProfile): UserProfile => {
        if (prev.faction_id !== Number(e.faction_id) || prev.permissions.is_leader) return prev;
        const policyWar = prev.faction_allow_member_declare_war === true;
        const policyRecolor = prev.faction_allow_member_recolor === true;
        return {
          ...prev,
          permissions: {
            ...prev.permissions,
            is_vice_leader: nextIsVice,
            can_declare_war:
              e.can_declare_war !== undefined ? Boolean(e.can_declare_war) : nextIsVice || policyWar,
            can_ceasefire:
              e.can_ceasefire !== undefined ? Boolean(e.can_ceasefire) : nextIsVice,
            can_manage_members:
              e.can_manage_members !== undefined ? Boolean(e.can_manage_members) : nextIsVice,
            can_recolor:
              e.can_recolor !== undefined ? Boolean(e.can_recolor) : nextIsVice || policyRecolor,
          },
          ...(nextIsVice ? {} : { incoming_join_requests: [] }),
        };
      };
      if (!wasQueuedBeforeUserFetch(deps)) {
        if (deps.factionRoleVersionRef) deps.factionRoleVersionRef.current += 1;
        const nextUser = applyPermUpdate(curUser);
        deps.stateRef.current = { ...deps.stateRef.current, user: nextUser };
        deps.setUser((prev) => (prev ? applyPermUpdate(prev) : prev));
        if (!nextUser.permissions.can_manage_members) {
          deps.joinPermRevokedSeqRef.current = ++deps.notifSeqRef.current;
          deps.markActionNotificationsRead('join_request');
        }
        if (!nextUser.permissions.can_ceasefire) {
          deps.markActionNotificationsRead('ceasefire_offer');
        }
        if (!nextUser.permissions.is_leader && !nextUser.permissions.is_vice_leader) {
          deps.markActionNotificationsRead('cession_offer');
          deps.setCessionConfirm(null);
        }
      }
      deps.pushNotification(
        'faction',
        '役職変更',
        `勢力「${e.faction_name}」の${roleText}`,
        'info',
        { pushTarget: true }
      );
      deps.setFactionRefreshSeq((n) => n + 1);
      deps.scheduleUserRefresh();
    }
    return true;
  }

  if (e.type === 'faction_extinct') {
    const curUser = deps.stateRef.current.user;
    const extinctFid = Number(e.faction_id ?? 0);
    const replayCtx = deps.replayContextRef.current;
    const wasMyFactionBeforeReload = Boolean(
      replayCtx && curUser && curUser.faction_id === 0 && replayCtx.preReloadFactionId === extinctFid
    );
    const isMyFaction = Boolean((curUser && curUser.faction_id === extinctFid) || wasMyFactionBeforeReload);
    if (extinctFid > 0) {
      deps.markActionNotificationsRead('ceasefire_offer', extinctFid);
      deps.markActionNotificationsRead('point_request', extinctFid);
      deps.listFactionsGenRef.current += 1;
      deps.changeFactionDisplay?.(rows => rows.filter(f => f.id !== extinctFid));
      deps.setFactions((prev) => prev.filter((f) => f.id !== extinctFid));
      deps.setPinnedFactionId((prev) => (prev === extinctFid ? 0 : prev));
      deps.setPendingWar((prev) =>
        prev && (isMyFaction || prev.targetFactionId === extinctFid) ? null : prev
      );
      deps.diplomacyGenRef.current += 1;
      deps.stateRef.current = {
        ...deps.stateRef.current,
        diplomacy: filterDiplomacyWithoutFaction(deps.stateRef.current.diplomacy, extinctFid),
      };
      deps.setDiplomacy((prev) => filterDiplomacyWithoutFaction(prev, extinctFid));
      // 滅亡済み勢力宛ての送信キュー項目は FIFO 順と AP 同期を保ったまま交戦補完対象から外す
      for (const queued of deps.sentActionQueueRef.current) {
        if (
          queued &&
          typeof queued === 'object' &&
          (queued as { warTargetFactionId?: number }).warTargetFactionId === extinctFid
        ) {
          delete (queued as { warTargetFactionId?: number }).warTargetFactionId;
        }
      }
      clearCessionPreviewIfMatched(
        deps,
        (curPreview) => curPreview.from_faction_id === extinctFid || curPreview.to_faction_id === extinctFid
      );
      clearCessionConfirmForFaction(deps, extinctFid);
      if (isMyFaction) {
        deps.markActionNotificationsRead('join_request');
        deps.markActionNotificationsRead('ceasefire_offer');
        deps.markActionNotificationsRead('cession_offer');
        if (curUser && curUser.faction_id === extinctFid) {
          if (deps.recentExtinctMyFactionRef) {
            deps.recentExtinctMyFactionRef.current = {
              factionId: extinctFid,
              userId: typeof curUser.id === 'number' ? curUser.id : null,
              logoutId: curUser.logout_id ?? null,
              seasonId: deps.stateRef.current.season.season_id,
              tickNumber:
                typeof e.tick_number === 'number' && Number.isFinite(e.tick_number)
                  ? Math.trunc(e.tick_number)
                  : null,
            };
          }
          if (deps.factionRoleVersionRef) deps.factionRoleVersionRef.current += 1;
          const cleared = clearUserFactionMembership(curUser);
          deps.stateRef.current = { ...deps.stateRef.current, user: cleared };
          deps.setUser((prev) =>
            prev && prev.faction_id === extinctFid ? clearUserFactionMembership(prev) : prev
          );
        }
        deps.scheduleUserRefresh();
      } else if (curUser) {
        clearOutgoingJoinAndCooldown(deps, curUser, extinctFid);
      }
    }
    const isMyFactionInvolved =
      isMyFaction ||
      Boolean(
        curUser && curUser.faction_id > 0 && curUser.faction_id === Number(e.destroyed_by_faction_id ?? 0)
      );
    if (isMyFactionInvolved) {
      if (e.reason === 'empty_faction') {
        deps.pushNotification(
          'faction',
          isMyFaction ? '自勢力解散' : '勢力解散',
          isMyFaction
            ? `自勢力「${e.faction_name}」が無人・無領土のため解散しました`
            : `勢力「${e.faction_name}」が無人・無領土のため解散しました`,
          'war',
          { localOnly: true }
        );
      } else {
        const reasonText = e.reason === 'no_territory' ? '全領土を失い' : '中核マスを全て失い';
        const message =
          isMyFaction && e.seceded_by_username && e.seceded_faction_name
            ? `${e.seceded_by_username} が「${e.seceded_faction_name}」として分離独立したため、自勢力「${e.faction_name}」は滅亡（解散）しました`
            : isMyFaction
              ? `自勢力「${e.faction_name}」が${reasonText}滅亡（解散）しました`
              : `勢力「${e.faction_name}」が${reasonText}滅亡しました`;
        deps.pushNotification(
          'faction',
          isMyFaction ? '自勢力滅亡' : '勢力滅亡',
          message,
          'war',
          isMyFaction ? { pushTarget: !e.seceded_by_username } : { pushTarget: false, localOnly: true }
        );
      }
    }
    clearCellMetaCache();
    deps.setFactionRefreshSeq((n) => n + 1);
    deps.scheduleJitteredMetadataRefresh();
    return true;
  }

  if (e.type === 'core_attacked') {
    const curUser = deps.stateRef.current.user;
    if (curUser && curUser.faction_id === Number(e.defender_faction_id)) {
      const highlightCells = sanitizeHighlightCells(e.cells);
      const attackerName = String(e.attacker_name ?? '');
      const cellsCount = highlightCells?.length ?? 0;
      const rawCapturedCount = Number(e.captured_count);
      const count =
        Number.isInteger(rawCapturedCount) && rawCapturedCount > cellsCount
          ? rawCapturedCount
          : cellsCount;
      const msg =
        count > 1
          ? `「${attackerName}」に領土を ${count} マス奪われました！`
          : `「${attackerName}」に領土を奪われました！`;
      deps.pushNotification(
        'war',
        '侵略された！',
        msg,
        'war',
        { pushTarget: true, highlightCells }
      );
    }
    return true;
  }

  if (e.type === 'encirclement_captured') {
    const curUser = deps.stateRef.current.user;
    if (curUser && curUser.faction_id === Number(e.victim_faction_id)) {
      const highlightCells = sanitizeHighlightCells(e.cells);
      const capturerName =
        typeof e.capturing_faction_name === 'string' && e.capturing_faction_name.length > 0
          ? e.capturing_faction_name
          : `勢力 #${Number(e.capturing_faction_id ?? 0)}`;
      const rawCount = Number(e.captured_count);
      const count =
        Number.isInteger(rawCount) && rawCount > 0 ? rawCount : (highlightCells?.length ?? 0);
      const body = `勢力「${capturerName}」の包囲により孤立領土 ${count} マスが陥落しました`;
      deps.pushNotification(
        'war',
        '包囲による領土陥落',
        body,
        'war',
        { pushTarget: true, highlightCells }
      );
    }
    return true;
  }

  if (e.type === 'encirclement_collapsed') {
    if (Array.isArray(e.batches) && e.batches.length > 0) {
      const tickNumber =
        typeof e.tick_number === 'number' && Number.isFinite(e.tick_number)
          ? Math.trunc(e.tick_number)
          : null;
      deps.onEncirclementCollapsed?.(e.batches, tickNumber);
    }
    return true;
  }

  if (e.type === 'faction_settings_updated') {
    const curUser = deps.stateRef.current.user;
    if (curUser && curUser.faction_id === Number(e.faction_id)) {
      const applySettingsUpdate = (prev: UserProfile): UserProfile => {
        if (prev.faction_id !== Number(e.faction_id)) return prev;
        const nextAllowAuto =
          e.allow_auto_paint_changed && e.allow_auto_paint !== undefined
            ? Boolean(e.allow_auto_paint)
            : prev.faction_allow_auto_paint;
        const nextAllowWar =
          e.allow_member_declare_war_changed && e.allow_member_declare_war !== undefined
            ? Boolean(e.allow_member_declare_war)
            : Boolean(prev.faction_allow_member_declare_war);
        const nextAllowRecolor =
          e.allow_member_recolor_changed && e.allow_member_recolor !== undefined
            ? Boolean(e.allow_member_recolor)
            : Boolean(prev.faction_allow_member_recolor);
        const isLeaderOrVice = prev.permissions.is_leader || prev.permissions.is_vice_leader;
        return {
          ...prev,
          faction_allow_auto_paint: nextAllowAuto,
          faction_allow_member_declare_war: nextAllowWar,
          faction_allow_member_recolor: nextAllowRecolor,
          permissions: {
            ...prev.permissions,
            can_declare_war: isLeaderOrVice || nextAllowWar,
            can_ceasefire: isLeaderOrVice,
            can_recolor: isLeaderOrVice || nextAllowRecolor,
          },
        };
      };
      if (!wasQueuedBeforeUserFetch(deps)) {
        if (deps.factionRoleVersionRef) deps.factionRoleVersionRef.current += 1;
        const nextUser = applySettingsUpdate(curUser);
        deps.stateRef.current = { ...deps.stateRef.current, user: nextUser };
        deps.setUser((prev) => (prev ? applySettingsUpdate(prev) : prev));
      }
      if (curUser.id !== Number(e.actor_user_id)) {
        const changes: string[] = [];
        if (e.allow_auto_paint_changed) {
          changes.push(e.allow_auto_paint ? '自動塗りを許可' : '自動塗りを禁止');
        }
        if (e.allow_member_declare_war_changed) {
          changes.push(e.allow_member_declare_war ? 'メンバーの開戦を許可' : 'メンバーの開戦を制限');
        }
        if (e.allow_member_recolor_changed) {
          changes.push(e.allow_member_recolor ? 'メンバーの色変更を許可' : 'メンバーの色変更を制限');
        }
        if (e.join_policy_changed) {
          changes.push(`${getJoinPolicyLabel(Number(e.join_policy))}に変更`);
        }
        if (e.color_changed) {
          changes.push('勢力カラーを変更');
        }
        if (changes.length > 0) {
          deps.pushNotification(
            'faction',
            '勢力設定変更',
            `勢力「${e.faction_name}」の設定が変更されました（${changes.join('・')}）`,
            'info',
            { localOnly: true }
          );
        }
      }
      deps.setFactionRefreshSeq((n) => n + 1);
      deps.scheduleUserRefresh();
    }
    return true;
  }

  if (e.type === 'faction_created' || e.type === 'faction_seceded') {
    deps.listFactionsGenRef.current += 1;
    const id = Number(e.faction_id);
    const name = e.name;
    const color_id = e.color_id;
    deps.changeFactionDisplay?.(rows => {
      if (!Number.isInteger(id) || id <= 0 || typeof name !== 'string' ||
          !name.trim() || !Number.isInteger(color_id)) return rows;
      return [...rows.filter(f => f.id !== id), { id, name, color_id }];
    }, true);
  }

  if (e.type === 'faction_created') {
    if (e.name && deps.stateRef.current.user?.id !== Number(e.leader_user_id)) {
      deps.addToast(`新勢力「${e.name}」が設立されました`, 'info');
    } else if (deps.stateRef.current.user?.id === Number(e.leader_user_id)) {
      deps.scheduleUserRefresh();
    }
    deps.setFactionRefreshSeq((n) => n + 1);
    deps.scheduleListFactions();
    return true;
  }

  if (e.type === 'faction_seceded') {
    const curUser = deps.stateRef.current.user;
    const newLeaderUid = Number(e.leader_user_id ?? 0);
    const originFid = Number(e.origin_faction_id ?? 0);
    const isSelf = Boolean(curUser && curUser.id === newLeaderUid);
    const isOriginMember = Boolean(
      curUser && !isSelf && curUser.faction_id > 0 && curUser.faction_id === originFid
    );
    if (isSelf) {
      confirmPendingSecessionByEvent({
        boardId: typeof e.board_id === "string" ? e.board_id : undefined,
        generation: typeof e.board_generation === "string" ? e.board_generation : undefined,
        factionId: Number(e.faction_id ?? 0),
        leaderUserId: newLeaderUid,
        originFactionId: originFid,
        name: typeof e.name === 'string' ? e.name : '',
        colorId: Number(e.color_id ?? -1),
        secededCells:
          typeof e.seceded_cells === 'number' ? e.seceded_cells : undefined,
        coreCount: typeof e.core_count === 'number' ? e.core_count : undefined,
        originExtinct: Boolean(e.origin_extinct),
      });
      if (curUser?.faction_id === originFid && !wasQueuedBeforeUserFetch(deps)) {
        deps.markActionNotificationsRead('join_request');
        deps.markActionNotificationsRead('ceasefire_offer');
        deps.markActionNotificationsRead('cession_offer');
        deps.setCessionConfirm(null);
      }
      deps.scheduleUserRefresh();
    } else if (e.name && e.origin_faction_name) {
      if (e.origin_extinct) {
        deps.addToast(
          `${e.leader_name ?? 'メンバー'} が「${e.origin_faction_name}」から分離独立し、新勢力「${e.name}」を設立しました`,
          'info'
        );
      } else if (isOriginMember) {
        deps.pushNotification(
          'war',
          '分離独立・開戦！',
          `${e.leader_name ?? 'メンバー'} が「${e.name}」として分離独立し、「${e.origin_faction_name}」と開戦しました`,
          'war',
          { pushTarget: true }
        );
      } else {
        deps.addToast(
          `${e.leader_name ?? 'メンバー'} が「${e.origin_faction_name}」から分離独立し、新勢力「${e.name}」を設立して開戦しました`,
          'info'
        );
      }
    }
    clearCellMetaCache();
    deps.setFactionRefreshSeq((n) => n + 1);
    deps.scheduleListFactions();
    deps.scheduleJitteredDiplomacyRefresh();
    return true;
  }

  if (e.type === 'faction_deleted') {
    const curUser = deps.stateRef.current.user;
    const deletedFid = Number(e.faction_id ?? 0);
    if (deletedFid > 0) {
      deps.markActionNotificationsRead('ceasefire_offer', deletedFid);
      deps.markActionNotificationsRead('point_request', deletedFid);
      deps.listFactionsGenRef.current += 1;
      deps.changeFactionDisplay?.(rows => rows.filter(f => f.id !== deletedFid));
      deps.setFactions((prev) => prev.filter((f) => f.id !== deletedFid));
      deps.setPinnedFactionId((prev) => (prev === deletedFid ? 0 : prev));
      deps.diplomacyGenRef.current += 1;
      deps.stateRef.current = {
        ...deps.stateRef.current,
        diplomacy: filterDiplomacyWithoutFaction(deps.stateRef.current.diplomacy, deletedFid),
      };
      deps.setDiplomacy((prev) => filterDiplomacyWithoutFaction(prev, deletedFid));
      clearCessionPreviewIfMatched(
        deps,
        (curPreview) => curPreview.from_faction_id === deletedFid || curPreview.to_faction_id === deletedFid
      );
      clearCessionConfirmForFaction(deps, deletedFid);
      const replayCtx = deps.replayContextRef.current;
      const wasMyFactionBeforeReload = Boolean(
        replayCtx && curUser && curUser.faction_id === 0 && replayCtx.preReloadFactionId === deletedFid
      );
      const isMyDeletedFaction = Boolean(
        curUser && (curUser.faction_id === deletedFid || wasMyFactionBeforeReload)
      );
      deps.setPendingWar((prev) =>
        prev && (isMyDeletedFaction || prev.targetFactionId === deletedFid) ? null : prev
      );
      if (isMyDeletedFaction && curUser) {
        deps.markActionNotificationsRead('join_request');
        deps.markActionNotificationsRead('ceasefire_offer');
        deps.markActionNotificationsRead('cession_offer');
        deps.markActionNotificationsRead('point_request');
        if (curUser.faction_id === deletedFid) {
          if (deps.factionRoleVersionRef) deps.factionRoleVersionRef.current += 1;
          const cleared = clearUserFactionMembership(curUser);
          deps.stateRef.current = { ...deps.stateRef.current, user: cleared };
          deps.setUser((prev) =>
            prev && prev.faction_id === deletedFid ? clearUserFactionMembership(prev) : prev
          );
        }
        const fname = e.name ? `「${e.name}」` : '';
        const isDissolved = e.reason === 'dissolved';
        if (!isDissolved || Number(e.actor_user_id ?? 0) !== curUser.id) {
          deps.pushNotification(
            'faction',
            isDissolved ? '勢力解散' : '勢力削除',
            isDissolved
              ? `所属勢力${fname}が勢力主により解散されました`
              : `所属勢力${fname}が管理者により削除されました`,
            isDissolved ? 'info' : 'error',
            { pushTarget: true }
          );
        }
      } else if (curUser) {
        clearOutgoingJoinAndCooldown(deps, curUser, deletedFid);
      }
    }
    clearCellMetaCache();
    deps.setFactionRefreshSeq((n) => n + 1);
    deps.scheduleJitteredMetadataRefresh();
    return true;
  }

  if (e.type === 'faction_updated') {
    const curUser = deps.stateRef.current.user;
    const targetFid = Number(e.faction_id ?? 0);
    const updatedName = typeof e.name === 'string' && e.name.trim().length > 0 ? e.name : undefined;
    const renameActorLabel =
      curUser && curUser.faction_id === targetFid && updatedName
        ? e.renamed_by_admin
          ? '管理者'
          : e.renamed_by_leader && curUser.id !== Number(e.actor_user_id)
            ? '勢力主'
            : null
        : null;
    if (renameActorLabel) {
      const msgText = e.old_name
        ? `${renameActorLabel}により所属勢力名が「${e.old_name}」から「${updatedName}」に変更されました`
        : `${renameActorLabel}により所属勢力名が「${updatedName}」に変更されました`;
      deps.pushNotification('faction', '勢力名変更', msgText, 'info',
        e.renamed_by_admin ? { pushTarget: true } : { pushTarget: false, localOnly: true });
    }
    const isPureRename = Boolean(
      (e.renamed_by_leader || e.renamed_by_admin) &&
        updatedName &&
        e.color_id === undefined &&
        e.join_policy === undefined &&
        !e.painters_cleared
    );
    let invalidatedInFlightList = false;
    if (
      targetFid > 0 &&
      (e.color_id !== undefined || e.join_policy !== undefined || updatedName !== undefined)
    ) {
      if (updatedName !== undefined || e.color_id !== undefined) {
        deps.changeFactionDisplay?.(rows => rows.map(f => f.id !== targetFid ? f : {
          ...f, name: updatedName ?? f.name,
          color_id: e.color_id === undefined ? f.color_id : Number(e.color_id),
        }));
      }
      // 取得中の /api/factions（別勢力の新設等を含み得る）を無効化した場合のみ後続取得を一度保証する
      invalidatedInFlightList = (deps.inFlightListFactionsCountRef?.current ?? 0) > 0 ||
        deps.pendingFactionsRef?.current?.gen === deps.listFactionsGenRef.current;
      // 飛行中の旧 /api/factions 応答で新しい勢力色・参加方針・勢力名が上書きされないよう世代を進める
      deps.listFactionsGenRef.current += 1;
      deps.setFactions((prev) =>
        prev.map((f) =>
          f.id === targetFid
            ? {
                ...f,
                ...(updatedName !== undefined ? { name: updatedName } : {}),
                ...(e.color_id !== undefined ? { color_id: Number(e.color_id) } : {}),
                ...(e.join_policy !== undefined ? { join_policy: Number(e.join_policy) } : {}),
              }
            : f
        )
      );
    }
    if (curUser && (curUser.faction_id === targetFid || curUser.id === Number(e.joined_user_id))) {
      deps.setFactionRefreshSeq((n) => n + 1);
      if (!isPureRename) {
        deps.scheduleUserRefresh();
      }
    }
    if (e.painters_cleared) {
      clearCellMetaCache();
    }
    // 一覧取得失敗後は部分更新だけでは未知の勢力を追加できない。
    const missingAfterFailure = isPureRename && targetFid > 0 && deps.listFactionsFailedRef?.current &&
      !deps.stateRef.current.factions.some(f => f.id === targetFid);
    if (missingAfterFailure || invalidatedInFlightList || (e.color_id === undefined && !e.faction_only && !isPureRename)) {
      deps.scheduleListFactions();
    }
    return true;
  }

  return false;
}
