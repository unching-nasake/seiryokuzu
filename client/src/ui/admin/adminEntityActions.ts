import type { Dispatch, StateUpdater } from 'preact/hooks';
import { api, ApiError } from '../../shared/api';
import type { AdminDebugAccount, AdminStatus, FactionSummary } from '../../shared/protocol';
import { formatFactionDissolution } from './adminConfig';
import type { FactionRenameDraft } from './AdminFactionsTab';
import type { AdminNotice } from './adminRuleActions';
import { clearIfUnauthorized } from './adminSession';
import { MERGE_SESSION_EFFECTS } from './confirmations';

type Setter<T> = Dispatch<StateUpdater<T>>;

export interface AdminEntityActionsDeps {
  status: AdminStatus | null;
  factions: FactionSummary[];
  debugAccounts: AdminDebugAccount[];
  renameInputs: Record<number, FactionRenameDraft>;
  busyRef: { current: boolean };
  statusGenRef: { current: number };
  entityGenerationRef: { current: string | null };
  entitySeasonIdRef: { current: number | null };
  isCurrent: (generation: number) => boolean;
  matchesSession: (me: AdminStatus) => boolean;
  beginBusy: () => boolean;
  endBusy: () => void;
  clearAdminSession: () => void;
  setNotice: Setter<AdminNotice | null>;
  setRenameInputs: Setter<Record<number, FactionRenameDraft>>;
  setStatus: Setter<AdminStatus | null>;
  loadDebugAccounts: () => Promise<void>;
  drawPreview: () => Promise<unknown>;
}

