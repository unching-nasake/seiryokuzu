import { useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../../../shared/api';
import {
  FactionDetail,
  getJoinPolicyLabel,
  JOIN_POLICY_APPROVAL,
  JOIN_POLICY_CLOSED,
  JOIN_POLICY_OPEN,
} from '../../../shared/protocol';
import { getCharCounterClass } from '../../appHelpers';

export interface FactionSettingsUpdate {
  allow_auto_paint?: boolean;
  allow_member_declare_war?: boolean;
  allow_member_recolor?: boolean;
  join_policy?: number;
  color_id?: number;
}

export interface FactionPolicyTabProps {
  detail: FactionDetail;
  myFactionId: number;
  isLeader: boolean;
  canEditPerms: boolean;
  maxNameLen: number;
  isPhaseLocked: boolean;
  busy: boolean;
  busyRef: { current: boolean };
  mountedRef: { current: boolean };
  setBusy: (busy: boolean) => void;
  onDetailNameUpdated: (factionId: number, name: string) => void;
  onReloadDetail: (fid: number, silent?: boolean) => Promise<void>;
  onRefresh: () => Promise<void>;
  onUpdateFactionSettings: (settings: FactionSettingsUpdate) => Promise<boolean>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 勢力モーダル内の「方針・設定」タブ */
export function FactionPolicyTab({
  detail,
  myFactionId,
  isLeader,
  canEditPerms,
  maxNameLen,
  isPhaseLocked,
  busy,
  busyRef,
  mountedRef,
  setBusy,
  onDetailNameUpdated,
  onReloadDetail,
  onRefresh,
  onUpdateFactionSettings,
  onToast,
}: FactionPolicyTabProps) {
  const [renameInput, setRenameInput] = useState(detail.name);
  const syncedRenameSourceRef = useRef<{ id: number; name: string } | null>({
    id: detail.id,
    name: detail.name,
  });

  useEffect(() => {
    const prev = syncedRenameSourceRef.current;
    // 詳細再取得のたびに編集中の入力値が上書きされないよう、ID または確定勢力名が変化したときだけ同期する
    if (!prev || prev.id !== detail.id || prev.name !== detail.name) {
      syncedRenameSourceRef.current = { id: detail.id, name: detail.name };
      setRenameInput(detail.name);
    }
  }, [detail]);

  const handleRenameFaction = async (e: Event) => {
    e.preventDefault();
    if (busyRef.current || isPhaseLocked || !myFactionId || !isLeader) return;
    const trimmed = renameInput.trim();
    if (!trimmed || trimmed === detail.name) return;
    busyRef.current = true;
    setBusy(true);
    try {
      try {
        const res = await api.renameFaction(myFactionId, trimmed);
        if (mountedRef.current) {
          setRenameInput(res.name);
          syncedRenameSourceRef.current = { id: detail.id, name: res.name };
          onDetailNameUpdated(detail.id, res.name);
        }
        onToast(
          res.changed ? `勢力名を「${res.name}」に変更しました` : '勢力名はすでに同じ名前です',
          res.changed ? 'success' : 'info'
        );
      } catch (err) {
        onToast((err as Error).message, 'error');
        return;
      }
      try {
        if (mountedRef.current) await onReloadDetail(myFactionId, true);
        await onRefresh();
      } catch {
        // 操作成功後の再取得失敗は操作失敗として扱わない
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const renameLen = Array.from(renameInput.trim()).length;

  return (
    <>
      {isLeader && (
        <>
          <div class="form-field-label-row" style={{ marginBottom: '6px' }}>
            <div class="section-title" style={{ marginBottom: 0 }}>
              勢力名変更（1〜{maxNameLen}文字）
            </div>
            <span class={getCharCounterClass(renameLen, maxNameLen)} aria-live="polite">
              {renameLen} / {maxNameLen}
            </span>
          </div>
          <form
            onSubmit={handleRenameFaction}
            style={{
              display: 'flex',
              flexWrap: 'wrap',
              gap: '8px',
              alignItems: 'center',
              padding: '8px 12px',
              borderRadius: '10px',
              background: 'rgba(15,23,42,0.55)',
              border: '1px solid var(--border-glass)',
              marginBottom: '6px',
            }}
          >
            <input
              class="input"
              aria-label="新しい勢力名"
              style={{ flex: '1 1 180px', minWidth: '140px', padding: '4px 8px', fontSize: '12.5px' }}
              maxLength={maxNameLen}
              disabled={busy || isPhaseLocked}
              placeholder="新しい勢力名"
              value={renameInput}
              onInput={(e) => setRenameInput((e.target as HTMLInputElement).value)}
            />
            <button
              type="submit"
              class="btn btn-primary btn-sm"
              disabled={
                busy ||
                isPhaseLocked ||
                !renameInput.trim() ||
                renameInput.trim() === detail.name
              }
            >
              変更
            </button>
          </form>
          <div class="field-hint" style={{ marginBottom: '10px' }}>
            1〜{maxNameLen}文字・他勢力と重複不可（変更は60秒に1回まで／行動ログに記録されます）
          </div>
        </>
      )}
      {/* 勢力方針設定 */}
      {canEditPerms ? (
        <>
          <div class="section-title">勢力方針設定（勢力主・副主のみ）</div>
          <div
            style={{
              display: 'flex',
              flexWrap: 'wrap',
              gap: '10px',
              alignItems: 'center',
              padding: '8px 12px',
              borderRadius: '10px',
              background: 'rgba(15,23,42,0.55)',
              border: '1px solid var(--border-glass)',
              marginBottom: '6px',
              fontSize: '12px',
            }}
          >
            <label style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: 'pointer' }}>
              <input
                type="checkbox"
                checked={detail.allow_auto_paint}
                disabled={busy || isPhaseLocked}
                onChange={(e) =>
                  void onUpdateFactionSettings({
                    allow_auto_paint: (e.target as HTMLInputElement).checked,
                  })
                }
              />
              <span>勢力全体で自動塗りを許可</span>
            </label>
            <label style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: 'pointer' }}>
              <input
                type="checkbox"
                checked={detail.allow_member_declare_war ?? false}
                disabled={busy || isPhaseLocked}
                onChange={(e) =>
                  void onUpdateFactionSettings({
                    allow_member_declare_war: (e.target as HTMLInputElement).checked,
                  })
                }
              />
              <span>メンバーに開戦（宣戦布告）を許可</span>
            </label>
            <label style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: 'pointer' }}>
              <input
                type="checkbox"
                checked={detail.allow_member_recolor ?? false}
                disabled={busy || isPhaseLocked}
                onChange={(e) =>
                  void onUpdateFactionSettings({
                    allow_member_recolor: (e.target as HTMLInputElement).checked,
                  })
                }
              />
              <span>メンバーにマス色変更を許可</span>
            </label>
            <label style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
              <span>参加方式:</span>
              <select
                class="input"
                aria-label="参加方式"
                style={{ width: 'auto', padding: '3px 8px', fontSize: '12px' }}
                value={String(detail.join_policy ?? JOIN_POLICY_OPEN)}
                disabled={busy || isPhaseLocked}
                onChange={(e) => {
                  const selectEl = e.currentTarget as HTMLSelectElement;
                  const nextPolicy = Number(selectEl.value);
                  const curPolicy = detail.join_policy ?? JOIN_POLICY_OPEN;
                  if (nextPolicy === curPolicy) return;
                  // クールダウン等で失敗した場合にDOMの表示値がずれないよう、変更要求の成否後に状態と同期させる
                  void onUpdateFactionSettings({
                    join_policy: nextPolicy,
                  }).then((ok) => {
                    if (!ok && mountedRef.current) {
                      selectEl.value = String(curPolicy);
                    }
                  });
                }}
              >
                <option value={String(JOIN_POLICY_OPEN)}>自由参加</option>
                <option value={String(JOIN_POLICY_APPROVAL)}>参加許可制</option>
                <option value={String(JOIN_POLICY_CLOSED)}>参加禁止</option>
              </select>
            </label>
          </div>
          <div class="field-hint" style={{ marginBottom: '10px' }}>
            ※ 停戦・メンバー管理・領土割譲は勢力主・副主のみ可能です。また勢力主・副主は上記に関わらず常に開戦・色変更が可能です（自動塗りのみ勢力全体設定に従います）。
          </div>
        </>
      ) : (
        <>
          <div class="section-title">現在の勢力方針</div>
          <div
            style={{
              display: 'flex',
              flexWrap: 'wrap',
              gap: '12px',
              padding: '8px 12px',
              borderRadius: '10px',
              background: 'rgba(15,23,42,0.55)',
              border: '1px solid var(--border-glass)',
              marginBottom: '10px',
              fontSize: '12px',
              color: 'var(--text-muted)',
            }}
          >
            <span>
              自動塗り:{' '}
              <strong style={{ color: 'var(--text-main)' }}>
                {detail.allow_auto_paint ? '許可' : '禁止'}
              </strong>
            </span>
            <span>
              メンバーの開戦:{' '}
              <strong style={{ color: 'var(--text-main)' }}>
                {(detail.allow_member_declare_war ?? false) ? '許可' : '主・副主のみ'}
              </strong>
            </span>
            <span>
              メンバーのマス色変更:{' '}
              <strong style={{ color: 'var(--text-main)' }}>
                {(detail.allow_member_recolor ?? false) ? '許可' : '主・副主のみ'}
              </strong>
            </span>
            <span>
              参加方式:{' '}
              <strong style={{ color: 'var(--text-main)' }}>
                {getJoinPolicyLabel(detail.join_policy)}
              </strong>
            </span>
          </div>
        </>
      )}
    </>
  );
}
