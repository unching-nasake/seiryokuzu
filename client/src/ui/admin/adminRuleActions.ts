import { clearIfUnauthorized } from './adminSession';
import { confirmExpiredSeasons } from './confirmations';
import type { Dispatch, StateUpdater } from 'preact/hooks';
import { api, ApiError } from '../../shared/api';
import { AdminStatus, ApConfig, CostConfig, GameRulesConfig, MAX_POINT_UNIT_LEN } from '../../shared/protocol';
import {
  buildObjectConfigPatch, buildRulesConfigPatch, GameRulesSection, mergeGameRulesSection,
  syncRulesAfterSave, syncRulesBaseAfterSave,
  checkApChargeRulesConfig, checkApConfig, checkCostConfig, checkGameRulesConfig,
} from './adminConfig';

type Setter<T> = Dispatch<StateUpdater<T>>;

/** 送信後の再編集は下書きに残し、未送信の変更を次の保存で競合検知できるようにする。 */
function applySavedDraft<T extends object>(
  setDraft: Setter<T>, baseRef: { current: T } | undefined,
  submitted: T, savedBase: T, savedDraft = savedBase
) {
  const previousBase = baseRef?.current;
  const nextBase = { ...savedBase };
  if (baseRef) baseRef.current = nextBase;
  setDraft(current => {
    if (current === submitted) return savedDraft;
    const next = { ...savedDraft };
    for (const key of Object.keys(current) as Array<keyof T>) {
      if (Object.is(current[key], submitted[key])) continue;
      next[key] = current[key];
      // 応答待ちに初めて編集した項目は、他画面が変更した値を編集元にしない。
      if (previousBase && Object.is(previousBase[key], submitted[key]) && !Object.is(current[key], savedBase[key])) {
        nextBase[key] = previousBase[key];
      }
    }
    return next;
  });
}

export type SaveTarget = 'ap' | 'cost' | 'all' | 'title' | 'point_unit' | GameRulesSection;
export interface AdminNotice {
  text: string;
  kind: 'ok' | 'warn' | 'err';
  target?: SaveTarget;
  fields?: string[];
}

interface RuleActionParams {
  apConfig: ApConfig;
  costConfig: CostConfig;
  gameRules: GameRulesConfig;
  apBaseRef?: { current: ApConfig };
  costBaseRef?: { current: CostConfig };
  rulesBaseRef: { current: GameRulesConfig };
  busyRef: { current: boolean };
  statusGenRef: { current: number };
  clearAdminSession: () => void;
  matchesSession: (me: AdminStatus) => boolean;
  isCurrent: (generation: number) => boolean;
  beginBusy: () => boolean;
  endBusy: () => void;
  setApConfig: Setter<ApConfig>;
  setCostConfig: Setter<CostConfig>;
  setGameRules: Setter<GameRulesConfig>;
  setStatus: Setter<AdminStatus | null>;
  setNotice: Setter<AdminNotice | null>;
  setSeedInitialAp: Setter<number>;
  loadDebugAccounts: () => Promise<void>;
  pointUnitInput?: string;
  pointUnitBaseRef?: { current: string };
  setPointUnitInput?: Setter<string>;
  currentPointUnit?: string;
}