/** 管理画面の勢力・プレイヤー変更操作ハンドラを生成する */
export function createAdminEntityActions(deps: AdminEntityActionsDeps) {
  const {
    status,
    factions,
    debugAccounts,
    renameInputs,
    busyRef,
    statusGenRef,
    entityGenerationRef,
    entitySeasonIdRef,
    isCurrent,
    matchesSession,
    beginBusy,
    endBusy,
    clearAdminSession,
    setNotice,
    setRenameInputs,
    setStatus,
    loadDebugAccounts,
    drawPreview,
  } = deps;

  const handleRenameFaction = async (fid: number, expectedName: string) => {
    if (busyRef.current) return;
    const draft = renameInputs[fid];
    const nextName = (draft?.value ?? '').trim();
    if (!nextName) return;
    // HTML の maxlength は UTF-16 単位なので、サーバーと同じ文字数で判定する。
    const nameLimit = status?.faction_name_max_len ?? 16;
    if (Array.from(nextName).length > nameLimit) {
      setNotice({ text: `勢力名は${nameLimit}文字以内で入力してください`, kind: 'err' });
      return;
    }
    const entityGeneration = draft?.entityGeneration || entityGenerationRef.current;
    const expectedSeasonId = draft?.seasonId ?? entitySeasonIdRef.current ?? status?.season_id;
    const pinnedExpectedName = draft?.expectedName ?? expectedName;
    if (!entityGeneration || typeof expectedSeasonId !== 'number') {
      setNotice({
        text: '一覧の世代情報を取得できていないため勢力名変更を中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return;
    }
    const currentFaction = factions.find((f) => f.id === fid);
    if (currentFaction && currentFaction.name !== pinnedExpectedName) {
      setNotice({
        text: `勢力名が編集開始時の「${pinnedExpectedName}」から「${currentFaction.name}」へ変更されています。「現在の名前で再確認」してから保存してください。`,
        kind: 'err',
      });
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      await api.adminRenameFaction(fid, nextName, {
        expected_season_id: expectedSeasonId,
        entity_generation: entityGeneration,
        expected_name: pinnedExpectedName,
      });
      if (!isCurrent(generation)) return;
      setNotice({ text: `勢力 #${fid} の名称を「${nextName}」に変更しました`, kind: 'ok' });
      setRenameInputs((prev) => {
        const cur = prev[fid];
        if (!cur || cur.value !== draft?.value || cur.expectedName !== pinnedExpectedName) {
          return prev;
        }
        const next = { ...prev };
        delete next[fid];
        return next;
      });
      await loadDebugAccounts();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.status === 409) {
        await loadDebugAccounts();
      }
    } finally {
      endBusy();
    }
  };

  const handleDeleteFaction = async (fid: number, name: string) => {
    if (busyRef.current) return;
    const entityGeneration = entityGenerationRef.current;
    if (!entityGeneration) {
      setNotice({
        text: '一覧の世代情報を取得できていないため勢力削除を中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return;
    }
    if (!window.confirm(`勢力「${name}」を解散し、領土をすべて無所属に戻しますか？`)) {
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminDeleteFaction(fid, {
        entity_generation: entityGeneration,
        expected_name: name,
      });
      if (!isCurrent(generation)) return;
      setNotice({
        text: formatFactionDissolution(name, res.cleared_cells),
        kind: 'ok',
      });
      await loadDebugAccounts();
      if (!isCurrent(generation)) return;
      await drawPreview();
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.status === 409) {
        await loadDebugAccounts();
      }
    } finally {
      endBusy();
    }
  };

  const handleDeleteUser = async (acc: AdminDebugAccount) => {
    if (busyRef.current) return;
    const entityGeneration = entityGenerationRef.current;
    if (!entityGeneration) {
      setNotice({
        text: '一覧の世代情報を取得できていないためユーザー削除を中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return;
    }
    let confirmMsg = `プレイヤー「${acc.username}」を削除しますか？`;
    let expectedOutcome: 'user_only' | 'transfer_leader' | 'dissolve_faction' = 'user_only';
    if (acc.is_leader && acc.faction_id > 0) {
      const hasOtherMembers = debugAccounts.some(
        (other) => other.id !== acc.id && other.faction_id === acc.faction_id
      );
      expectedOutcome = hasOtherMembers ? 'transfer_leader' : 'dissolve_faction';
      confirmMsg = hasOtherMembers
        ? `勢力「${acc.faction_name}」の勢力主「${acc.username}」を削除しますか？\n勢力主は自動的に他のメンバー（副主優先・参加順）へ引き継がれます。`
        : `勢力「${acc.faction_name}」の勢力主「${acc.username}」を削除しますか？\n他にメンバーがいないため、勢力「${acc.faction_name}」も同時に解散され領土がすべて無所属に戻ります。`;
    }
    if (!window.confirm(confirmMsg)) {
      return;
    }
    if (!beginBusy()) return;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminDeleteUser(acc.id, {
        entity_generation: entityGeneration,
        expected_username: acc.username,
        expected_faction_id: acc.faction_id,
        expected_outcome: expectedOutcome,
      });
      if (!isCurrent(generation)) return;
      if (res.new_leader_username) {
        setNotice({
          text: `プレイヤー「${acc.username}」を削除し、勢力主を「${res.new_leader_username}」へ引き継ぎました`,
          kind: 'ok',
        });
      } else if (res.dissolved_faction_name) {
        setNotice({
          text: `勢力主「${acc.username}」を削除し、${formatFactionDissolution(res.dissolved_faction_name, res.cleared_cells)}`,
          kind: 'ok',
        });
      } else {
        setNotice({ text: `プレイヤー「${acc.username}」を削除しました`, kind: 'ok' });
      }
      await loadDebugAccounts();
      if (!isCurrent(generation)) return;
      if (res.dissolved_faction_id || acc.is_online) {
        try {
          const me = await api.adminMe();
          if (!isCurrent(generation) || !matchesSession(me)) return;
          setStatus(me);
        } catch (err) {
          if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
          // ステータス再同期失敗時は通知のみ維持
        }
      }
      if (res.dissolved_faction_id) {
        void drawPreview();
      }
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.status === 409) {
        await loadDebugAccounts();
      }
    } finally {
      endBusy();
    }
  };

  const handleMergeUser = async (
    target: AdminDebugAccount,
    source: AdminDebugAccount
  ): Promise<boolean> => {
    if (busyRef.current) return false;
    const entityGeneration = entityGenerationRef.current;
    if (!entityGeneration) {
      setNotice({
        text: '一覧の世代情報を取得できていないためアカウント引き継ぎを中止しました。一覧を再取得して対象を再確認してください。',
        kind: 'err',
      });
      void loadDebugAccounts();
      return false;
    }
    const confirmMsg =
      `アカウント引き継ぎを実行しますか？\n\n` +
      `・残すアカウント（元）: ${target.username} (ID: ${target.id})\n` +
      `・削除されるアカウント（新）: ${source.username} (ID: ${source.id})\n\n` +
      `「${source.username}」のパスワードのみを「${target.username}」へ引き継ぎ、「${source.username}」は削除されます（AP・ユーザー名は元アカウントのまま維持）。\n` +
      `${MERGE_SESSION_EFFECTS}\n` +
      `ユーザー名「${target.username}」＋「${source.username}」のパスワードで再ログインできます。`;
    if (!window.confirm(confirmMsg)) {
      return false;
    }
    if (!beginBusy()) return false;
    const generation = statusGenRef.current;
    setNotice(null);
    try {
      const res = await api.adminMergeUser(target.id, source.id, {
        entity_generation: entityGeneration,
        expected_target_username: target.username,
        expected_source_username: source.username,
      });
      if (!isCurrent(generation)) return false;
      setNotice({
        text: `「${res.source_username}」のログイン情報を「${res.target_username}」へ引き継ぎました（ユーザー名「${res.target_username}」＋新パスワードで再ログインできます）`,
        kind: 'ok',
      });
      await loadDebugAccounts();
      if (!isCurrent(generation)) return false;
      if (target.is_online || source.is_online) {
        try {
          const me = await api.adminMe();
          if (!isCurrent(generation) || !matchesSession(me)) return false;
          setStatus(me);
        } catch (err) {
          if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return false;
          // ステータス再同期失敗時は通知のみ維持
        }
      }
      return true;
    } catch (err) {
      if (!isCurrent(generation) || clearIfUnauthorized(err, clearAdminSession)) return false;
      setNotice({ text: (err as Error).message, kind: 'err' });
      if (err instanceof ApiError && err.status === 409) {
        await loadDebugAccounts();
      }
      return false;
    } finally {
      endBusy();
    }
  };

  return { handleRenameFaction, handleDeleteFaction, handleDeleteUser, handleMergeUser };
}
