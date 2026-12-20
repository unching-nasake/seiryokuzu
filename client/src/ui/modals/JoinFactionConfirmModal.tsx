import { useEffect, useRef, useState } from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { api, ApiError } from '../../shared/api';
import {
  FactionSummary,
  JOIN_POLICY_APPROVAL,
  JOIN_POLICY_CLOSED,
  PALETTE_HEX,
  SeasonPhase,
  UserProfile,
} from '../../shared/protocol';
import { getJoinRequestCooldownRemainingMinutes } from '../appHelpers';

export interface JoinFactionConfirmModalProps {
  faction: FactionSummary;
  user: UserProfile;
  phase?: SeasonPhase;
  onCancel: () => void;
  onOpenFactionModal: () => void;
  onRefresh: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 勢力未参加プレイヤーが既存勢力マスをクリック/タップしたときの参加確認モーダル */
export function JoinFactionConfirmModal({
  faction,
  user,
  phase,
  onCancel,
  onOpenFactionModal,
  onRefresh,
  onToast,
}: JoinFactionConfirmModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const [busy, setBusy] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const mountedRef = useRef(true);
  const submittingRef = useRef(false);
  const isPhaseLocked = phase !== undefined && phase !== 'active';
  const isApprovalOnly = faction.join_policy === JOIN_POLICY_APPROVAL;
  const isJoinClosed = faction.join_policy === JOIN_POLICY_CLOSED;
  const outgoingIds = user.outgoing_join_request_faction_ids ?? [];
  const hasRequested = outgoingIds.includes(faction.id);
  // 確認画面を開いたまま同じ勢力へ再申請されても、取り下げ先を差し替えない。
  const requestId = hasRequested ? user.outgoing_join_request_ids?.[faction.id] : null;
  const initial = useRef({ userId: user.id, logoutId: user.logout_id, factionId: faction.id, requestId });
  const changed = initial.current.userId !== user.id || initial.current.logoutId !== user.logout_id ||
    initial.current.factionId !== faction.id || initial.current.requestId !== requestId;
  useEffect(() => {
    if (!changed || submittingRef.current) return;
    onCancel();
    onToast('本人または参加申請が変わりました。最新の状態で再確認してください', 'info');
    void onRefresh().catch(() => {});
  }, [changed, onCancel, onToast, onRefresh]);
  const hasOtherPendingRequest = !hasRequested && outgoingIds.length > 0;
  const joinCooldownExpiresAt = user.join_request_cooldowns?.[String(faction.id)];
  const reqCooldownMins = getJoinRequestCooldownRemainingMinutes(
    joinCooldownExpiresAt,
    nowMs
  );
  const onJoinReqCooldown = !hasRequested && reqCooldownMins > 0;
  const needsRequest = isApprovalOnly;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!onJoinReqCooldown) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 15_000);
    return () => window.clearInterval(timer);
  }, [onJoinReqCooldown, joinCooldownExpiresAt]);

  const handleConfirm = async () => {
    if (changed || submittingRef.current || isJoinClosed || isPhaseLocked) return;
    if (needsRequest && !hasRequested && (hasOtherPendingRequest || onJoinReqCooldown)) return;
    submittingRef.current = true;
    setBusy(true);
    try {
      if (needsRequest && hasRequested) {
        await api.cancelJoinRequest(faction.id, user);
        onToast(`「${faction.name}」への参加申請を取り下げました`, 'info');
      } else if (needsRequest) {
        await api.requestJoinFaction(faction.id, user);
        onToast(`「${faction.name}」へ参加申請を送信しました`, 'success');
      } else {
        await api.joinFaction(faction.id, user);
        onToast(`勢力「${faction.name}」に参加しました`, 'success');
      }
      await onRefresh();
      // 別勢力向けに開き直された確認モーダルを誤って閉じないようマウント中のみ閉じる
      if (mountedRef.current) {
        onCancel();
      }
    } catch (err) {
      onToast((err as Error).message, 'error');
      if (err instanceof ApiError && ([401, 404, 409].includes(err.status))) {
        void onRefresh().catch(() => {});
      }
    } finally {
      submittingRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  return (
    <div class="modal-backdrop" onClick={() => { if (!busy) onCancel(); }}>
      <div
        ref={cardRef}
        class="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="join-confirm-modal-title"
        tabIndex={-1}
        style={{ maxWidth: '440px' }}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="join-confirm-modal-title">勢力への参加確認</h2>
          <button class="btn btn-sm btn-exit" onClick={onCancel} disabled={busy}>
            閉じる
          </button>
        </div>
        <div style={{ fontSize: '13px', lineHeight: 1.7, marginBottom: '16px' }}>
          <p style={{ marginBottom: '10px', overflowWrap: 'anywhere', wordBreak: 'break-word' }}>
            選択した領土の勢力{' '}
            <strong>
              <span
                class="color-dot"
                style={{ background: PALETTE_HEX[faction.color_id] }}
              />
              {faction.name}
            </strong>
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
          </p>
          <p style={{ fontSize: '12px', color: 'var(--text-muted)', marginBottom: '10px' }}>
            領土数: {faction.territory_count.toLocaleString()} マス ／ メンバー:{' '}
            {faction.member_count} 人
          </p>
          <p>
            {isPhaseLocked
              ? phase === 'preparation'
                ? '現在は準備フェーズのため、勢力への参加・参加申請はできません。'
                : '現在は凍結フェーズのため、勢力への参加・参加申請はできません。'
              : isJoinClosed
                ? 'この勢力は参加禁止に設定されているため、参加および参加申請を受け付けていません。'
                : needsRequest
                  ? hasRequested
                    ? 'この勢力にはすでに参加申請を送信済みです。承認を待つか、申請を取り下げることができます。'
                    : hasOtherPendingRequest
                      ? '現在ほかの勢力へ参加申請中のため、同時に新たな参加申請は送れません（先に既存の申請を取り下げてください）。'
                      : onJoinReqCooldown
                        ? `この勢力へ参加申請を送った直後のため、あと ${reqCooldownMins} 分は再申請できません。`
                        : 'この勢力は参加許可制です。参加申請を送信しますか？'
                  : 'この勢力に参加しますか？'}
          </p>
        </div>
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            gap: '8px',
            flexWrap: 'wrap',
          }}
        >
          <button
            type="button"
            class="btn btn-sm"
            disabled={busy}
            onClick={onOpenFactionModal}
          >
            勢力一覧を開く
          </button>
          <div style={{ display: 'flex', gap: '8px' }}>
            {isJoinClosed ? (
              <button type="button" class="btn btn-exit" onClick={onCancel} disabled={busy}>
                閉じる
              </button>
            ) : (
              <>
                <button type="button" class="btn" onClick={onCancel} disabled={busy}>
                  キャンセル
                </button>
                <button
                  type="button"
                  class={`btn ${needsRequest && hasRequested ? 'btn-danger' : 'btn-primary'}`}
                  disabled={
                    busy || changed ||
                    isPhaseLocked ||
                    (needsRequest &&
                      !hasRequested &&
                      (hasOtherPendingRequest || onJoinReqCooldown))
                  }
                  onClick={() => void handleConfirm()}
                >
                  {busy
                    ? '処理中...'
                    : needsRequest
                      ? hasRequested
                        ? '申請を取り下げる'
                        : onJoinReqCooldown
                          ? `再申請まで残${reqCooldownMins}分`
                          : '参加申請を送る'
                      : 'この勢力に参加する'}
                </button>
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
