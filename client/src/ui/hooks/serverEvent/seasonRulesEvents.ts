import { compareDiplomacyClock, extractDiplomacyClock } from '../../../shared/diplomacy';
import { formatAp } from '../../../shared/apFormat';
import {
  areAutoPaintDraftsEqual,
  buildAutoPaintDraftFromUser,
} from '../../../shared/autoPaint';
import {
  computeEffectiveApBounds,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  FactionSummary,
} from '../../../shared/protocol';
import { clampUserCooldowns, decrementUserCooldowns } from '../../appHelpers';
import { clearCellMetaCache } from '../../HudSubcomponents';
import { ServerEventDeps } from './types';

function syncUserMaxAp(deps: ServerEventDeps, nextMaxAp: number | undefined): void {
  if (typeof nextMaxAp !== 'number' || !Number.isFinite(nextMaxAp) || nextMaxAp <= 0) return;
  const val = Math.round(nextMaxAp);
  if (deps.stateRef.current.user) {
    deps.stateRef.current = {
      ...deps.stateRef.current,
      user: { ...deps.stateRef.current.user, max_ap: val },
    };
  }
  deps.setUser((prev) => (prev ? { ...prev, max_ap: val } : prev));
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function handleSeasonRulesServerEvent(e: any, deps: ServerEventDeps): boolean {
  if (e.type === 'hourly_tick') {
    clearCellMetaCache();
    deps.refreshEncirclementTicks?.();
    deps.seasonStatusGenRef.current += 1;
    const isManual = e.is_manual === true;
    const tickIntervalMin = Number(e.tick_interval_minutes ?? 5);
    const minute = deps.stateRef.current.season.game_rules?.season_start_minute;
    const tickTitle = isManual
      ? '手動Tick'
      : tickIntervalMin === 60 && typeof minute === 'number' &&
        Number.isInteger(minute) && minute >= 0 && minute < 60
        ? `毎時${String(minute).padStart(2, '0')}分Tick`
        : '定期Tick';
    const refillPart = e.ap_refilled === false ? '' : 'AP配布・';
    const encircledCaptures = Number(e.encircled_captures ?? 0);
    const supplyCutAbandons = Number(e.supply_cut_abandons ?? 0);
    const settledPart = e.settled === true ? '・決算実施' : '';
    const encirclementPart =
      encircledCaptures > 0 ? `・包囲陥落 ${encircledCaptures}マス` : '';
    const supplyCutPart =
      supplyCutAbandons > 0 ? `・補給切れ消滅 ${supplyCutAbandons}マス` : '';
    const summary = `(#${e.tick_number}): ${refillPart}中核昇格 ${e.promoted_cores}マス${encirclementPart}${supplyCutPart}${settledPart}`;
    if (isManual) {
      deps.addToast(`${tickTitle} ${summary}`, 'success');
    } else {
      deps.pushNotification('info', tickTitle, summary, 'success', {
        localOnly: true, read: true, periodic: true, sound: true,
      });
    }
    if (
      typeof e.endgame_boost === 'boolean' ||
      typeof e.point_settlement_elapsed_ticks === 'number' ||
      typeof e.next_point_settlement_in_ticks === 'number' ||
      typeof e.settled === 'boolean'
    ) {
      const apCfgNow = deps.stateRef.current.season.ap_config;
      const nextEffMax =
        typeof e.endgame_boost === 'boolean' && apCfgNow
          ? computeEffectiveApBounds(apCfgNow, e.endgame_boost).maxAp
          : undefined;
      deps.updateSeasonState((prev) => {
        const interval = Math.max(1, prev.game_rules?.point_settlement_interval_ticks ?? 10);
        const nextElapsed =
          typeof e.point_settlement_elapsed_ticks === 'number'
            ? e.point_settlement_elapsed_ticks
            : e.settled === true
              ? 0
              : Math.min(interval - 1, (prev.point_settlement_elapsed_ticks ?? 0) + 1);
        const nextIn =
          typeof e.next_point_settlement_in_ticks === 'number'
            ? Math.max(1, e.next_point_settlement_in_ticks)
            : Math.max(1, interval - nextElapsed);
        return {
          ...prev,
          ...(typeof e.endgame_boost === 'boolean' ? { endgame_boost_active: e.endgame_boost } : {}),
          ...(nextEffMax !== undefined ? { effective_max_ap: nextEffMax } : {}),
          point_settlement_elapsed_ticks: nextElapsed,
          next_point_settlement_in_ticks: nextIn,
        };
      });
      if (typeof e.endgame_boost === 'boolean') {
        syncUserMaxAp(deps, nextEffMax);
        if (deps.seasonInitializedRef.current) {
          deps.syncEndgameBoostAndNotify(e.endgame_boost, deps.stateRef.current.season.season_id);
        }
      }
    }
    // 停戦残り Tick と設立後保護期間を確定 Tick 基準に沿って減算する（二重減算・別シーズン/盤面への誤減算を防ぐ）
    const incomingClock = extractDiplomacyClock(e);
    const applyTruceTick = (prev: typeof deps.stateRef.current.diplomacy) => {
      const prevTruces = prev.truces ?? [];
      if (!incomingClock) {
        if (prevTruces.length === 0) return prev;
        return {
          ...prev,
          truces: prevTruces
            .map((t) => ({ ...t, remaining_ticks: t.remaining_ticks - 1 }))
            .filter((t) => t.remaining_ticks > 0),
        };
      }
      const prevClock = extractDiplomacyClock(prev);
      const cmp = compareDiplomacyClock(prevClock, incomingClock);
      if (cmp === 'stale') return prev;
      if (cmp === 'accept-switch') {
        // 初回（基準未設定）のみ既存停戦を1Tick減算し、別シーズン・別盤面への切替時は再同期に委ねる
        const nextTruces =
          prevClock === null
            ? prevTruces
                .map((t) => ({ ...t, remaining_ticks: t.remaining_ticks - 1 }))
                .filter((t) => t.remaining_ticks > 0)
            : prevTruces;
        return {
          ...prev,
          season_id: incomingClock.seasonId,
          map_generation: incomingClock.mapGeneration,
          clock_ticks: incomingClock.clockTicks,
          truces: nextTruces,
        };
      }
      // 同一シーズン・盤面かつ同じ/古い Tick は二重減算しない
      if (!prevClock || incomingClock.clockTicks <= prevClock.clockTicks) {
        return prev;
      }
      const delta = incomingClock.clockTicks - prevClock.clockTicks;
      const nextTruces = prevTruces
        .map((t) => ({ ...t, remaining_ticks: t.remaining_ticks - delta }))
        .filter((t) => t.remaining_ticks > 0);
      return {
        ...prev,
        clock_ticks: incomingClock.clockTicks,
        truces: nextTruces,
      };
    };
    const nextDiplomacy = applyTruceTick(deps.stateRef.current.diplomacy);
    if (nextDiplomacy !== deps.stateRef.current.diplomacy) {
      deps.stateRef.current = {
        ...deps.stateRef.current,
        diplomacy: nextDiplomacy,
      };
      deps.setDiplomacy(applyTruceTick);
    }
    const applyFactionsTick = (list: FactionSummary[]): FactionSummary[] => {
      let changed = false;
      const next = list.map((f) => {
        const curProt = Math.max(0, f.protection_remaining_ticks ?? 0);
        if (!incomingClock) {
          if (curProt <= 0) return f;
          changed = true;
          return { ...f, protection_remaining_ticks: Math.max(0, curProt - 1) };
        }
        const prevClock = extractDiplomacyClock(f);
        const cmp = compareDiplomacyClock(prevClock, incomingClock);
        if (cmp === 'stale') return f;
        if (cmp === 'accept-switch') {
          // 別シーズン・別盤面への切替時は既存残Tickを減算せず再同期に委ねる
          if (prevClock !== null) return f;
          changed = true;
          return {
            ...f,
            season_id: incomingClock.seasonId,
            map_generation: incomingClock.mapGeneration,
            clock_ticks: incomingClock.clockTicks,
            ...(curProt > 0 ? { protection_remaining_ticks: Math.max(0, curProt - 1) } : {}),
          };
        }
        if (!prevClock || incomingClock.clockTicks <= prevClock.clockTicks) {
          return f;
        }
        const delta = incomingClock.clockTicks - prevClock.clockTicks;
        changed = true;
        return {
          ...f,
          clock_ticks: incomingClock.clockTicks,
          ...(curProt > 0 ? { protection_remaining_ticks: Math.max(0, curProt - delta) } : {}),
        };
      });
      return changed ? next : list;
    };
    const curFactions = deps.stateRef.current.factions;
    const nextFactions = applyFactionsTick(curFactions);
    if (nextFactions !== curFactions) {
      // 受信前に開始された旧勢力一覧応答が減算前の保護残Tickを書き戻さないよう世代を進める
      deps.listFactionsGenRef.current += 1;
      deps.stateRef.current = {
        ...deps.stateRef.current,
        factions: nextFactions,
      };
      deps.setFactions(applyFactionsTick);
    }
    const applyUserCooldownTick = (
      prev: NonNullable<typeof deps.stateRef.current.user>
    ): NonNullable<typeof deps.stateRef.current.user> => {
      if (!incomingClock) {
        return decrementUserCooldowns(prev, 1);
      }
      const prevClock = extractDiplomacyClock(prev);
      const cmp = compareDiplomacyClock(prevClock, incomingClock);
      if (cmp === 'stale') return prev;
      if (cmp === 'accept-switch') {
        if (prevClock !== null) return prev;
        const dec = decrementUserCooldowns(prev, 1);
        return {
          ...dec,
          season_id: incomingClock.seasonId,
          map_generation: incomingClock.mapGeneration,
          clock_ticks: incomingClock.clockTicks,
        };
      }
      if (!prevClock || incomingClock.clockTicks <= prevClock.clockTicks) {
        return prev;
      }
      const delta = incomingClock.clockTicks - prevClock.clockTicks;
      const dec = decrementUserCooldowns(prev, delta);
      return {
        ...dec,
        clock_ticks: incomingClock.clockTicks,
      };
    };
    const curUserForCd = deps.stateRef.current.user;
    if (curUserForCd) {
      const decUser = applyUserCooldownTick(curUserForCd);
      if (decUser !== curUserForCd) {
        deps.stateRef.current = { ...deps.stateRef.current, user: decUser };
        deps.setUser((prev) => (prev ? applyUserCooldownTick(prev) : prev));
      }
    }
    deps.setFactionRefreshSeq((n) => n + 1);
    deps.scheduleJitteredMetadataRefresh();
    return true;
  }

  if (e.type === 'auto_paint_executed') {
    const painted = Number(e.painted_cells ?? 0);
    const reinforced = Math.min(painted, Math.max(0, Number(e.reinforced_cells ?? 0)));
    const expanded = Math.max(0, painted - reinforced);
    const recolored = Math.max(0, Number(e.recolored_cells ?? 0));
    const spent = Number(e.spent_ap ?? 0);
    if (deps.stateRef.current.user !== null && (painted > 0 || recolored > 0)) {
      const parts: string[] = [];
      if (expanded > 0) parts.push(`${expanded}マス獲得`);
      if (reinforced > 0) parts.push(`${reinforced}回重ね塗り`);
      if (recolored > 0) parts.push(`${recolored}マス色変更`);
      const cost = spent > 0 ? `-${formatAp(spent)} AP・` : '';
      deps.pushNotification('info', '自動塗り', cost + parts.join('・'), 'success', {
        localOnly: true, read: true, periodic: true, sound: true,
      });
    }
    return true;
  }

  if (e.type === 'cost_config_updated') {
    if (e.cost_config) {
      const prevDiscountPct =
        deps.stateRef.current.season.cost_config?.encirclement_attack_discount_pct ?? 0;
      const nextDiscountPct = e.cost_config.encirclement_attack_discount_pct ?? 0;
      const captureTicks =
        deps.stateRef.current.season.game_rules?.encirclement_capture_ticks ??
        DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS;
      deps.seasonStatusGenRef.current += 1;
      deps.updateSeasonState((prev) => ({ ...prev, cost_config: e.cost_config }));
      if (nextDiscountPct !== prevDiscountPct && captureTicks === 0) {
        deps.refreshEncirclementTicks?.();
        deps.refreshActiveInspect?.();
        deps.scheduleMultiSelectPlan?.();
      }
      if (typeof e.summary === 'string' && e.summary.trim().length > 0) {
        deps.pushNotification('info', 'コスト設定変更', e.summary, 'info');
      }
    }
    return true;
  }

  if (e.type === 'ap_config_updated') {
    if (e.ap_config) {
      deps.seasonStatusGenRef.current += 1;
      const nextEffMax =
        typeof e.effective_max_ap === 'number'
          ? Number(e.effective_max_ap)
          : typeof e.endgame_boost === 'boolean'
            ? computeEffectiveApBounds(e.ap_config, e.endgame_boost).maxAp
            : undefined;
      deps.updateSeasonState((prev) => ({
        ...prev,
        ap_config: e.ap_config,
        ...(nextEffMax !== undefined ? { effective_max_ap: nextEffMax } : {}),
        ...(typeof e.endgame_boost === 'boolean' ? { endgame_boost_active: e.endgame_boost } : {}),
      }));
      syncUserMaxAp(deps, nextEffMax);
      const apVer =
        typeof e.ap_version === 'number' && Number.isFinite(e.ap_version) && e.ap_version > 0
          ? e.ap_version
          : null;
      if (apVer !== null) {
        if (deps.lastServerApSyncVersionRef && apVer > deps.lastServerApSyncVersionRef.current) {
          deps.lastServerApSyncVersionRef.current = apVer;
        }
        if (deps.apVersionRef) {
          deps.apVersionRef.current += 1;
        }
        for (const queued of deps.sentActionQueueRef.current) {
          if (queued && typeof queued === 'object') {
            (queued as { needsApRefresh?: boolean }).needsApRefresh = true;
          }
        }
        deps.scheduleUserRefresh();
      }
      if (deps.seasonInitializedRef.current && typeof e.endgame_boost === 'boolean') {
        deps.syncEndgameBoostAndNotify(
          e.endgame_boost,
          deps.stateRef.current.season.season_id,
          e.ap_config.endgame_ap_multiplier
        );
      }
      if (typeof e.summary === 'string' && e.summary.trim().length > 0) {
        deps.pushNotification('info', 'AP設定変更', e.summary, 'info');
      }
    }
    return true;
  }

  if (e.type === 'game_title_updated') {
    if (typeof e.game_title === 'string' && e.game_title.trim().length > 0) {
      deps.seasonStatusGenRef.current += 1;
      deps.updateSeasonState((prev) => ({
        ...prev,
        game_title: e.game_title,
      }));
    }
    return true;
  }

  if (e.type === 'point_unit_updated') {
    if (typeof e.point_unit === 'string' && e.point_unit.trim().length > 0) {
      deps.seasonStatusGenRef.current += 1;
      deps.updateSeasonState((prev) => ({
        ...prev,
        point_unit: e.point_unit,
      }));
    }
    return true;
  }

  if (e.type === 'faction_points_updated') {
    // 旧通知の faction_id は送金先や宗主国を含まないため、完全な対象集合がある場合だけ絞る。
    const ids = e.affected_faction_ids;
    const scoped = Array.isArray(ids) && ids.length > 0 && ids.includes(e.faction_id) &&
      ids.every(id => Number.isInteger(id) && id > 0 && id <= 65535);
    if (!scoped || ids.includes(deps.stateRef.current.user?.faction_id)) {
      (deps.setPointRefreshSeq ?? deps.setFactionRefreshSeq)((n) => n + 1);
    }
    deps.scheduleListFactions?.();
    return true;
  }

  if (e.type === 'rules_config_updated') {
    if (
      e.game_rules ||
      e.faction_name_max_len !== undefined ||
      e.effective_max_ap !== undefined ||
      typeof e.endgame_boost === 'boolean'
    ) {
      const prevRules = deps.stateRef.current.season.game_rules;
      const prevCaptureTicks =
        prevRules?.encirclement_capture_ticks ??
        DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS;
      deps.seasonStatusGenRef.current += 1;
      const nextEffMax =
        typeof e.effective_max_ap === 'number' ? Number(e.effective_max_ap) : undefined;
      deps.updateSeasonState((prev) => ({
        ...prev,
        ...(e.game_rules ? { game_rules: e.game_rules } : {}),
        ...(typeof e.season_number === 'number' ? {
          season_number: e.season_number,
          season_start_unix: e.season_start_unix,
          season_end_unix: e.season_end_unix,
          next_season_start_unix: e.next_season_start_unix,
        } : {}),
        ...(e.faction_name_max_len !== undefined
          ? { faction_name_max_len: Number(e.faction_name_max_len) }
          : {}),
        ...(e.game_rules?.max_ticks !== undefined
          ? { max_ticks: Number(e.game_rules.max_ticks) }
          : {}),
        ...(nextEffMax !== undefined ? { effective_max_ap: nextEffMax } : {}),
        ...(typeof e.endgame_boost === 'boolean' ? { endgame_boost_active: e.endgame_boost } : {}),
      }));
      syncUserMaxAp(deps, nextEffMax);
      if (e.game_rules) {
        const nextCaptureTicks = e.game_rules.encirclement_capture_ticks;
        const nextSupplyCutTicks = e.game_rules.supply_cut_abandon_ticks;
        const prevSupplyCutTicks = prevRules?.supply_cut_abandon_ticks;
        if (nextCaptureTicks !== prevCaptureTicks || nextSupplyCutTicks !== prevSupplyCutTicks) {
          if (
            nextCaptureTicks === 0 ||
            prevCaptureTicks === 0 ||
            nextSupplyCutTicks !== prevSupplyCutTicks
          ) {
            deps.refreshEncirclementTicks?.();
          }
          deps.refreshActiveInspect?.();
          deps.scheduleMultiSelectPlan?.();
        }
        const factionRulesChanged =
          prevRules?.secession_territory_min_pct !== e.game_rules.secession_territory_min_pct ||
          prevRules?.secession_territory_max_pct !== e.game_rules.secession_territory_max_pct ||
          prevRules?.secession_min_cluster !== e.game_rules.secession_min_cluster ||
          prevRules?.secession_min_ticks !== e.game_rules.secession_min_ticks ||
          prevRules?.secession_ap_cost !== e.game_rules.secession_ap_cost ||
          prevRules?.faction_create_cooldown_ticks !== e.game_rules.faction_create_cooldown_ticks ||
          prevRules?.point_ap_distribution_cost !== e.game_rules.point_ap_distribution_cost ||
          prevRules?.point_ap_distribution_ticks !== e.game_rules.point_ap_distribution_ticks ||
          prevRules?.point_ap_grant_cooldown_ticks !== e.game_rules.point_ap_grant_cooldown_ticks ||
          prevRules?.dev1_core_point_income !== e.game_rules.dev1_core_point_income ||
          prevRules?.occupied_base_upkeep !== e.game_rules.occupied_base_upkeep ||
          prevRules?.point_settlement_interval_ticks !== e.game_rules.point_settlement_interval_ticks ||
          prevRules?.protectorate_point_tribute_pct !== e.game_rules.protectorate_point_tribute_pct;
        if (factionRulesChanged) {
          deps.setFactionRefreshSeq((n) => n + 1);
        }
        const diplomacy = deps.stateRef.current.diplomacy;
        if ((diplomacy.alliance_max_members ?? 0) !== (e.game_rules.alliance_max_members ?? 0) ||
            (diplomacy.alliance_rejoin_cooldown_ticks ?? 0) !== (e.game_rules.alliance_rejoin_cooldown_ticks ?? 0) ||
            (diplomacy.protectorate_point_tribute_pct ?? 50) !== (e.game_rules.protectorate_point_tribute_pct ?? 50) ||
            (diplomacy.protectorate_max_subjects ?? 0) !== (e.game_rules.protectorate_max_subjects ?? 0) ||
            (diplomacy.protectorate_suzerain_rank_limit ?? 5) !== (e.game_rules.protectorate_suzerain_rank_limit ?? 5) ||
            (diplomacy.protectorate_rejoin_cooldown_ticks ?? 50) !== (e.game_rules.protectorate_rejoin_cooldown_ticks ?? 50)) {
          deps.scheduleJitteredDiplomacyRefresh();
        }
        const maxCreate = Number(e.game_rules.faction_create_cooldown_ticks ?? 0);
        const curUserForCd = deps.stateRef.current.user;
        if (curUserForCd) {
          const clampedUser = clampUserCooldowns(curUserForCd, maxCreate);
          if (clampedUser !== curUserForCd) {
            deps.stateRef.current = { ...deps.stateRef.current, user: clampedUser };
          }
          deps.setUser((prev) => (prev ? clampUserCooldowns(prev, maxCreate) : prev));
          deps.scheduleUserRefresh();
        }
      }
      if (deps.seasonInitializedRef.current && typeof e.endgame_boost === 'boolean') {
        deps.syncEndgameBoostAndNotify(e.endgame_boost, deps.stateRef.current.season.season_id);
      }
      clearCellMetaCache();
      if (typeof e.summary === 'string' && e.summary.trim().length > 0) {
        deps.pushNotification('info', 'ゲームルール変更', e.summary, 'info');
      }
    }
    return true;
  }

  if (e.type === 'endgame_boost_updated') {
    deps.seasonStatusGenRef.current += 1;
    const nextEffMax =
      typeof e.effective_max_ap === 'number' ? Number(e.effective_max_ap) : undefined;
    deps.updateSeasonState((prev) => ({
      ...prev,
      ...(nextEffMax !== undefined ? { effective_max_ap: nextEffMax } : {}),
      ...(typeof e.endgame_boost === 'boolean' ? { endgame_boost_active: e.endgame_boost } : {}),
    }));
    syncUserMaxAp(deps, nextEffMax);
    if (deps.seasonInitializedRef.current && typeof e.endgame_boost === 'boolean') {
      deps.syncEndgameBoostAndNotify(e.endgame_boost, deps.stateRef.current.season.season_id);
    }
    return true;
  }

  if (e.type === 'auto_paint_updated') {
    const replayCtx = deps.replayContextRef.current;
    if (replayCtx && deps.replayItemQueuedAtRef.current <= replayCtx.userFetchStartMs) {
      return true;
    }
    const prevUser = deps.stateRef.current.user;
    if (prevUser === null) {
      return true;
    }
    const nextUser = deps.syncUserAutoPaint?.(e) ?? null;
    if (!nextUser) {
      return true;
    }
    const clientId = deps.clientInstanceIdRef?.current;
    const isSelfSource =
      typeof e.source_client_id === 'string' &&
      e.source_client_id.length > 0 &&
      typeof clientId === 'string' &&
      e.source_client_id === clientId;
    if (!isSelfSource) {
      const editActive = Boolean(deps.autoPaintEditActiveRef?.current);
      const curDraft = deps.autoPaintDraftRef?.current ?? null;
      if (
        !editActive &&
        curDraft !== null &&
        (areAutoPaintDraftsEqual(curDraft, buildAutoPaintDraftFromUser(prevUser)) ||
          areAutoPaintDraftsEqual(curDraft, buildAutoPaintDraftFromUser(nextUser)))
      ) {
        deps.clearAutoPaintDraft?.();
        return true;
      }
      const hasUnsavedModalEdit =
        deps.modalRef.current === 'autopaint' && Boolean(deps.autoPaintModalDirtyRef?.current);
      if (editActive || curDraft !== null || hasUnsavedModalEdit) {
        deps.addToast(
          '他の端末で自動塗り設定が変更されました（現在の編集内容は保持しています）',
          'info'
        );
      }
    }
    return true;
  }

  if (e.type === 'ap_synced') {
    const replayCtx = deps.replayContextRef.current;
    const isStaleReplay = Boolean(
      replayCtx && deps.replayItemQueuedAtRef.current <= replayCtx.userFetchStartMs
    );
    const nextAp = Number(e.ap);
    const apVer =
      typeof e.ap_version === 'number' && Number.isFinite(e.ap_version) && e.ap_version > 0
        ? e.ap_version
        : null;
    if (apVer !== null && deps.lastServerApSyncVersionRef) {
      if (apVer <= deps.lastServerApSyncVersionRef.current) {
        return true;
      }
      deps.lastServerApSyncVersionRef.current = apVer;
    }
    // /me 取得前の通知も版だけは記録し、後着した古い塗り通知を拒否する。
    if (isStaleReplay) return true;
    if (apVer === null && deps.lastServerApSyncVersionRef && deps.lastServerApSyncVersionRef.current > 0) {
      // 版なしの互換通知で確定順が判定できない場合は古い値で上書きせず /me で再照合する
      deps.scheduleUserRefresh();
      return true;
    }
    if (deps.sentActionQueueRef.current.length > 0) {
      // 別タブの AP 更新と自タブの未応答操作が交錯した場合は、旧応答による逆転を防ぎ最新 /me を再照合する
      deps.apVersionRef.current += 1;
      for (const queued of deps.sentActionQueueRef.current) {
        if (queued && typeof queued === 'object') {
          (queued as { needsApRefresh?: boolean }).needsApRefresh = true;
        }
      }
      deps.scheduleUserRefresh();
    } else if (Number.isFinite(nextAp) && nextAp >= 0) {
      if (deps.apVersionRef) {
        deps.apVersionRef.current += 1;
      }
      deps.syncUserAp?.(nextAp);
      deps.scheduleMultiSelectPlan?.();
    }
    return true;
  }

  if (e.type === 'ap_granted') {
    const replayCtx = deps.replayContextRef.current;
    const isStaleReplay = Boolean(replayCtx && deps.replayItemQueuedAtRef.current <= replayCtx.userFetchStartMs);
    const apVer =
      typeof e.ap_version === 'number' && Number.isFinite(e.ap_version) && e.ap_version > 0
        ? e.ap_version
        : null;
    if (apVer !== null && deps.lastServerApSyncVersionRef) {
      if (apVer <= deps.lastServerApSyncVersionRef.current) {
        return true;
      }
      deps.lastServerApSyncVersionRef.current = apVer;
    }
    if (!isStaleReplay) {
      // 付与通知は後続の操作応答より遅れて届く場合も先着する場合もある。
      // 取得中の旧残高を除外し、未応答操作にも AP 再照合印を付けて旧 AP の復活を防ぐ。
      deps.apVersionRef.current += 1;
      for (const queued of deps.sentActionQueueRef.current) {
        if (queued && typeof queued === 'object') {
          (queued as { needsApRefresh?: boolean }).needsApRefresh = true;
        }
      }
      deps.scheduleJitteredMetadataRefresh();
    }
    if (deps.stateRef.current.user !== null) {
      if (e.all === true && e.mode === 'add' && typeof e.delta === 'number') {
        deps.addToast(
          `管理者により全プレイヤーのAPが残高・上限の範囲で ${e.delta >= 0 ? '+' : ''}${formatAp(e.delta)} 調整されました`,
          'info'
        );
      } else if (e.all === true && typeof e.ap === 'number' && Number.isFinite(e.ap)) {
        deps.addToast(`管理者により全プレイヤーのAPが ${formatAp(Number(e.ap))} に設定されました`, 'info');
      } else if (typeof e.ap === 'number' && Number.isFinite(e.ap)) {
        const balance = formatAp(e.ap);
        deps.addToast(e.applied_delta === 0
          ? `管理者のAP操作による増減はありません（現在 ${balance} AP）`
          : `管理者によりAPが ${balance} AP に変更されました`, 'info');
      }
    }
    return true;
  }

  return false;
}
