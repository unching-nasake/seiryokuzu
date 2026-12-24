import { useEffect, useMemo, useState } from 'preact/hooks';
import { api, ApiError, isActorChangedError, isResolvedJoinRequestError } from '../../../shared/api';
import { FactionDetail, UserProfile } from '../../../shared/protocol';

const MEMBER_PAGE_SIZE = 100;

export interface FactionMembersTabProps {
  user: UserProfile;
  detail: FactionDetail;
  myFactionId: number;
  isLeader: boolean;
  canEditPerms: boolean;
  isPhaseLocked: boolean;
  busy: boolean;
  busyRef: { current: boolean };
  mountedRef: { current: boolean };
  setBusy: (busy: boolean) => void;
  onReloadDetail: (fid: number, silent?: boolean) => Promise<void>;
  onRefresh: () => Promise<void>;
  onJoinRequestResolved?: (applicantUserId: number, requestId: number) => void;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 勢力モーダル内の「メンバー・役職」タブ */
export function FactionMembersTab({
  user,
  detail,
  myFactionId,
  isLeader,
  canEditPerms,
  isPhaseLocked,
  busy,
  busyRef,
  mountedRef,
  setBusy,
  onReloadDetail,
  onRefresh,
  onJoinRequestResolved,
  onToast,
}: FactionMembersTabProps) {
  const [confirmTransferTarget, setConfirmTransferTarget] = useState<{
    joinedGen: number;
    userId: number;
    username: string;
  } | null>(null);
  const [confirmRejectReq, setConfirmRejectReq] = useState<{
    id: number;
    userId: number;
    username: string;
  } | null>(null);
  const [memberSearch, setMemberSearch] = useState('');
  const [visibleCount, setVisibleCount] = useState(MEMBER_PAGE_SIZE);

  useEffect(() => {
    setConfirmTransferTarget(null);
    setConfirmRejectReq(null);
    setMemberSearch('');
    setVisibleCount(MEMBER_PAGE_SIZE);
  }, [myFactionId, user.id, user.logout_id]);

  const filteredMembers = useMemo(() => {
    const q = memberSearch.trim().toLowerCase();
    if (!q) return detail.members;
    return detail.members.filter((m) => m.username.toLowerCase().includes(q));
  }, [detail.members, memberSearch]);

  const visibleMembers = useMemo(
    () => filteredMembers.slice(0, visibleCount),
    [filteredMembers, visibleCount]
  );
  const hasMoreMembers = filteredMembers.length > visibleCount;

  useEffect(() => {
    if (!confirmRejectReq) return;
    const stillExists = (user.incoming_join_requests ?? []).some(
      (r) => r.id === confirmRejectReq.id
    );
    if (!stillExists) {
      setConfirmRejectReq(null);
    }
  }, [user.incoming_join_requests, confirmRejectReq]);

  const handleAcceptJoinRequest = async (reqId: number) => {
    if (busyRef.current || isPhaseLocked || !myFactionId) return;
    const target = user.incoming_join_requests?.find((r) => r.id === reqId);
    busyRef.current = true;
    setBusy(true);
    try {
      try {
        await api.acceptJoinRequest(myFactionId, reqId, user);
        if (target) {
          onJoinRequestResolved?.(target.user_id, reqId);
        }
        onToast('参加申請を承認しました', 'success');
      } catch (err) {
        onToast((err as Error).message, 'error');
        if (isActorChangedError(err)) void onRefresh().catch(() => {});
        if (isResolvedJoinRequestError(err)) {
          if (target) {
            onJoinRequestResolved?.(target.user_id, reqId);
          }
          try {
            if (mountedRef.current) await onReloadDetail(myFactionId, true);
            await onRefresh();
          } catch {
            // 再取得失敗は無視
          }
        }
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

  const handleRejectJoinRequest = async (reqId: number) => {
    if (busyRef.current || isPhaseLocked || !myFactionId) return;
    const target = user.incoming_join_requests?.find((r) => r.id === reqId);
    busyRef.current = true;
    setBusy(true);
    try {
      try {
        await api.rejectJoinRequest(myFactionId, reqId, user);
        if (target) {
          onJoinRequestResolved?.(target.user_id, reqId);
        }
        onToast('参加申請を拒否しました', 'info');
      } catch (err) {
        onToast((err as Error).message, 'error');
        if (isActorChangedError(err)) void onRefresh().catch(() => {});
        if (isResolvedJoinRequestError(err)) {
          if (target) {
            onJoinRequestResolved?.(target.user_id, reqId);
          }
          try {
            if (mountedRef.current) await onReloadDetail(myFactionId, true);
            await onRefresh();
          } catch {
            // 再取得失敗は無視
          }
        }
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

  const handleTransferLeader = async (targetUid: number, targetUsername: string, joinedGen: number) => {
    if (busyRef.current || isPhaseLocked || !myFactionId) return;
    busyRef.current = true;
    setBusy(true);
    try {
      try {
        await api.transferLeader(myFactionId, targetUid, user, joinedGen);
        if (mountedRef.current) {
          setConfirmTransferTarget(null);
        }
        onToast(`${targetUsername} へ勢力主を移譲しました`, 'info');
      } catch (err) {
        onToast((err as Error).message, 'error');
        if (isActorChangedError(err)) void onRefresh().catch(() => {});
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

  const handleKick = async (targetUid: number) => {
    if (busyRef.current || isPhaseLocked || detail.id !== myFactionId) return;
    const target = detail.members.find((m) => m.user_id === targetUid);
    if (!target || !window.confirm(`「${target.username}」を勢力「${detail.name}」から追放しますか？\nこのメンバーの塗り記録と自動塗り対象は削除され、再加入しても戻りません。`)) return;
    busyRef.current = true;
    setBusy(true);
    try {
      try {
        await api.kickMember(
          myFactionId,
          targetUid,
          user,
          target.username,
          detail.name,
          target.joined_gen
        );
        onToast('メンバーを追放しました', 'info');
      } catch (err) {
        if (err instanceof ApiError && [401, 404, 409].includes(err.status)) {
          if (mountedRef.current) await onReloadDetail(myFactionId, true).catch(() => {});
          await onRefresh().catch(() => {});
        }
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

  const toggleViceLeader = async (targetUid: number, nextIsVice: boolean, joinedGen: number) => {
    if (busyRef.current || isPhaseLocked || !myFactionId) return;
    busyRef.current = true;
    setBusy(true);
    try {
      try {
        await api.updatePermissions(myFactionId, targetUid, { is_vice_leader: nextIsVice }, user, joinedGen);
        onToast(nextIsVice ? '副主に任命しました' : '副主を解任しました', 'success');
      } catch (err) {
        onToast((err as Error).message, 'error');
        if (isActorChangedError(err)) void onRefresh().catch(() => {});
        return;
      }
      try {
        if (mountedRef.current) await onReloadDetail(myFactionId, true);
      } catch {
        // 操作成功後の再取得失敗は操作失敗として扱わない
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  return (
    <>
      {user.permissions.can_manage_members &&
        (user.incoming_join_requests?.length ?? 0) > 0 && (
          <div class="notif-inline-box">
            <div class="section-title" style={{ marginTop: 0 }}>
              参加申請 ({user.incoming_join_requests.length})
            </div>
            <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
              {user.incoming_join_requests.map((req) => (
                <div key={req.id} class="notif-inline-row">
                  <span>
                    <strong>{req.username}</strong> からの参加申請
                  </span>
                  <div style={{ display: 'flex', gap: '6px' }}>
                    <button
                      type="button"
                      class="btn btn-sm btn-primary"
                      disabled={busy || isPhaseLocked}
                      onClick={() => void handleAcceptJoinRequest(req.id)}
                    >
                      承認
                    </button>
                    <button
                      type="button"
                      class="btn btn-sm"
                      disabled={busy || isPhaseLocked}
                      onClick={() =>
                        setConfirmRejectReq({
                          id: req.id,
                          userId: req.user_id,
                          username: req.username,
                        })
                      }
                    >
                      拒否
                    </button>
                  </div>
                </div>
              ))}
            </div>
            {confirmRejectReq && (
              <div
                class="notif-inline-box"
                style={{
                  marginTop: '8px',
                  borderColor: 'rgba(239, 68, 68, 0.45)',
                  background: 'rgba(127, 29, 29, 0.22)',
                }}
              >
                <div style={{ fontWeight: 700, fontSize: '13px', color: '#fecaca', marginBottom: '4px' }}>
                  「{confirmRejectReq.username}」からの参加申請を拒否しますか？
                </div>
                <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                  <button
                    type="button"
                    class="btn btn-danger btn-sm"
                    disabled={busy || isPhaseLocked}
                    onClick={() => {
                      const targetId = confirmRejectReq.id;
                      setConfirmRejectReq(null);
                      void handleRejectJoinRequest(targetId);
                    }}
                  >
                    拒否を実行する
                  </button>
                  <button
                    type="button"
                    class="btn btn-sm"
                    disabled={busy}
                    onClick={() => setConfirmRejectReq(null)}
                  >
                    キャンセル
                  </button>
                </div>
              </div>
            )}
          </div>
        )}
      <div class="section-title">
        メンバー一覧と役職管理（{detail.members.length.toLocaleString()}人）
      </div>
      {(detail.members.length > 20 || memberSearch.length > 0) && (
        <div style={{ display: 'flex', gap: '6px', alignItems: 'center', marginBottom: '8px' }}>
          <input
            type="search"
            class="input"
            style={{ flex: 1, minWidth: 0 }}
            value={memberSearch}
            placeholder="メンバー名で絞り込み..."
            onInput={(e) => {
              setMemberSearch((e.target as HTMLInputElement).value);
              setVisibleCount(MEMBER_PAGE_SIZE);
            }}
          />
          {memberSearch && (
            <>
              <span style={{ fontSize: '12px', color: 'var(--text-muted)', whiteSpace: 'nowrap' }}>
                {filteredMembers.length}件
              </span>
              <button
                type="button"
                class="btn btn-sm"
                onClick={() => {
                  setMemberSearch('');
                  setVisibleCount(MEMBER_PAGE_SIZE);
                }}
              >
                解除
              </button>
            </>
          )}
        </div>
      )}
      {isLeader && confirmTransferTarget && (
        <div
          class="notif-inline-box"
          style={{
            marginBottom: '8px',
            borderColor: 'rgba(234, 179, 8, 0.45)',
            background: 'rgba(113, 63, 18, 0.22)',
          }}
        >
          <div style={{ fontWeight: 700, fontSize: '12.5px', color: '#fef08a', marginBottom: '4px' }}>
            「{confirmTransferTarget.username}」へ勢力主を移譲しますか？
          </div>
          <div style={{ fontSize: '12px', color: 'var(--text-main)', marginBottom: '6px' }}>
            移譲するとあなたは一般メンバーになり、勢力からの脱退も可能になります。
          </div>
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
            <button
              type="button"
              class="btn btn-gold btn-sm"
              disabled={busy || isPhaseLocked}
              onClick={() =>
                void handleTransferLeader(
                  confirmTransferTarget.userId,
                  confirmTransferTarget.username,
                  confirmTransferTarget.joinedGen
                )
              }
            >
              移譲を実行する
            </button>
            <button
              type="button"
              class="btn btn-sm"
              disabled={busy}
              onClick={() => setConfirmTransferTarget(null)}
            >
              キャンセル
            </button>
          </div>
        </div>
      )}
      <div class="table-scroll">
        <table class="list-table">
          <thead>
            <tr>
              <th>ユーザー</th>
              <th>副主</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            {visibleMembers.map((m) => {
              const canKickTarget =
                !m.is_leader &&
                m.user_id !== user.id &&
                canEditPerms &&
                (!m.is_vice_leader || isLeader);
              return (
                <tr key={m.user_id}>
                  <td>
                    {m.username}{' '}
                    {m.is_leader && (
                      <span class="mini-badge badge-core">勢力主</span>
                    )}
                    {!m.is_leader && m.is_vice_leader && (
                      <span class="mini-badge badge-art">副主</span>
                    )}
                  </td>
                  <td>
                    <input
                      type="checkbox"
                      checked={m.is_leader || m.is_vice_leader}
                      disabled={busy || isPhaseLocked || m.is_leader || !isLeader}
                      title={isLeader ? '' : '副主の任命・解任は勢力主のみ可能です'}
                      onChange={() => void toggleViceLeader(m.user_id, !m.is_vice_leader, m.joined_gen)}
                    />
                  </td>
                  <td>
                    <div style={{ display: 'flex', gap: '4px', flexWrap: 'nowrap' }}>
                      {isLeader && !m.is_leader && m.user_id !== user.id && (
                        <button
                          type="button"
                          class="btn btn-gold btn-sm"
                          disabled={busy || isPhaseLocked}
                          title={`${m.username} に勢力主を移譲します`}
                          onClick={() =>
                            setConfirmTransferTarget({
                              joinedGen: m.joined_gen,
                              userId: m.user_id,
                              username: m.username,
                            })
                          }
                        >
                          移譲
                        </button>
                      )}
                      {canKickTarget && (
                        <button
                          type="button"
                          class="btn btn-danger btn-sm"
                          disabled={busy || isPhaseLocked}
                          onClick={() => handleKick(m.user_id)}
                        >
                          追放
                        </button>
                      )}
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {hasMoreMembers && (
        <div style={{ marginTop: '8px', textAlign: 'center' }}>
          <button
            type="button"
            class="btn btn-sm"
            onClick={() => setVisibleCount((prev) => prev + MEMBER_PAGE_SIZE)}
          >
            さらに表示（残り {(filteredMembers.length - visibleCount).toLocaleString()}人）
          </button>
        </div>
      )}
    </>
  );
}
