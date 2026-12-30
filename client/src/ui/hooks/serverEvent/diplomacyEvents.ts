import { conferenceChanged } from '../../../shared/conferenceSync';
import { compareDiplomacyClock, extractDiplomacyClock } from '../../../shared/diplomacy';
import { DiplomacyState, FactionSummary } from '../../../shared/protocol';
import { clearCellMetaCache } from '../../HudSubcomponents';
import { pruneSelfAcceptedCeasefireEntries } from '../useNotificationController';
import {
  addWarToDiplomacy,
  clearCessionConfirmForFaction,
  clearCessionPreviewIfMatched,
  clearOutgoingJoinAndCooldown,
  filterDiplomacyWithoutFaction,
} from './helpers';
import { ServerEventDeps } from './types';

function applyProtectionChanges(deps: ServerEventDeps, ids: unknown, attacker = 0) {
  const brokenIds = new Set<number>();
  if (attacker > 0) brokenIds.add(attacker);
  if (Array.isArray(ids)) {
    for (const id of ids) {
      const num = Number(id);
      if (Number.isInteger(num) && num > 0) brokenIds.add(num);
    }
  }
  if (!brokenIds.size) return false;
  // 受信前に開始された旧勢力一覧応答が保護残Tickを巻き戻さないよう世代を進める。
  deps.listFactionsGenRef.current += 1;
  const clearProt = (list: FactionSummary[]): FactionSummary[] =>
    list.map(f => brokenIds.has(f.id) ? { ...f, protection_remaining_ticks: 0 } : f);
  deps.stateRef.current = {
    ...deps.stateRef.current,
    factions: clearProt(deps.stateRef.current.factions),
  };
  deps.setFactions(clearProt);
  deps.setFactionRefreshSeq(n => n + 1);
  return true;
}

function formatCessionCells(cells: number): string {
  return `${cells} マス`;
}

function filterDiplomacyWithoutCessionProposal(
  d: DiplomacyState,
  proposalId: number
): DiplomacyState {
  const prevCessions = d.cession_proposals ?? [];
  const nextCessions = prevCessions.filter((p) => p.id !== proposalId);
  if (nextCessions.length === prevCessions.length) {
    return d;
  }
  return {
    ...d,
    cession_proposals: nextCessions,
  };
}

