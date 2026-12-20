import { useEffect, useState } from 'preact/hooks';
import { api, ApiError, isActorChangedError } from '../../../shared/api';
import { formatAp } from '../../../shared/apFormat';
import {
  FactionSummary,
  JOIN_POLICY_APPROVAL,
  JOIN_POLICY_CLOSED,
  PALETTE_HEX,
  pickDistinctColorId,
  UserProfile,
} from '../../../shared/protocol';
import {
  getCharCounterClass,
  getJoinRequestCooldownRemainingMinutes,
} from '../../appHelpers';
import { ColorPaletteGrid } from '../../ColorPaletteGrid';

export interface FactionCreateJoinViewProps {
  user: UserProfile;
  factions: FactionSummary[];
  isPreparation: boolean;
  isPhaseLocked: boolean;
  maxNameLen: number;
  initialCoreQuota: number;
  factionProtectionTicks: number;
  spawnCell: { x: number; y: number } | null;
  claimCost: number;
  initialDraft?: { name: string; colorId: number } | null;
  busy: boolean;
  busyRef: { current: boolean };
  mountedRef: { current: boolean };
  setBusy: (busy: boolean) => void;
  onStartPickSpawnCell: (draft: { name: string; colorId: number }) => void;
  timelapseMode?: boolean;
  onCaptureFactionCreateSelection?: () => {
    epoch: number;
    selectedCell: { x: number; y: number } | null;
  };
  onFactionCreated?: (snapshot?: {
    epoch: number;
    selectedCell: { x: number; y: number } | null;
  }) => void;
  onRefresh: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 無所属ユーザー向け：新勢力設立フォームと既存勢力への参加・申請一覧 */
export function FactionCreateJoinView({
  user,
  factions,
  isPreparation,
  isPhaseLocked,
  maxNameLen,
  initialCoreQuota,
  factionProtectionTicks,
  spawnCell,
  claimCost,
  initialDraft,
  busy,
  busyRef,
  mountedRef,
  setBusy,
  onStartPickSpawnCell,
  timelapseMode = false,
  onCaptureFactionCreateSelection,
  onFactionCreated,
  onRefresh,
  onToast,
}: FactionCreateJoinViewProps) {
  const [name, setName] = useState(initialDraft?.name ?? '');
  const [nowMs, setNowMs] = useState(() => Date.now());
  const hasActiveJoinReqCooldown = Object.values(user.join_request_cooldowns ?? {}).some(
    (exp) => getJoinRequestCooldownRemainingMinutes(exp, nowMs) > 0
  );
  useEffect(() => {
    if (!hasActiveJoinReqCooldown) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 15_000);
    return () => window.clearInterval(timer);
  }, [hasActiveJoinReqCooldown, user.join_request_cooldowns]);
  const usedColors = new Set(factions.map((f) => f.color_id));
  const firstFreeColor = pickDistinctColorId(usedColors);
  const initialColor =
    initialDraft && !usedColors.has(initialDraft.colorId) ? initialDraft.colorId : firstFreeColor;
  const [colorId, setColorId] = useState<number>(initialColor);

  const createCooldownTicks = Math.max(0, user.faction_create_cooldown_ticks ?? 0);
  const cannotCreateFaction = isPhaseLocked || createCooldownTicks > 0;
  const canAffordCreate = user.ap >= claimCost;
  const nameLen = Array.from(name.trim()).length;

  // 選択中の設立カラーが他勢力に使用された場合、自動で次の空き色を選択する
  useEffect(() => {
    if (!factions.some((f) => f.color_id === colorId)) return;
    const used = new Set(factions.map((f) => f.color_id));
    const nextFree = pickDistinctColorId(used);
    if (nextFree !== colorId) {
      setColorId(nextFree);
    }
  }, [factions, colorId]);