export function createAdminRuleActions({
  apConfig, costConfig, gameRules, apBaseRef, costBaseRef, rulesBaseRef, busyRef, statusGenRef, isCurrent, clearAdminSession, matchesSession,
  beginBusy, endBusy, setApConfig, setCostConfig, setGameRules, setStatus,
  setNotice, setSeedInitialAp, loadDebugAccounts,
  pointUnitInput, pointUnitBaseRef, setPointUnitInput, currentPointUnit,
}: RuleActionParams) {
  // 保存失敗時は未保存の下書きを消さず、サーバー側の確定値（status）のみ再同期する
  const syncConfirmedStatusFromAdminMe = async () => {
    const generation = statusGenRef.current;
    try {
      const me = await api.adminMe();
      if (!isCurrent(generation) || !matchesSession(me)) return;
      setStatus(me);
      if (me.ap_config) {
        setSeedInitialAp((prev) => Math.min(prev, me.effective_max_ap ?? me.ap_config!.max_ap));
      }
      return me;
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      // 再同期失敗時は既存の通知のみ維持
    }
  };

  // 競合した送信項目のみ、確認した値を次回の比較元にする。送信中の再編集は保持する。
  const resolveConflict = async (err: unknown, target: SaveTarget, rules?: Partial<GameRulesConfig>) => {
    if (!(err instanceof ApiError) || err.status !== 409 || err.code !== 'config_conflict') return false;
    const me = await syncConfirmedStatusFromAdminMe();
    if (!me) return false;
    const messages: string[] = [];
    function review<T extends object>(
      ref: { current: T } | undefined, latest: T | undefined, submitted: T,
      setter: Setter<T>, fields: Partial<T> = submitted
    ) {
      if (!ref || !latest) return;
      for (const key of Object.keys(fields) as Array<keyof T>) {
        const desired = submitted[key];
        const value = latest[key];
        if (!(key in latest) || Object.is(ref.current[key], desired) ||
            Object.is(ref.current[key], value) || Object.is(desired, value)) continue;
        const detail = `${String(key)}　最新値 ${value} ／ 下書き ${desired}`;
        const keep = window.confirm(`${detail}\n下書きを残して、次の保存時に最新値を上書きしますか？\nキャンセルで最新値の採用を選べます。`);
        if (!keep && !window.confirm(`${detail}\nこの項目だけ最新値を採用しますか？`)) continue;
        ref.current = { ...ref.current, [key]: value };
        if (!keep) setter(current => Object.is(current[key], desired) ? { ...current, [key]: value } : current);
        messages.push(`${detail}（${keep ? '下書きを保持' : '最新値を採用'}）`);
      }
    }
    if (target === 'ap' || target === 'all') review(apBaseRef, me.ap_config, apConfig, setApConfig);
    if (target === 'cost' || target === 'all') review(costBaseRef, me.cost_config, costConfig, setCostConfig);
    if (rules) review(rulesBaseRef, me.game_rules, gameRules, setGameRules, rules);
    if (!messages.length) return false;
    setNotice({ target, kind: 'warn', text: messages.join('、') + '。未保存の変更を確認して再度保存してください。' });
    return true;
  };

  const handleSaveApConfig = async (e: Event) => {
    e.preventDefault();
    if (busyRef.current) return;
    const validationErr = checkApConfig(apConfig);
    if (validationErr) {
      setNotice({ target: 'ap', ...validationErr, kind: 'err' });
      return;
    }
    const editBase = rulesBaseRef.current;
    const apChargePatch = buildRulesConfigPatch(editBase, gameRules, ['ap_charge']);
    const apChargeEdited = Object.keys(apChargePatch.changes).length > 0;
    if (apChargeEdited) {
      const chargeErr = checkApChargeRulesConfig(gameRules);
      if (chargeErr) {
        setNotice({ target: 'ap', ...chargeErr, kind: 'err' });
        return;
      }
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      if (apChargeEdited) {
        const apChargePayload = mergeGameRulesSection(editBase, gameRules, 'ap_charge');
        const apPatch = apBaseRef ? buildObjectConfigPatch(apBaseRef.current, apConfig) : undefined;
        const res = await api.adminUpdateAllConfig(
          {
            ap_config: apConfig,
            cost_config: costBaseRef?.current ?? costConfig,
            game_rules: apChargePayload,
            ...(apPatch ? { ap_config_patch: apPatch } : {}),
            cost_config_patch: { changes: {}, base: {} },
            game_rules_patch: apChargePatch,
          },
          [],
          false,
          { preserveTimelapseRetention: true }
        );
        if (!isCurrent(generation)) return;
        applySavedDraft(setApConfig, apBaseRef, apConfig, res.ap_config);
        applySavedDraft(
          setGameRules,
          rulesBaseRef,
          gameRules,
          syncRulesBaseAfterSave(editBase, gameRules, res.game_rules, 'ap_charge'),
          syncRulesAfterSave(gameRules, editBase, res.game_rules, 'ap_charge')
        );
        const nextEffMax = res.effective_max_ap ?? res.ap_config.max_ap;
        setStatus((prev) =>
          prev
            ? {
                ...prev,
                ap_config: res.ap_config,
                game_rules: res.game_rules,
                ...(res.effective_max_ap !== undefined ? { effective_max_ap: res.effective_max_ap } : {}),
                ...(res.endgame_boost_active !== undefined
                  ? { endgame_boost_active: res.endgame_boost_active }
                  : {}),
              }
            : prev
        );
        setSeedInitialAp((prev) => Math.min(prev, nextEffMax));
        setNotice({
          target: 'ap',
          text: `AP設定を保存しました（初期 ${res.ap_config.initial_ap} / 上限 ${res.ap_config.max_ap} / 毎Tick補充 ${res.ap_config.refill_min}〜${res.ap_config.refill_max} / APチャージ費用 ${res.game_rules.point_ap_distribution_cost} / 配布 ${res.game_rules.point_ap_distribution_ticks}Tick / クールダウン ${res.game_rules.point_ap_grant_cooldown_ticks}Tick）`,
          kind: 'ok',
        });
        await loadDebugAccounts();
        return;
      }
      const res = await api.adminUpdateApConfig({
        ...apConfig,
        ...(apBaseRef && { patch: buildObjectConfigPatch(apBaseRef.current, apConfig) }),
      });
      if (!isCurrent(generation)) return;
      applySavedDraft(setApConfig, apBaseRef, apConfig, res.ap_config);
      const nextEffMax = res.effective_max_ap ?? res.ap_config.max_ap;
      setStatus((prev) =>
        prev
          ? {
              ...prev,
              ap_config: res.ap_config,
              ...(res.effective_max_ap !== undefined ? { effective_max_ap: res.effective_max_ap } : {}),
              ...(res.endgame_boost_active !== undefined
                ? { endgame_boost_active: res.endgame_boost_active }
                : {}),
            }
          : prev
      );
      setSeedInitialAp((prev) => Math.min(prev, nextEffMax));
      setNotice({
        target: 'ap',
        text: `AP設定を保存しました（初期 ${res.ap_config.initial_ap} / 上限 ${res.ap_config.max_ap} / 毎Tick補充 ${res.ap_config.refill_min}〜${res.ap_config.refill_max}）`,
        kind: 'ok',
      });
      await loadDebugAccounts();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      if (await resolveConflict(err, 'ap', apChargePatch.base) || !isCurrent(generation)) return;
      await syncConfirmedStatusFromAdminMe();
      if (!isCurrent(generation)) return;
      setNotice({ target: 'ap', text: err instanceof Error ? err.message : String(err), kind: 'err' });
    } finally {
      endBusy();
    }
  };

  const handleSaveCostConfig = async (e: Event) => {
    e.preventDefault();
    if (busyRef.current) return;
    const validationErr = checkCostConfig(costConfig);
    if (validationErr) {
      setNotice({ target: 'cost', ...validationErr, kind: 'err' });
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminUpdateCostConfig({
        ...costConfig,
        ...(costBaseRef && { patch: buildObjectConfigPatch(costBaseRef.current, costConfig) }),
      });
      if (!isCurrent(generation)) return;
      applySavedDraft(setCostConfig, costBaseRef, costConfig, res.cost_config);
      setStatus((prev) => (prev ? { ...prev, cost_config: res.cost_config } : prev));
      setNotice({
        target: 'cost',
        text: `コスト設定を保存しました（塗り基本 ${res.cost_config.claim_cost} / 重ね塗り ${res.cost_config.reinforce_cost} / 敵地（占領地）倍率 ${res.cost_config.enemy_normal_multiplier}倍 / 敵地中核倍率 ${res.cost_config.enemy_core_multiplier}倍 / 中核距離 ${res.cost_config.core_distance_threshold}マス超 ${res.cost_config.core_distance_step}マスごと +${res.cost_config.core_distance_rate} AP / 包囲攻撃ボーナス ${(res.cost_config.encirclement_attack_discount_pct) === 0 ? '無効' : `-${res.cost_config.encirclement_attack_discount_pct}%`}）`,
        kind: 'ok',
      });
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      if (await resolveConflict(err, 'cost') || !isCurrent(generation)) return;
      setNotice({ target: 'cost', text: (err as Error).message, kind: 'err' });
    } finally {
      endBusy();
    }
  };

  const handleSaveRulesConfig = async (e: Event, section: GameRulesSection) => {
    e.preventDefault();
    if (busyRef.current) return;
    // 編集元スナップショットとの差分だけを送り、別タブの日程や無関係セクションを巻き戻さない
    const editBase = rulesBaseRef.current;
    const retentionEdited = section === 'schedule' && gameRules.timelapse_retention !== editBase.timelapse_retention;
    const payload = mergeGameRulesSection(editBase, gameRules, section);

    const validationErr = checkGameRulesConfig(payload);
    if (validationErr) {
      setNotice({ target: section, ...validationErr, kind: 'err' });
      return;
    }
    const patch = buildRulesConfigPatch(editBase, gameRules, [section]);
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const keep = payload.timelapse_retention;
      let confirmedIds: number[] = [];
      if (retentionEdited && keep > 0 && (!editBase.timelapse_retention || keep < editBase.timelapse_retention)) {
        const { seasons } = await api.listTimelapseSeasons();
        if (!isCurrent(generation)) return;
        const ids = confirmExpiredSeasons(seasons, keep);
        if (!ids) return;
        confirmedIds = ids;
      }
      const resetMaxTicksAuto =
        section === 'tick' &&
        gameRules.max_ticks_auto === true &&
        editBase.max_ticks_auto !== true;
      const res = await api.adminUpdateRulesConfig(
        patch,
        confirmedIds,
        section === 'tick' && !resetMaxTicksAuto && patch.changes.max_ticks !== undefined,
        {
          ...(retentionEdited
            ? { expectedTimelapseRetention: editBase.timelapse_retention }
            : { preserveTimelapseRetention: true }),
          ...(resetMaxTicksAuto ? { resetMaxTicksAuto: true } : {}),
        }
      );
      if (!isCurrent(generation)) return;
      // 別セクションの未保存編集を消さないよう該当セクションのフィールドのみ同期する
      const prevBase = rulesBaseRef.current;
      applySavedDraft(setGameRules, rulesBaseRef, gameRules,
        syncRulesBaseAfterSave(prevBase, gameRules, res.game_rules, section),
        syncRulesAfterSave(gameRules, prevBase, res.game_rules, section));
      // max_ticks 変更に伴う自動凍結の発動・解除（phase 変更）を含めて status を最新化する
      try {
        const me = await api.adminMe();
        if (!isCurrent(generation) || !matchesSession(me)) return;
        setStatus(me);
      } catch (err) {
        if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
        setStatus((prev) => (prev ? { ...prev, game_rules: res.game_rules } : prev));
      }
      const paintMax = res.game_rules.paint_max_per_sec;
      const paintBurst = res.game_rules.paint_burst;
      const recolorMax = res.game_rules.recolor_max_per_sec;
      const recolorBurst = res.game_rules.recolor_burst;
      const recolorThresh = res.game_rules.recolor_penalty_threshold;
      const recolorWindow = res.game_rules.recolor_penalty_window_minutes;
      const recolorGlobal = res.game_rules.recolor_global_max_per_sec;
      const savedText =
        section === 'schedule'
          ? `シーズン設定を保存しました（${res.game_rules.season_months}か月ごと・${res.game_rules.season_start_day}日 ${String(res.game_rules.season_start_hour).padStart(2, '0')}:${String(res.game_rules.season_start_minute).padStart(2, '0')} JST）`
          : section === 'territory'
            ? `領土設定を保存しました（最大層数 ${res.game_rules.max_layers} / 初期中核枠 ${res.game_rules.initial_core_quota} / 同化 ${res.game_rules.assimilation_required_ticks}Tick / 同化範囲 ${res.game_rules.assimilation_max_distance === 0 ? '無制限' : `${res.game_rules.assimilation_max_distance}マス`} / 海越え同化範囲 ${(res.game_rules.overseas_assimilation_max_distance) === 0 ? '無制限' : `${res.game_rules.overseas_assimilation_max_distance}マス`} / 旧中核保持 ${res.game_rules.old_core_ttl_ticks}Tick / 包囲陥落 ${(res.game_rules.encirclement_capture_ticks) === 0 ? '無効' : `${res.game_rules.encirclement_capture_ticks}Tick`}）`
            : section === 'tick'
              ? `Tick設定を保存しました（間隔 ${res.game_rules.tick_interval_minutes}分 / 終了 ${res.game_rules.max_ticks}Tick）`
              : section === 'diplomacy'
                ? `外交・勢力設定を保存しました（停戦期間 ${res.game_rules.ceasefire_duration_ticks} Tick / 設立後保護期間 ${res.game_rules.faction_protection_ticks} Tick / 設立間隔 ${res.game_rules.faction_create_cooldown_ticks} Tick / 独立持出 ${res.game_rules.secession_territory_min_pct}〜${res.game_rules.secession_territory_max_pct}%）`
                : `操作レート設定を保存しました（通常塗り ${paintMax}回/秒・バースト${paintBurst} / 色変更 ${recolorMax}回/秒・バースト${recolorBurst} / しきい値 ${recolorThresh === 0 ? '無効' : `${recolorThresh}回 / ${recolorWindow}分`} / 全体上限 ${recolorGlobal === 0 ? '無制限' : `${recolorGlobal}回/秒`}）`;
      setNotice({ target: section, text: savedText, kind: 'ok' });
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      if (await resolveConflict(err, section, patch.base) || !isCurrent(generation)) return;
      setNotice({ target: section, text: (err as Error).message, kind: 'err' });
    } finally {
      endBusy();
    }
  };

  const handleSaveAllRules = async () => {
    if (busyRef.current) return;
    // 送信前にすべての設定を検証し、1つでも不正があれば部分適用を防ぐため一切送信しない
    const apErr = checkApConfig(apConfig);
    if (apErr) {
      setNotice({ target: 'all', ...apErr, kind: 'err' });
      return;
    }
    const safeAp: ApConfig = {
      ...apConfig,
    };
    const apPatch = apBaseRef ? buildObjectConfigPatch(apBaseRef.current, safeAp) : undefined;
    const costPatch = costBaseRef ? buildObjectConfigPatch(costBaseRef.current, costConfig) : undefined;
    // コスト未編集の一括保存では、旧基準で保存済みのコスト設定をクライアント側で一律に止めずサーバーの互換判定へ委ねる
    const costEdited = !costPatch || Object.keys(costPatch.changes).length > 0;
    const costErr = costEdited ? checkCostConfig(costConfig) : null;
    if (costErr) {
      setNotice({ target: 'all', ...costErr, kind: 'err' });
      return;
    }
    const mergeRulesTabSections = (base: GameRulesConfig, source: GameRulesConfig): GameRulesConfig =>
      (['ap_charge', 'territory', 'tick', 'diplomacy', 'recolor'] as const).reduce(
        (acc, section) => mergeGameRulesSection(acc, source, section),
        base
      );
    const editBase = rulesBaseRef.current;
    const rulesPayload = mergeRulesTabSections(editBase, gameRules);
    const rulesErr = checkGameRulesConfig(rulesPayload);
    if (rulesErr) {
      setNotice({ target: 'all', ...rulesErr, kind: 'err' });
      return;
    }
    const rulesPatch = buildRulesConfigPatch(editBase, gameRules, [
      'ap_charge',
      'territory',
      'tick',
      'diplomacy',
      'recolor',
    ]);
    let pointUnitPayload: { point_unit: string; expected_point_unit?: string } | null = null;
    if (pointUnitInput !== undefined && pointUnitInput.trim() !== pointUnitBaseRef?.current) {
      const trimmedUnit = pointUnitInput.trim();
      if (!trimmedUnit) {
        setNotice({ target: 'all', fields: ['point_unit'], text: '勢力ポイントの単位を入力してください', kind: 'err' });
        return;
      }
      if (Array.from(trimmedUnit).length > MAX_POINT_UNIT_LEN) {
        setNotice({
          target: 'all',
          fields: ['point_unit'],
          text: `勢力ポイントの単位は ${MAX_POINT_UNIT_LEN} 文字以内で入力してください`,
          kind: 'err',
        });
        return;
      }
      const baseUnit = pointUnitBaseRef?.current;
      const pointUnitEdited = baseUnit === undefined || trimmedUnit !== baseUnit;
      if (pointUnitEdited) {
        if (
          baseUnit !== undefined &&
          currentPointUnit !== undefined &&
          currentPointUnit !== baseUnit &&
          currentPointUnit !== trimmedUnit &&
          !window.confirm(
            `別画面で勢力ポイント単位が「${currentPointUnit}」に変更されました。「${trimmedUnit}」に上書きしますか？`
          )
        ) {
          return;
        }
        pointUnitPayload = {
          point_unit: trimmedUnit,
          ...(currentPointUnit !== undefined || baseUnit !== undefined
            ? { expected_point_unit: currentPointUnit ?? baseUnit }
            : {}),
        };
      }
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const resetMaxTicksAuto =
        gameRules.max_ticks_auto === true && editBase.max_ticks_auto !== true;
      const allRes = await api.adminUpdateAllConfig(
        {
          ap_config: safeAp,
          cost_config: costConfig,
          game_rules: rulesPayload,
          ...(apPatch ? { ap_config_patch: apPatch } : {}),
          ...(costPatch ? { cost_config_patch: costPatch } : {}),
          game_rules_patch: rulesPatch,
          ...(pointUnitPayload ?? {}),
        },
        [],
        !resetMaxTicksAuto && rulesPatch.changes.max_ticks !== undefined,
        {
          preserveTimelapseRetention: true,
          ...(resetMaxTicksAuto ? { resetMaxTicksAuto: true } : {}),
        }
      );
      if (!isCurrent(generation)) return;

      applySavedDraft(setApConfig, apBaseRef, apConfig, allRes.ap_config);
      applySavedDraft(setCostConfig, costBaseRef, costConfig, allRes.cost_config);
      // マップタブの未保存開幕スケジュールを消さないようルールタブの項目のみ同期する
      applySavedDraft(setGameRules, rulesBaseRef, gameRules,
        mergeRulesTabSections(rulesBaseRef.current, allRes.game_rules),
        mergeRulesTabSections(gameRules, allRes.game_rules));
      if (pointUnitPayload && allRes.point_unit !== undefined) {
        const savedUnit = allRes.point_unit;
        if (pointUnitBaseRef) pointUnitBaseRef.current = savedUnit;
        setPointUnitInput?.((prev) => (prev === pointUnitInput ? savedUnit : prev));
      }
      let nextSeedMax = allRes.effective_max_ap ?? allRes.ap_config.max_ap;
      try {
        const me = await api.adminMe();
        if (!isCurrent(generation) || !matchesSession(me)) return;
        setStatus(me);
        if (me.effective_max_ap !== undefined) {
          nextSeedMax = me.effective_max_ap;
        }
      } catch (err) {
        if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
        setStatus((prev) =>
          prev
            ? {
                ...prev,
                ap_config: allRes.ap_config,
                ...(allRes.effective_max_ap !== undefined
                  ? { effective_max_ap: allRes.effective_max_ap }
                  : {}),
                ...(allRes.endgame_boost_active !== undefined
                  ? { endgame_boost_active: allRes.endgame_boost_active }
                  : {}),
                cost_config: allRes.cost_config,
                game_rules: allRes.game_rules,
                ...(allRes.point_unit !== undefined ? { point_unit: allRes.point_unit } : {}),
              }
            : prev
        );
      }
      setSeedInitialAp((prev) => Math.min(prev, nextSeedMax));
      setNotice({
        target: 'all',
        text: 'このタブの変更をまとめて保存しました。',
        kind: 'ok',
      });
      await loadDebugAccounts();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      if (await resolveConflict(err, 'all', rulesPatch.base) || !isCurrent(generation)) return;
      await syncConfirmedStatusFromAdminMe();
      if (!isCurrent(generation)) return;
      const msg = err instanceof Error ? err.message : String(err);
      setNotice({ target: 'all', text: msg, kind: 'err' });
    } finally {
      endBusy();
    }
  };

  return { handleSaveApConfig, handleSaveCostConfig, handleSaveRulesConfig, handleSaveAllRules };
}