function clearCessionConfirmByProposalId(deps: ServerEventDeps, proposalId: number) {
  if (proposalId <= 0) return;
  deps.setCessionConfirm((prev) => {
    if (!prev) return prev;
    if ((prev.kind === 'accept' || prev.kind === 'reject') && prev.proposalId === proposalId) {
      return null;
    }
    return prev;
  });
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function handleDiplomacyServerEvent(e: any, deps: ServerEventDeps): boolean {
  if (e.type === 'conference_changed') {
    const user = deps.stateRef.current.user;
    if (user && e.user_id === user.id && e.faction_id === user.faction_id &&
        e.season_id === user.season_id && e.map_generation === user.map_generation) {
      conferenceChanged(user, e.war_id);
    }
    return true;
  }
  if (e.type === 'campaign_notice') {
    if (e.user_id != null &&
        (e.user_id !== deps.stateRef.current.user?.id || e.season_id !== deps.stateRef.current.season.season_id)) return true;
    if (e.expired_offer_from > 0 && e.expired_offer_to === deps.stateRef.current.user?.faction_id) {
      deps.markActionNotificationsRead('ceasefire_offer', e.expired_offer_from);
    }
    deps.pushNotification(e.kind === 'war' ? 'war' : 'ceasefire', e.title ?? '戦況更新', e.message, 'info', {
      pushTarget: e.push_target === true,
      ...(Number.isSafeInteger(e.server_id) && e.server_id > 0 ? {serverId:e.server_id} : {}),
    });
    return true;
  }
  if (e.type === 'campaign_changed') {
    conferenceChanged(deps.stateRef?.current?.user, e.war_id);
    clearCellMetaCache();
    if (e.scope_changed !== false) deps.refreshEncirclementTicks?.(true, true);
    applyProtectionChanges(deps, e.protection_broken_faction_ids);
    deps.scheduleJitteredMetadataRefresh();
    return true;
  }
  if (e.type === 'alliance_request_notice') {
    if (deps.stateRef.current.user?.logout_id) deps.scheduleNotifReconnectFetch('refresh');
    return true;
  }
  if (e.type === 'alliance_notice') {
    // 旧サーバーからの申請本文も直接表示しない。
    if (typeof e.title === 'string' && e.title.startsWith('同盟加盟申請')) return true;
    const serverId =
      typeof e.server_id === 'number' && Number.isInteger(e.server_id) && e.server_id > 0
        ? e.server_id
        : undefined;
    deps.pushNotification('faction', e.title, e.message, 'info', {
      pushTarget: e.push_queued !== false,
      ...(serverId !== undefined ? { serverId } : {}),
    });
    return true;
  }
  if (e.type === 'alliance_invited') {
    const u = deps.stateRef.current.user;
    if (u && u.faction_id === e.invited) {
      deps.pushNotification('faction', '同盟招待', e.message ?? '同盟への招待が届きました。通知から確認できます。', 'info', { pushTarget: e.push_queued !== false });
    }
    return true;
  }
  if (e.type === 'alliance_requests_changed' || (e.type === 'alliance_changed' && e.scope_changed === false)) {
    deps.scheduleJitteredDiplomacyRefresh();
    return true;
  }
  if (e.type === 'diplomacy_updated') {
    deps.scheduleJitteredDiplomacyRefresh();
    return true;
  }
  if (e.type === 'point_request_notice') {
    if (deps.stateRef.current.user?.logout_id) {
      deps.scheduleNotifReconnectFetch('refresh');
    }
    if (e.history_only !== true) deps.scheduleJitteredDiplomacyRefresh();
    return true;
  }
  if (e.type === 'protectorate_proposed' || e.type === 'protectorate_notice') {
    deps.pushNotification('faction', e.title ?? '保護国通知', e.message ?? '', 'info', { pushTarget: true });
    return true;
  }
  if (e.type === 'protectorate_changed') {
    clearCellMetaCache();
    deps.setPendingWar(null);
    deps.scheduleJitteredDiplomacyRefresh();
    // 敵同盟・保護関係の変化は陥落有効時も包囲/補給切れ分類に直結するため常に再取得し、古い応答を破棄する
    deps.refreshEncirclementTicks?.(true, true);
    return true;
  }
  if (e.type === 'alliance_changed') {
    if (applyProtectionChanges(deps, e.protection_broken_faction_ids)) {
      deps.scheduleListFactions();
    }
    clearCellMetaCache();
    deps.setPendingWar(null);
    deps.scheduleJitteredDiplomacyRefresh();
    deps.refreshEncirclementTicks?.(true, true);
    return true;
  }
  if (e.type === 'war_declared') {
    const curUser = deps.stateRef.current.user;
    const attackerFid = Number(e.attacker_faction_id ?? 0);
    const defenderFid = Number(e.defender_faction_id ?? 0);
    const protectionBroken = Boolean(e.attacker_protection_broken);
    const d = deps.stateRef.current.diplomacy;
    const mine = curUser?.faction_id;
    // 加盟・脱退直後は外交一覧の更新より開戦が先に届く。旧サーバーの場合だけ一覧を使う。
    const hasRoster = Array.isArray(e.attacker_allies) && Array.isArray(e.defender_allies);
    const allies = !hasRoster && mine ? d?.alliances?.find(a => a.members.includes(mine)) : undefined;
    const attackAlly = hasRoster
      ? e.attacker_allies.includes(mine)
      : allies?.members.includes(attackerFid);
    const defenseAlly = hasRoster
      ? e.defender_allies.includes(mine)
      : allies?.members.includes(defenderFid);
    const defenderSuzerainId = Number(e.defender_suzerain_id ?? 0);
    const defenderSuzerainName = typeof e.defender_suzerain_name === 'string' ? e.defender_suzerain_name : '';
    const defenderSuzerainAllies: number[] = Array.isArray(e.defender_suzerain_allies) ? e.defender_suzerain_allies : [];
    const isMySuzerainDefense = Boolean(mine && defenderSuzerainId > 0 && mine === defenderSuzerainId);
    const isMySuzerainAllyInvite = Boolean(mine && defenderSuzerainAllies.includes(mine));
    if (d?.alliances?.length || (hasRoster && e.defender_allies.length) || defenderSuzerainId > 0) deps.scheduleListFactions();
    const unavailable = Array.isArray(e.unavailable_allies) && e.unavailable_allies.includes(mine);
    const isMyAllianceInvolved = Boolean(
      mine && mine !== attackerFid && mine !== defenderFid && (unavailable || attackAlly || defenseAlly || isMySuzerainDefense || isMySuzerainAllyInvite)
    );
    const campaignEnded = Boolean(e.campaign_ended);
    if (!campaignEnded && isMyAllianceInvolved) {
      if (unavailable) {
        deps.pushNotification('war', '開戦のお知らせ', `「${e.attacker_name}」と「${e.defender_name}」が開戦しました。現在は任意参戦できません。`, 'info', { pushTarget: true });
      } else if (attackAlly) {
        deps.pushNotification('war', '参戦要請', `${e.attacker_name} が開戦しました。勢力主・副主が任意参戦できます。`, 'info', { pushTarget: !e.from_secession });
      } else if (isMySuzerainDefense) {
        deps.pushNotification(
          'war',
          '保護国の防衛',
          `保護国「${e.defender_name}」が「${e.attacker_name}」から侵略されました。停戦中の場合を除き宗主国として自動参戦します。`,
          'war',
          { pushTarget: true }
        );
      } else if (isMySuzerainAllyInvite) {
        deps.pushNotification(
          'war',
          '防衛参戦要請',
          `同盟国「${defenderSuzerainName || '宗主国'}」の保護国「${e.defender_name}」が「${e.attacker_name}」から侵略されました。勢力主・副主が任意参戦できます。`,
          'info',
          { pushTarget: true }
        );
      } else if (defenseAlly) {
        const message = e.from_independence
          ? `同盟国「${e.defender_name}」に対して保護国「${e.attacker_name}」が独立戦争を宣言しました。停戦中の相手を除き自動参戦します。`
          : `${e.defender_name} が侵略されました。停戦中の相手を除き自動参戦します。`;
        deps.pushNotification('war', '同盟国の防衛', message, 'war', { pushTarget: true });
      }
    }
    if (attackerFid > 0 && defenderFid > 0 && attackerFid !== defenderFid) {
      deps.diplomacyGenRef.current += 1;
      const declare = (prev: DiplomacyState) => {
        const next = addWarToDiplomacy(prev, attackerFid, defenderFid);
        if (!e.from_independence) return next;
        // 独立時にサーバーが解除するのは旧宗主と宣言国の直接の関係のみ。
        return {
          ...next,
          protectorates: next.protectorates?.filter(p =>
            p.protectorate_faction_id !== attackerFid || p.suzerain_faction_id !== defenderFid),
          truces: next.truces.filter(t =>
            t.faction_a !== Math.min(attackerFid, defenderFid) || t.faction_b !== Math.max(attackerFid, defenderFid)),
        };
      };
      deps.stateRef.current = {
        ...deps.stateRef.current,
        diplomacy: declare(deps.stateRef.current.diplomacy),
      };
      deps.setDiplomacy(declare);
    }
    if (applyProtectionChanges(deps, e.protection_broken_faction_ids, protectionBroken ? attackerFid : 0)) {
      deps.scheduleListFactions();
    }
    const isMyFactionInvolved = Boolean(
      curUser &&
        curUser.faction_id > 0 &&
        (curUser.faction_id === attackerFid || curUser.faction_id === defenderFid)
    );
    if (isMyFactionInvolved && !e.from_secession) {
      const protNote = protectionBroken ? '（保護期間解除）' : '';
      const isIndependence = Boolean(e.from_independence);
      const warTitle = isIndependence ? '独立戦争・開戦！' : '開戦！';
      const warMsg = isIndependence
        ? `保護国「${e.attacker_name}」が宗主国「${e.defender_name}」からの保護を解除し、独立戦争を宣言しました${protNote}`
        : defenderSuzerainName && e.defender_name
          ? `「${e.attacker_name}」が保護国「${e.defender_name}」（宗主国:「${defenderSuzerainName}」）へ宣戦布告しました${protNote}`
          : e.defender_name
            ? `「${e.attacker_name}」が「${e.defender_name}」へ宣戦布告しました${protNote}`
            : `${e.attacker_name} が宣戦布告しました${protNote}`;
      const isSelfDeclared = Boolean(
        curUser &&
          curUser.faction_id === attackerFid &&
          (e.actor_user_id !== undefined
            ? typeof e.actor_user_id === 'number' && e.actor_user_id === curUser.id
            : typeof e.by_user === 'string' && e.by_user === curUser.username)
      );
      deps.pushNotification('war', warTitle, warMsg, 'war', { read: isSelfDeclared, pushTarget: !isSelfDeclared });
    }
    clearCellMetaCache();
    if (isMyFactionInvolved || isMyAllianceInvolved) {
      deps.scheduleDiplomacyRefreshNow();
    } else {
      deps.scheduleJitteredDiplomacyRefresh();
    }
    deps.refreshEncirclementTicks?.(true, true);
    return true;
  }

  if (e.type === 'ceasefire_scheduled') {
    const hasTerms = Boolean(e.has_terms);
    const cfMsg = hasTerms
      ? `「${e.from_faction_name}」と「${e.to_faction_name}」の条件付き停戦が決まりました。発効まであと ${e.effective_in} Tick は交戦が続き、発効時に条件を満たせない場合は不成立となります。`
      : `「${e.from_faction_name}」と「${e.to_faction_name}」の停戦が決まりました。発効まであと ${e.effective_in} Tick は交戦が続きます。`;
    const fromFid = Number(e.from_faction_id);
    const toFid = Number(e.to_faction_id);
    deps.cancelPendingDetail?.(undefined, fromFid, toFid);
    const curCfPreview = deps.ceasefirePreviewRef?.current;
    if (
      curCfPreview &&
      !curCfPreview.jointWarId && !curCfPreview.is_scheduled &&
      ((curCfPreview.from_faction_id === fromFid && curCfPreview.to_faction_id === toFid) ||
        (curCfPreview.from_faction_id === toFid && curCfPreview.to_faction_id === fromFid))
    ) {
      deps.closeCeasefirePreview?.();
    }
    const myFid = deps.stateRef.current.user?.faction_id ?? 0;
    const isMyFactionInvolved = myFid > 0 && (myFid === fromFid || myFid === toFid);
    if (isMyFactionInvolved) {
      deps.markActionNotificationsRead('ceasefire_offer', myFid === fromFid ? toFid : fromFid);
    }
    const { kept: keptSelfAccepts, expired: expiredSelfAccepts } =
      pruneSelfAcceptedCeasefireEntries(deps.recentSelfAcceptedCeasefireRef.current, Date.now());
    for (const expired of expiredSelfAccepts) {
      if (expired.fallbackTimerId !== undefined) {
        window.clearTimeout(expired.fallbackTimerId);
      }
    }
    deps.recentSelfAcceptedCeasefireRef.current = keptSelfAccepts;
    if (isMyFactionInvolved) {
      const selfIdx = deps.recentSelfAcceptedCeasefireRef.current.findIndex(
        (item) => item.fromFactionId === fromFid && item.toFactionId === toFid
      );
      const curUser = deps.stateRef.current.user;
      // 同じ提案を別の役職者が先に承認し得る。実行者がない旧イベントだけ操作待ち情報で補う。
      const isSelfAccepted = e.actor_user_id === undefined
        ? selfIdx !== -1
        : typeof e.actor_user_id === 'number' && e.actor_user_id === curUser?.id;
      let alreadyToasted = false;
      let matchedFallbackNotifId: string | null | undefined;
      if (isSelfAccepted && selfIdx !== -1) {
        const [matched] = deps.recentSelfAcceptedCeasefireRef.current.splice(selfIdx, 1);
        if (matched?.fallbackTimerId !== undefined) {
          window.clearTimeout(matched.fallbackTimerId);
        }
        alreadyToasted = Boolean(matched?.fallbackShown);
        matchedFallbackNotifId = matched?.fallbackNotifId;
      }
      if (isSelfAccepted && alreadyToasted) {
        if (matchedFallbackNotifId) {
          deps.setNotifications((prev) =>
            prev.map((n) => (n.id === matchedFallbackNotifId ? { ...n, message: cfMsg } : n))
          );
        }
      } else {
        deps.pushNotification('ceasefire', '停戦予定', cfMsg, 'success', {
          pushTarget: !isSelfAccepted,
          read: isSelfAccepted,
          skipToast: alreadyToasted,
        });
      }
    }
    clearCellMetaCache();
    deps.scheduleJitteredDiplomacyRefresh();
    if (
      deps.stateRef.current.season.game_rules?.encirclement_capture_ticks === 0 &&
      (deps.stateRef.current.season.cost_config?.encirclement_attack_discount_pct ?? 0) > 0
    ) {
      deps.refreshEncirclementTicks?.();
    }
    return true;
  }

  if (e.type === 'ceasefire_rejected' || e.type === 'ceasefire_cancelled') {
    const curUser = deps.stateRef.current.user;
    const fromFid = Number(e.from_faction_id ?? 0);
    const toFid = Number(e.to_faction_id ?? 0);
    // 旧形式は対象を特定できないため、外交再取得後の照合に任せる。
    const proposalId = Number(e.proposal_id);
    if (Number.isSafeInteger(proposalId) && proposalId > 0) {
      deps.cancelPendingDetail?.(proposalId);
      const preview = deps.ceasefirePreviewRef?.current;
      if (preview?.id === proposalId && !preview.jointWarId && !preview.is_scheduled) {
        deps.closeCeasefirePreview?.();
      }
      if (curUser?.faction_id === toFid && fromFid > 0) {
        deps.markActionNotificationsRead('ceasefire_offer', fromFid, proposalId);
      }
    }
    if (
      curUser &&
      (curUser.faction_id === Number(e.from_faction_id) ||
        curUser.faction_id === Number(e.to_faction_id)) &&
      curUser.id !== Number(e.actor_user_id)
    ) {
      const isRejected = e.type === 'ceasefire_rejected';
      const title = isRejected ? '停戦却下' : '停戦提案取り下げ';
      const msg =
        e.from_faction_name && e.to_faction_name
          ? isRejected
            ? `「${e.to_faction_name}」が「${e.from_faction_name}」からの停戦提案を却下しました`
            : `「${e.from_faction_name}」が「${e.to_faction_name}」への停戦提案を取り下げました`
          : isRejected
            ? '停戦提案が却下されました'
            : '停戦提案が取り下げられました';
      // 停戦・割譲とも、提案の送信側と手動取り下げにはサーバーの履歴がない。
      deps.pushNotification('ceasefire', title, msg, 'info',
        isRejected ? { pushTarget: true } : { pushTarget: false, localOnly: true });
    }
    deps.scheduleDiplomacyRefreshNow();
    return true;
  }

  if (e.type === 'ceasefire_proposed') {
    const replacedId = Number(e.replaced_proposal_id ?? 0);
    if (replacedId > 0) deps.cancelPendingDetail?.(replacedId);
    if (
      replacedId > 0 &&
      deps.ceasefirePreviewRef?.current &&
      !deps.ceasefirePreviewRef.current.jointWarId && deps.ceasefirePreviewRef.current.id === replacedId
    ) {
      deps.closeCeasefirePreview?.();
    }
    const curUser = deps.stateRef.current.user;
    if (
      curUser &&
      (curUser.faction_id === Number(e.from_faction_id) ||
        curUser.faction_id === Number(e.to_faction_id)) &&
      curUser.id !== Number(e.actor_user_id)
    ) {
      const replayCtx = deps.replayContextRef.current;
      const isIncomingToMyFaction = curUser.faction_id === Number(e.to_faction_id);
      const fromFid = Number(e.from_faction_id);
      const hasTerms = Boolean(e.has_terms);
      const isCounter = Boolean(e.is_counter);
      const termsSummary =
        typeof e.terms_summary === 'string' && e.terms_summary.length > 0
          ? e.terms_summary
          : '';
      const arrivedBeforeDiplomacyFetch = Boolean(
        replayCtx &&
          (replayCtx.hasItemSeq
            ? replayCtx.seqOverride <= (replayCtx.diplomacySeqAtStart ?? replayCtx.seqOverride)
            : deps.replayItemQueuedAtRef.current <= replayCtx.diplomacyFetchStartMs)
      );
      const diplomacyCoversReplay = replayCtx?.hasItemSeq
        ? deps.appliedDiplomacySeqRef.current >= replayCtx.seqOverride
        : deps.appliedDiplomacySeqRef.current >= 0;
      const skipStaleProposal = Boolean(
        arrivedBeforeDiplomacyFetch &&
          isIncomingToMyFaction &&
          diplomacyCoversReplay &&
          !deps.stateRef.current.diplomacy.ceasefire_proposals.some(
            (p) => p.from_faction_id === fromFid && p.to_faction_id === curUser.faction_id
          )
      );
      if (!skipStaleProposal) {
        const canActOnCeasefire =
          isIncomingToMyFaction && Boolean(curUser.permissions.can_ceasefire);
        const propTitle = isCounter
          ? '停戦の逆提案'
          : hasTerms
            ? '条件付き停戦提案'
            : '停戦提案';
        const propMsg = isIncomingToMyFaction
          ? isCounter
            ? hasTerms
              ? `「${e.from_faction_name}」から停戦の逆提案が届きました${termsSummary ? `（${termsSummary}）` : ''}`
              : `「${e.from_faction_name}」から無条件停戦の逆提案が届きました`
            : hasTerms
              ? e.from_faction_name
                ? `「${e.from_faction_name}」から条件付き停戦提案が届きました${termsSummary ? `（${termsSummary}）` : ''}`
                : '自勢力へ条件付き停戦提案が届きました'
              : e.from_faction_name
                ? `「${e.from_faction_name}」から停戦提案が届きました`
                : '自勢力へ停戦提案が届きました'
          : isCounter
            ? e.to_faction_name
              ? `「${e.to_faction_name}」へ停戦の逆提案が送信されました`
              : '停戦の逆提案が送信されました'
            : hasTerms
              ? e.to_faction_name
                ? `「${e.to_faction_name}」へ条件付き停戦提案が送信されました`
                : '条件付き停戦提案が送信されました'
              : e.to_faction_name
                ? `「${e.to_faction_name}」へ停戦提案が送信されました`
                : '停戦提案が送信されました';
        // 逆提案では旧案の要対応通知のみ新案追加前に既読化し、新案自体は未読で残す
        if (isCounter) {
          if (isIncomingToMyFaction) {
            deps.markActionNotificationsRead('ceasefire_offer', fromFid);
          } else if (curUser.faction_id === fromFid) {
            deps.markActionNotificationsRead('ceasefire_offer', Number(e.to_faction_id));
          }
        }
        deps.pushNotification('ceasefire', propTitle, propMsg, 'info', {
          pushTarget: isIncomingToMyFaction,
          ceasefireProposalId: Number(e.id) || undefined,
          ...(replayCtx ? { seqOverride: replayCtx.seqOverride } : {}),
          ...(canActOnCeasefire
            ? {
                actionKind: 'ceasefire_offer' as const,
                actionTargetId: fromFid,
              }
            : isIncomingToMyFaction
              ? {}
              : { sound: false, localOnly: true }),
        });
      }
    }
    const replayCtxAfterCeasefire = deps.replayContextRef.current;
    const ceasefireArrivedBeforeDip = Boolean(
      replayCtxAfterCeasefire &&
        (replayCtxAfterCeasefire.hasItemSeq
          ? replayCtxAfterCeasefire.seqOverride <=
            (replayCtxAfterCeasefire.diplomacySeqAtStart ?? replayCtxAfterCeasefire.seqOverride)
          : deps.replayItemQueuedAtRef.current <= replayCtxAfterCeasefire.diplomacyFetchStartMs)
    );
    if (!replayCtxAfterCeasefire || !ceasefireArrivedBeforeDip) {
      deps.scheduleDiplomacyRefreshNow();
    }
    return true;
  }

  if (e.type === 'cession_proposed') {
    const curUser = deps.stateRef.current.user;
    const propId = Number(e.id ?? 0);
    const isRequest = e.direction === 'request';
    if (
      curUser &&
      (curUser.faction_id === Number(e.from_faction_id) ||
        curUser.faction_id === Number(e.to_faction_id)) &&
      curUser.id !== Number(e.actor_user_id)
    ) {
      const replayCtx = deps.replayContextRef.current;
      const isIncoming = isRequest
        ? curUser.faction_id === Number(e.from_faction_id)
        : curUser.faction_id === Number(e.to_faction_id);
      const arrivedBeforeDiplomacyFetch = Boolean(
        replayCtx &&
          (replayCtx.hasItemSeq
            ? replayCtx.seqOverride <= (replayCtx.diplomacySeqAtStart ?? replayCtx.seqOverride)
            : deps.replayItemQueuedAtRef.current <= replayCtx.diplomacyFetchStartMs)
      );
      const diplomacyCoversReplay = replayCtx?.hasItemSeq
        ? deps.appliedDiplomacySeqRef.current >= replayCtx.seqOverride
        : deps.appliedDiplomacySeqRef.current >= 0;
      const skipStaleProposal = Boolean(
        arrivedBeforeDiplomacyFetch &&
          isIncoming &&
          diplomacyCoversReplay &&
          !(deps.stateRef.current.diplomacy.cession_proposals ?? []).some((p) => p.id === propId)
      );
      if (!skipStaleProposal) {
        const isAnnex = e.mode === 'all';
        const canAct =
          isIncoming && Boolean(curUser.permissions.is_leader || curUser.permissions.is_vice_leader);
        const countDesc = formatCessionCells(Number(e.cell_count ?? 0));
        const msg = isRequest
          ? isIncoming
            ? isAnnex
              ? `「${e.to_faction_name}」から全領土 ${countDesc}の割譲（併合）要求が届いています`
              : `「${e.to_faction_name}」から領土 ${countDesc}の割譲要求が届いています`
            : `「${e.from_faction_name}」へ${isAnnex ? '全領土' : '領土'}割譲要求が送信されました`
          : isIncoming
            ? isAnnex
              ? `「${e.from_faction_name}」から全領土 ${countDesc}の割譲（併合）提案が届いています`
              : `「${e.from_faction_name}」から領土 ${countDesc}の割譲提案が届いています`
            : `「${e.to_faction_name}」へ${isAnnex ? '全領土' : '領土'}割譲提案が送信されました`;
        const title = isRequest
          ? isAnnex
            ? '割譲要求（併合）'
            : '割譲要求'
          : isAnnex
            ? '割譲提案（併合）'
            : '割譲提案';
        deps.pushNotification('cession', title, msg, 'info', {
          pushTarget: isIncoming,
          ...(replayCtx ? { seqOverride: replayCtx.seqOverride } : {}),
          ...(canAct && propId > 0
            ? { actionKind: 'cession_offer' as const, actionTargetId: propId }
            : isIncoming
              ? {}
              : { sound: false, localOnly: true }),
        });
      }
    }
    const replayCtxAfterCession = deps.replayContextRef.current;
    const cessionArrivedBeforeDip = Boolean(
      replayCtxAfterCession &&
        (replayCtxAfterCession.hasItemSeq
          ? replayCtxAfterCession.seqOverride <=
            (replayCtxAfterCession.diplomacySeqAtStart ?? replayCtxAfterCession.seqOverride)
          : deps.replayItemQueuedAtRef.current <= replayCtxAfterCession.diplomacyFetchStartMs)
    );
    if (!replayCtxAfterCession || !cessionArrivedBeforeDip) {
      deps.scheduleDiplomacyRefreshNow();
    }
    return true;
  }

  if (e.type === 'cession_accepted') {
    const propId = Number(e.proposal_id ?? 0);
    const curUser = deps.stateRef.current.user;
    const fromFid = Number(e.from_faction_id ?? 0);
    const toFid = Number(e.to_faction_id ?? 0);
    const isAnnex = Boolean(e.is_annexation);
    const transferredList = Array.isArray(e.transferred_member_uids)
      ? (e.transferred_member_uids as unknown[]).map((v) => Number(v))
      : [];
    const isTransferredMe = Boolean(curUser && transferredList.includes(curUser.id));
    // 所属の同期が先に完了したときは、移籍先の確認画面と要対応通知を残す。
    const leavingAnnexedFaction = isTransferredMe && curUser?.faction_id === fromFid;
    // 併合で消滅する勢力と戦争中だった（または侵攻対象指定していた）第三勢力メンバーの自動塗り設定を同期する
    const wasAtWarWithAnnexed = Boolean(
      isAnnex &&
        fromFid > 0 &&
        curUser &&
        curUser.faction_id > 0 &&
        (deps.stateRef.current.diplomacy.wars.some(
          (w) =>
            (w.faction_a === curUser.faction_id && w.faction_b === fromFid) ||
            (w.faction_b === curUser.faction_id && w.faction_a === fromFid)
        ) ||
          curUser.auto_paint_strategy_faction_id === fromFid)
    );
    if (propId > 0) {
      deps.invalidateCessionProposal?.(propId);
      deps.markActionNotificationsRead('cession_offer', propId);
      clearCessionConfirmByProposalId(deps, propId);
    }
    if (isAnnex && fromFid > 0) {
      deps.invalidateCessionProposal?.(0, fromFid);
    }
    clearCessionPreviewIfMatched(
      deps,
      (curPreview) =>
        (propId > 0 && curPreview.id === propId) ||
        (isAnnex &&
          fromFid > 0 &&
          (curPreview.from_faction_id === fromFid || curPreview.to_faction_id === fromFid))
    );
    if (isAnnex && fromFid > 0) {
      deps.markActionNotificationsRead('ceasefire_offer', fromFid);
      deps.markActionNotificationsRead('point_request', fromFid);
      for (const p of deps.stateRef.current.diplomacy.cession_proposals ?? []) {
        if (p.id !== propId && (p.from_faction_id === fromFid || p.to_faction_id === fromFid)) {
          deps.invalidateCessionProposal?.(p.id);
          deps.markActionNotificationsRead('cession_offer', p.id);
        }
      }
      deps.listFactionsGenRef.current += 1;
      deps.stateRef.current = {
        ...deps.stateRef.current,
        factions: deps.stateRef.current.factions.filter((f) => f.id !== fromFid),
      };
      deps.changeFactionDisplay?.(rows => rows.filter(f => f.id !== fromFid));
      deps.setFactions((prev) => prev.filter((f) => f.id !== fromFid));
      deps.setPinnedFactionId((prev) => (prev === fromFid ? 0 : prev));
      deps.setPendingWar((prev) =>
        prev && (leavingAnnexedFaction || prev.targetFactionId === fromFid) ? null : prev
      );
      deps.diplomacyGenRef.current += 1;
      deps.stateRef.current = {
        ...deps.stateRef.current,
        diplomacy: filterDiplomacyWithoutFaction(deps.stateRef.current.diplomacy, fromFid),
      };
      deps.setDiplomacy((prev) => filterDiplomacyWithoutFaction(prev, fromFid));
      clearCessionConfirmForFaction(deps, fromFid);
      if (curUser) {
        clearOutgoingJoinAndCooldown(deps, curUser, fromFid);
      }
    } else if (propId > 0) {
      deps.diplomacyGenRef.current += 1;
      deps.stateRef.current = {
        ...deps.stateRef.current,
        diplomacy: filterDiplomacyWithoutCessionProposal(deps.stateRef.current.diplomacy, propId),
      };
      deps.setDiplomacy((prev) => filterDiplomacyWithoutCessionProposal(prev, propId));
    }
    if (leavingAnnexedFaction) {
      deps.markActionNotificationsRead('join_request');
      deps.markActionNotificationsRead('ceasefire_offer');
      deps.markActionNotificationsRead('cession_offer');
    }
    const isMyInvolved = Boolean(
      curUser && (curUser.faction_id === fromFid || curUser.faction_id === toFid || isTransferredMe)
    );
    clearCellMetaCache();
    deps.setFactionRefreshSeq((n) => n + 1);
    deps.scheduleDiplomacyRefreshNow();
    deps.scheduleListFactions();
    if (isMyInvolved || wasAtWarWithAnnexed) {
      deps.scheduleUserRefresh();
    }
    deps.labelDirtyRef.current = true;
    deps.requestRender();
    return true;
  }

  if (e.type === 'cession_accepted_notice') {
    const title = String(e.title ?? '領土割譲成立');
    const msg = String(e.message ?? '');
    if (msg) {
      deps.pushNotification('cession', title, msg, 'success', { pushTarget: true });
    }
    return true;
  }

  if (e.type === 'cession_rejected' || e.type === 'cession_cancelled') {
    const propId = Number(e.proposal_id ?? 0);
    if (propId > 0) {
      deps.invalidateCessionProposal?.(propId);
      deps.markActionNotificationsRead('cession_offer', propId);
      clearCessionPreviewIfMatched(deps, (curPreview) => curPreview.id === propId);
      clearCessionConfirmByProposalId(deps, propId);
      deps.diplomacyGenRef.current += 1;
      deps.stateRef.current = {
        ...deps.stateRef.current,
        diplomacy: filterDiplomacyWithoutCessionProposal(deps.stateRef.current.diplomacy, propId),
      };
      deps.setDiplomacy((prev) => filterDiplomacyWithoutCessionProposal(prev, propId));
    }
    const curUser = deps.stateRef.current.user;
    const fromFid = Number(e.from_faction_id ?? 0);
    const toFid = Number(e.to_faction_id ?? 0);
    const isRequest = e.direction === 'request';
    const isAnnex = e.mode === 'all';
    const isAutoCancelled = e.type === 'cession_cancelled' && Boolean(e.auto_cancelled);
    const isMyParty = Boolean(
      curUser && (curUser.faction_id === fromFid || curUser.faction_id === toFid)
    );
    const isOfficer = Boolean(
      curUser && (curUser.permissions.is_leader || curUser.permissions.is_vice_leader)
    );
    if (isAutoCancelled) {
      if (isMyParty && isOfficer) {
        const kindLabel = isAnnex ? '全領土割譲（併合）' : '領土割譲';
        const title = isRequest
          ? isAnnex
            ? '併合要求自動解消'
            : '割譲要求自動解消'
          : isAnnex
            ? '併合提案自動解消'
            : '割譲提案自動解消';
        const msg = isRequest
          ? `「${e.to_faction_name}」から「${e.from_faction_name}」への${kindLabel}要求は対象領土がすべて失われたため自動解消されました`
          : `「${e.from_faction_name}」から「${e.to_faction_name}」への${kindLabel}提案は対象領土がすべて失われたため自動解消されました`;
        deps.pushNotification('cession', title, msg, 'info', { pushTarget: true });
      }
    } else if (curUser && isMyParty && curUser.id !== Number(e.actor_user_id)) {
      const isRejected = e.type === 'cession_rejected';
      const title = isRequest
        ? isRejected
          ? '割譲要求却下'
          : '割譲要求取り下げ'
        : isRejected
          ? '割譲却下'
          : '割譲取り下げ';
      const msg = isRequest
        ? isRejected
          ? `「${e.from_faction_name}」が「${e.to_faction_name}」からの割譲要求を却下しました`
          : e.expired
            ? `「${e.to_faction_name}」からの割譲要求は対象領土喪失のため取り消されました`
            : `「${e.to_faction_name}」が「${e.from_faction_name}」への割譲要求を取り下げました`
        : isRejected
          ? `「${e.to_faction_name}」が「${e.from_faction_name}」からの割譲提案を却下しました`
          : e.expired
            ? `「${e.from_faction_name}」からの割譲提案は対象領土喪失のため取り消されました`
            : `「${e.from_faction_name}」が「${e.to_faction_name}」への割譲提案を取り下げました`;
      deps.pushNotification('cession', title, msg, 'info',
        isRejected ? { pushTarget: true } : { pushTarget: false, localOnly: true });
    }
    deps.scheduleDiplomacyRefreshNow();
    return true;
  }

  if (e.type === 'truce_expired') {
    clearCellMetaCache();
    const curUser = deps.stateRef.current.user;
    const remaining = typeof e.remaining_ticks === 'number' && Number.isSafeInteger(e.remaining_ticks)
      && e.remaining_ticks > 0 ? e.remaining_ticks : 0;
    const fa = Number(e.faction_a ?? 0);
    const fb = Number(e.faction_b ?? 0);
    if (curUser && (curUser.faction_id === fa || curUser.faction_id === fb)) {
      if (remaining > 0) {
        const pair = e.faction_a_name && e.faction_b_name ? `「${e.faction_a_name}」と「${e.faction_b_name}」の` : '';
        deps.pushNotification('ceasefire', '停戦期間更新',
          `${pair}停戦期間が終了し、不可侵期間が再設定されました（残り${remaining}Tick）`, 'info', { pushTarget: true });
      } else if (e.resumed) {
        const resumedMsg =
          e.faction_a_name && e.faction_b_name
            ? `「${e.faction_a_name}」と「${e.faction_b_name}」の停戦期間が終了し、同盟防衛のため交戦を開始しました`
            : '停戦期間が終了し、同盟防衛のため交戦を開始しました';
        deps.pushNotification('war', '同盟防衛', resumedMsg, 'war', { pushTarget: true });
      } else {
        const expMsg =
          e.faction_a_name && e.faction_b_name
            ? `「${e.faction_a_name}」と「${e.faction_b_name}」の停戦期間が終了しました`
            : '停戦期間が終了しました';
        deps.pushNotification('ceasefire', '停戦期間終了', expMsg, 'info', { pushTarget: true });
      }
    }
    if (fa > 0 && fb > 0) {
      const incomingClock = extractDiplomacyClock(e);
      const applyTruceExpired = (prev: DiplomacyState): DiplomacyState => {
        const isTargetPair = (t: { faction_a: number; faction_b: number }) =>
          (t.faction_a === fa && t.faction_b === fb) ||
          (t.faction_a === fb && t.faction_b === fa);
        // 同じ時計のGETが先着した場合は、新しい不可侵の開始日時も保持する。
        const updatedTruces = () => {
          const truces = prev.truces ?? [];
          const current = truces.find(isTargetPair);
          if (remaining === 0) return current ? truces.filter((t) => !isTargetPair(t)) : truces;
          if (current?.remaining_ticks === remaining) return truces;
          return [...truces.filter((t) => !isTargetPair(t)), {
            faction_a: fa, faction_b: fb, remaining_ticks: remaining, started_at: '',
          }];
        };
        if (incomingClock) {
          const prevClock = extractDiplomacyClock(prev);
          const cmp = compareDiplomacyClock(prevClock, incomingClock);
          if (cmp === 'stale') return prev;
          if (cmp === 'accept-switch') {
            return prevClock === null
              ? {
                  ...prev,
                  season_id: incomingClock.seasonId,
                  map_generation: incomingClock.mapGeneration,
                  clock_ticks: incomingClock.clockTicks,
                  truces: updatedTruces(),
                }
              : {
                  ...prev,
                  season_id: incomingClock.seasonId,
                  map_generation: incomingClock.mapGeneration,
                  clock_ticks: incomingClock.clockTicks,
                };
          }
          const nextClockTicks = prevClock
            ? Math.max(prevClock.clockTicks, incomingClock.clockTicks)
            : incomingClock.clockTicks;
          const prevTruces = prev.truces ?? [];
          const nextTruces = updatedTruces();
          if (
            nextTruces === prevTruces &&
            prevClock &&
            nextClockTicks === prevClock.clockTicks
          ) {
            return prev;
          }
          return {
            ...prev,
            clock_ticks: nextClockTicks,
            truces: nextTruces,
          };
        }
        const prevTruces = prev.truces ?? [];
        const nextTruces = updatedTruces();
        return nextTruces === prevTruces
          ? prev
          : { ...prev, truces: nextTruces };
      };
      const nextDiplomacy = applyTruceExpired(deps.stateRef.current.diplomacy);
      if (nextDiplomacy !== deps.stateRef.current.diplomacy) {
        deps.stateRef.current = {
          ...deps.stateRef.current,
          diplomacy: nextDiplomacy,
        };
        deps.setDiplomacy(applyTruceExpired);
      }
    }
    deps.scheduleJitteredDiplomacyRefresh();
    if (e.resumed) {
      deps.refreshEncirclementTicks?.(true, true);
    }
    return true;
  }

  return false;
}