  const handleCreate = async (e: Event) => {
    e.preventDefault();
    if (busyRef.current || cannotCreateFaction) return;
    if (!name.trim() || usedColors.has(colorId) || !spawnCell) return;
    if (user.ap < claimCost) {
      onToast(`勢力設立には ${formatAp(claimCost)} AP が必要です`, 'error');
      return;
    }
    const createdSelectionSnapshot = onCaptureFactionCreateSelection?.();
    busyRef.current = true;
    setBusy(true);
    try {
      await api.createFaction(
        name.trim(),
        colorId,
        spawnCell.x,
        spawnCell.y,
        {
          logout_id: user.logout_id,
          faction_id: user.faction_id,
        },
        claimCost
      );
      onToast(
        `(${spawnCell.x}, ${spawnCell.y}) に勢力「${name.trim()}」を設立しました`,
        'success'
      );
      if (mountedRef.current) setName('');
      onFactionCreated?.(createdSelectionSnapshot);
      await onRefresh();
    } catch (err) {
      onToast((err as Error).message, 'error');
      if ((err instanceof ApiError && err.status === 409) || !user.logout_id) {
        await onRefresh().catch(() => {});
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const handleJoin = async (fid: number) => {
    if (busyRef.current || isPhaseLocked) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await api.joinFaction(fid, user);
      onToast('勢力に参加しました', 'success');
      await onRefresh();
    } catch (err) {
      onToast((err as Error).message, 'error');
      if (isActorChangedError(err)) void onRefresh().catch(() => {});
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const handleRequestJoin = async (factionId: number) => {
    if (busyRef.current || isPhaseLocked) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await api.requestJoinFaction(factionId, user);
      onToast('参加申請を送信しました', 'success');
      await onRefresh();
    } catch (err) {
      onToast((err as Error).message, 'error');
      if (isActorChangedError(err)) void onRefresh().catch(() => {});
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const handleCancelJoinRequest = async (factionId: number) => {
    if (busyRef.current || isPhaseLocked) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await api.cancelJoinRequest(factionId, user);
      onToast('参加申請を取り下げました', 'info');
      await onRefresh();
    } catch (err) {
      onToast((err as Error).message, 'error');
      if (err instanceof ApiError && ([401, 404, 409].includes(err.status))) {
        void onRefresh().catch(() => {});
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  return (
    <div>
      <div class="section-title">新しい勢力を設立</div>
      {isPreparation && (
        <div
          style={{
            padding: '8px 12px',
            marginBottom: '10px',
            borderRadius: '8px',
            background: 'rgba(245,158,11,0.14)',
            border: '1px solid rgba(245,158,11,0.35)',
            color: '#fcd34d',
            fontSize: '12px',
          }}
        >
          準備フェーズ中は新しい勢力を設立できません（開催開始後に設立できます）。
        </div>
      )}
      {!isPhaseLocked && createCooldownTicks > 0 && (
        <div
          style={{
            padding: '8px 12px',
            marginBottom: '10px',
            borderRadius: '8px',
            background: 'rgba(245,158,11,0.14)',
            border: '1px solid rgba(245,158,11,0.35)',
            color: '#fcd34d',
            fontSize: '12px',
          }}
        >
          勢力設立のインターバル中のため、あと <strong>{createCooldownTicks} Tick</strong> お待ちください。
        </div>
      )}
      <form onSubmit={handleCreate}>
        <div class="form-field">
          <div class="form-field-label-row">
            <label htmlFor="create-faction-name">勢力名（1〜{maxNameLen}文字）</label>
            <span class={getCharCounterClass(nameLen, maxNameLen)} aria-live="polite">
              {nameLen} / {maxNameLen}
            </span>
          </div>
          <input
            id="create-faction-name"
            class="input"
            maxLength={maxNameLen}
            disabled={busy || cannotCreateFaction}
            placeholder="例: 枯山水共和国"
            value={name}
            onInput={(e) => setName((e.target as HTMLInputElement).value)}
          />
        </div>
        <div class="form-field">
          <label>
            勢力カラー選択（256色パレット / 重複不可）:{' '}
            <span
              class="color-dot"
              style={{ background: PALETTE_HEX[colorId] }}
            />
            ID #{colorId}
          </label>
          <ColorPaletteGrid
            compact
            selectedColorId={colorId}
            usedColors={usedColors}
            usedLabel="他勢力が使用中"
            disabled={busy || cannotCreateFaction}
            onSelect={setColorId}
          />
        </div>
        <div class="form-field">
          <label>設立地点（空き地・最初の1マス目）</label>
          {spawnCell ? (
            <div
              style={{
                display: 'flex',
                flexWrap: 'wrap',
                justifyContent: 'space-between',
                alignItems: 'center',
                gap: '8px',
                padding: '8px 10px',
                borderRadius: '8px',
                background: 'rgba(16, 185, 129, 0.12)',
                border: '1px solid rgba(16, 185, 129, 0.35)',
                fontSize: '12px',
              }}
            >
              <div style={{ display: 'flex', flexDirection: 'column', gap: '2px' }}>
                <span>
                  選択済み空き地: <strong>({spawnCell.x}, {spawnCell.y})</strong>
                </span>
                <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
                  設立時に最初の1マス目が塗られます（消費 {formatAp(claimCost)} AP
                  {initialCoreQuota > 0 ? '・初期中核 1 マス消費' : ''}
                  {factionProtectionTicks > 0 ? `・設立後 ${factionProtectionTicks} Tick 保護` : ''}）
                </span>
                {!canAffordCreate && (
                  <span style={{ fontSize: '11px', color: '#fca5a5' }}>
                    AP が不足しています（必要: {formatAp(claimCost)} AP / 保有: {formatAp(user.ap)} AP）
                  </span>
                )}
              </div>
              <button
                type="button"
                class="btn btn-sm"
                disabled={busy || cannotCreateFaction || timelapseMode}
                title={timelapseMode ? 'タイムラプス再生中はマップから地点を選択できません' : undefined}
                onClick={() => onStartPickSpawnCell({ name, colorId })}
              >
                マップで選び直す
              </button>
            </div>
          ) : (
            <div
              style={{
                display: 'flex',
                flexWrap: 'wrap',
                justifyContent: 'space-between',
                alignItems: 'center',
                gap: '8px',
                padding: '8px 10px',
                borderRadius: '8px',
                background: 'rgba(245, 158, 11, 0.12)',
                border: '1px solid rgba(245, 158, 11, 0.35)',
                fontSize: '12px',
              }}
            >
              <span style={{ color: '#fcd34d' }}>
                {timelapseMode
                  ? 'タイムラプス再生中はマップから設立地点を選択できません（再生を終了してから選択してください）。'
                  : '勢力を設立するには、マップ上の空き地（陸地）を選択してください。'}
              </span>
              <button
                type="button"
                class="btn btn-sm btn-primary"
                disabled={busy || cannotCreateFaction || timelapseMode}
                title={timelapseMode ? 'タイムラプス再生中はマップから地点を選択できません' : undefined}
                onClick={() => onStartPickSpawnCell({ name, colorId })}
              >
                マップから空き地を選択
              </button>
            </div>
          )}
        </div>
        <button
          class="btn btn-primary"
          type="submit"
          disabled={
            busy ||
            cannotCreateFaction ||
            !name.trim() ||
            usedColors.has(colorId) ||
            !spawnCell ||
            !canAffordCreate
          }
        >
          {createCooldownTicks > 0
            ? `設立インターバル中 (残${createCooldownTicks} Tick)`
            : `勢力を設立する (${formatAp(claimCost)} AP)`}
        </button>
      </form>

      <div class="section-title">既存勢力に参加</div>
      {(user.outgoing_join_request_faction_ids?.length ?? 0) > 0 && (
        <div class="field-hint" style={{ marginBottom: '8px' }}>
          現在 1 勢力へ参加申請中です。別の参加許可制勢力へ申請するには先に申請を取り下げてください（取り下げ後も同一勢力への再申請インターバルは維持されます）。
        </div>
      )}
      <div class="table-scroll">
        <table class="list-table">
          <thead>
            <tr>
              <th>勢力</th>
              <th>領土</th>
              <th>人数</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {factions.map((f) => {
              const isApprovalOnly = f.join_policy === JOIN_POLICY_APPROVAL;
              const isJoinClosed = f.join_policy === JOIN_POLICY_CLOSED;
              const outgoingIds = user.outgoing_join_request_faction_ids ?? [];
              const hasRequested = outgoingIds.includes(f.id);
              const hasOtherPendingRequest = !hasRequested && outgoingIds.length > 0;
              const reqCooldownMins = getJoinRequestCooldownRemainingMinutes(
                user.join_request_cooldowns?.[String(f.id)],
                nowMs
              );
              const onJoinReqCooldown = !hasRequested && reqCooldownMins > 0;
              return (
                <tr key={f.id}>
                  <td>
                    <span
                      class="color-dot"
                      style={{ background: PALETTE_HEX[f.color_id] }}
                    />
                    {f.name}
                    {isApprovalOnly && (
                      <span class="mini-badge badge-enclave" style={{ marginLeft: '6px' }}>
                        参加許可制
                      </span>
                    )}
                    {isJoinClosed && (
                      <span class="mini-badge badge-war" style={{ marginLeft: '6px' }}>
                        参加禁止
                      </span>
                    )}
                  </td>
                  <td>{f.territory_count}</td>
                  <td>{f.member_count}</td>
                  <td>
                    {isJoinClosed ? (
                      <button type="button" class="btn btn-sm" disabled>
                        参加不可
                      </button>
                    ) : isApprovalOnly ? (
                      hasRequested ? (
                        <button
                          type="button"
                          key={JSON.stringify([user.id, user.logout_id, user.outgoing_join_request_ids?.[f.id]])}
                          class="btn btn-sm btn-danger"
                          disabled={busy || isPhaseLocked}
                          onClick={() => void handleCancelJoinRequest(f.id)}
                        >
                          申請取り下げ
                        </button>
                      ) : (
                        <button
                          type="button"
                          class="btn btn-sm"
                          disabled={
                            busy ||
                            isPhaseLocked ||
                            hasOtherPendingRequest ||
                            onJoinReqCooldown
                          }
                          title={
                            hasOtherPendingRequest
                              ? '同時に参加申請できるのは1勢力までです。先に既存の申請を取り下げてください'
                              : onJoinReqCooldown
                                ? `この勢力へ参加申請を送った直後のため、あと${reqCooldownMins}分は再申請できません`
                                : ''
                          }
                          onClick={() => void handleRequestJoin(f.id)}
                        >
                          {hasOtherPendingRequest
                            ? '他勢力へ申請中'
                            : onJoinReqCooldown
                              ? `再申請不可 (残${reqCooldownMins}分)`
                              : '参加申請'}
                        </button>
                      )
                    ) : (
                      <button
                        class="btn btn-sm"
                        disabled={busy || isPhaseLocked}
                        onClick={() => handleJoin(f.id)}
                      >
                        参加
                      </button>
                    )}
                  </td>
                </tr>
              );
            })}
            {factions.length === 0 && (
              <tr>
                <td colSpan={4} style={{ color: 'var(--text-muted)' }}>
                  まだ勢力が存在しません。最初の勢力を設立しましょう！
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
