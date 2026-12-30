import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { ceasefireTiming, incomingAllianceRequests, incomingProtectorateProposals, pendingDiplomacy } from '../../shared/diplomacy';
import { Campaigns } from './Campaigns';
import { AlliancePanel } from './AlliancePanel';
import { executeRespondCeasefire } from './ceasefireActions';
import { CeasefireTermsSummary } from './CeasefireTermsSummary';
import { api, isActorChangedError, isResolvedJoinRequestError } from '../../shared/api';
import {
  canAcceptCession,
  isIncomingCessionForFaction,
  normalizeCessionDirection,
} from '../../shared/cession';
import {
  filterNotificationsByCategory,
  hasPushLock,
  incomingPointProposals,
  NOTIFICATION_CATEGORY_TABS,
  NotificationCategory,
  resolveNotificationHighlight,
  summarizeNotificationCategories,
} from '../../shared/notifications';
import {
  isToastDisabled,
  setToastDisabled,
  subscribeToastDisabled,
} from '../../shared/toast';
import type { HighlightedLogTone } from '../TopBannerStack';
import {
  CeasefireProposal,
  CessionProposalSummary,
  DiplomacyState,
  FactionSummary,
  NotificationItem,
  PALETTE_HEX,
  SeasonPhase,
  UserProfile,
} from '../../shared/protocol';

export interface NotificationsModalProps {
  user: UserProfile | null;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  phase: SeasonPhase;
  pointUnit?: string;
  wsConnected?: boolean;
  notifications: NotificationItem[];
  browserNotifEnabled: boolean;
  browserNotifPermission?: NotificationPermission;
  browserNotifUnsupported?: boolean;
  browserNotifFeedback?: { text: string; tone: 'info' | 'success' | 'error' } | null;
  webPushActive?: boolean;
  iosPwaHint?: boolean;
  onToggleBrowserNotif: () => void;
  onMarkAllRead: () => void;
  onMarkReadByIds?: (ids: ReadonlySet<string>) => void;
  onBusyChange?: (busy: boolean) => void;
  onClearHistory: () => void;
  onCounterCeasefire?: (proposal: CeasefireProposal) => void;
  onProposeJointCeasefire?: (partner: number, war: number, conference?: boolean) => void;
  onInspectJointCeasefire?: (war: number, partner: number, offerId?: number) => void;
  onInspectCeasefire?: (proposalId: number, fallbackPartnerId?: number) => void;
  onCeasefireAcceptStart?: (fromFactionId: number) => number | null;
  onCeasefireAcceptCancel?: (token: number | null) => void;
  onCeasefireAcceptConfirmed?: (
    token: number | null,
    fallbackMessage?: string,
    immediate?: boolean
  ) => void;
  onCeasefireResponded?: (fromFactionId: number, accept: boolean, proposalId: number) => void;
  onOpenAlliance: () => void;
  onOpenPoints?: () => void;
  cessionBusy?: boolean;
  cessionResponseId?: number | null;
  cessionFeedback?: string | null;
  onInspectCession?: (proposalId: number) => void;
  onCancelCessionPreview?: () => void;
  onRequestRespondCession?: (proposal: CessionProposalSummary, accept: boolean) => void;
  onJoinRequestResolved?: (applicantUserId: number, requestId: number) => void;
  onHighlightCells?: (
    cells: Array<[number, number]>,
    label: string,
    tone?: HighlightedLogTone
  ) => void;
  onClose: () => void;
  refreshAlliance?: (resolved?: { id: number; generation?: string | null }) => Promise<void>;
  onRefresh: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 開戦・停戦・参加申請などをまとめて確認・操作できる通知モーダル */
export function NotificationsModal({
  user,
  factions,
  diplomacy,
  phase,
  pointUnit,
  wsConnected,
  notifications,
  browserNotifEnabled,
  browserNotifPermission,
  browserNotifUnsupported = false,
  browserNotifFeedback = null,
  webPushActive = false,
  iosPwaHint = false,
  onToggleBrowserNotif,
  onMarkAllRead,
  onMarkReadByIds,
  onBusyChange,
  onClearHistory,
  onCounterCeasefire,
  onProposeJointCeasefire,
  onInspectJointCeasefire,
  onInspectCeasefire,
  onCeasefireAcceptStart,
  onCeasefireAcceptCancel,
  onCeasefireAcceptConfirmed,
  onCeasefireResponded,
  onOpenAlliance,
  onOpenPoints,
  cessionBusy = false,
  cessionResponseId,
  cessionFeedback,
  onInspectCession,
  onCancelCessionPreview,
  onRequestRespondCession,
  onJoinRequestResolved,
  onHighlightCells,
  onClose,
  refreshAlliance,
  onRefresh,
  onToast,
}: NotificationsModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const [busy, setBusy] = useState(false);
  const [activeCategory, setActiveCategory] = useState<NotificationCategory>('all');
  const [toastDisabled, setToastDisabledState] = useState<boolean>(isToastDisabled);
  const [toastSaveFailed, setToastSaveFailed] = useState(false);
  useEffect(() => {
    const unsub = subscribeToastDisabled(setToastDisabledState);
    // 初回描画と購読開始の間に別タブから変更された場合も即座に同期する。
    setToastDisabledState(isToastDisabled());
    return unsub;
  }, []);
  const busyRef = useRef(false);
  const mountedRef = useRef(true);
  const onMarkAllReadRef = useRef(onMarkAllRead);
  onMarkAllReadRef.current = onMarkAllRead;
  const onMarkReadByIdsRef = useRef(onMarkReadByIds);
  onMarkReadByIdsRef.current = onMarkReadByIds;
  const onBusyChangeRef = useRef(onBusyChange);
  onBusyChangeRef.current = onBusyChange;
  useEffect(() => {
    return () => {
      onCancelCessionPreview?.();
    };
  }, [onCancelCessionPreview]);
  const seenIdsRef = useRef<Set<string>>(new Set());
  const initializedSeenRef = useRef(false);
  const scheduledSeenIdsRef = useRef<Set<string>>(new Set());
  const scheduledLiveIdsRef = useRef<Set<string>>(new Set());
  const batchTimersRef = useRef<Set<number>>(new Set());
  const visibleNotifications = useMemo(
    () => filterNotificationsByCategory(notifications, activeCategory),
    [notifications, activeCategory]
  );
  const visibleNotificationsRef = useRef(visibleNotifications);
  visibleNotificationsRef.current = visibleNotifications;
  const categorySummary = useMemo(
    () => summarizeNotificationCategories(notifications),
    [notifications]
  );

  const isFrozen = phase === 'frozen';
  const isPreparation = phase === 'preparation';
  const isPhaseLocked = isFrozen || isPreparation;
  const fMap = new Map(factions.map((f) => [f.id, f]));
  const myFid = user?.faction_id ?? 0;
  const canManageJoin =
    !isPhaseLocked && myFid > 0 && Boolean(user?.permissions.can_manage_members);
  const canManageCeasefire =
    !isPhaseLocked && myFid > 0 && Boolean(user?.permissions.can_ceasefire);
  const canManageCession =
    !isPhaseLocked &&
    myFid > 0 &&
    Boolean(user?.permissions.is_leader || user?.permissions.is_vice_leader);

  const incomingCeasefires = canManageCeasefire
    ? diplomacy.ceasefire_proposals.filter((p) => p.to_faction_id === myFid)
    : [];
  const incomingCessions = canManageCession
    ? (diplomacy.cession_proposals ?? []).filter((p) => isIncomingCessionForFaction(p, myFid))
    : [];
  const incomingJoinRequests = canManageJoin ? (user?.incoming_join_requests ?? []) : [];
  const [confirmRejectReqId, setConfirmRejectReqId] = useState<number | null>(null);

  useEffect(() => {
    if (confirmRejectReqId === null) return;
    if (!incomingJoinRequests.some((r) => r.id === confirmRejectReqId)) {
      setConfirmRejectReqId(null);
    }
  }, [incomingJoinRequests, confirmRejectReqId]);

  const incomingPointRequests = canManageCession && user && user.season_id != null &&
    user.map_generation != null && diplomacy.season_id === user.season_id &&
    diplomacy.map_generation === user.map_generation && diplomacy.viewer_user_id === user.id &&
    diplomacy.viewer_faction_id === myFid && diplomacy.points_generation != null
    ? incomingPointProposals(diplomacy, myFid) : [];
  const pointTargets = new Map((onOpenPoints && !busy ? incomingPointRequests : [])
    .map(p => [p.id, p.to_faction_id]));
  const activeJoinApplicantIds = new Set(incomingJoinRequests.map((r) => r.user_id));
  const ceasefireTargets = new Map(incomingCeasefires.map(p => [p.id, p.from_faction_id]));
  const activeCessionIds = new Set(incomingCessions.map((p) => p.id));
  const syncStateRef = useRef({
    canManageJoin,
    canManageCeasefire,
    canManageCession,
    activeJoinApplicantIds,
    ceasefireTargets,
    activeCessionIds, pointTargets,
  });
  syncStateRef.current = {
    canManageJoin,
    canManageCeasefire,
    canManageCession,
    activeJoinApplicantIds,
    ceasefireTargets,
    activeCessionIds, pointTargets,
  };

  // 要対応通知はサーバー側の最新一覧へ同期済みと確認できるまで自動既読化しない
  const isAutoReadable = useCallback((n: NotificationItem): boolean => {
    const st = syncStateRef.current;
    if (n.actionKind === 'point_request') {
      return n.pointProposalId !== undefined && n.actionTargetId !== undefined &&
        st.pointTargets.get(n.pointProposalId) === n.actionTargetId;
    }
    if (n.actionKind === 'join_request' && st.canManageJoin && n.actionTargetId !== undefined) {
      return st.activeJoinApplicantIds.has(n.actionTargetId);
    }
    if (n.actionKind === 'ceasefire_offer') {
      return st.canManageCeasefire && n.actionTargetId !== undefined &&
        n.ceasefireProposalId !== undefined && st.ceasefireTargets.get(n.ceasefireProposalId) === n.actionTargetId;
    }
    if (
      n.actionKind === 'cession_offer' &&
      st.canManageCession &&
      n.actionTargetId !== undefined
    ) {
      return st.activeCessionIds.has(n.actionTargetId);
    }
    return true;
  }, []);

  useEffect(() => {
    onBusyChangeRef.current?.(busy);
  }, [busy]);

  const clearAllBatchTimers = useCallback(() => {
    for (const tid of batchTimersRef.current) {
      window.clearTimeout(tid);
    }
    batchTimersRef.current.clear();
    scheduledSeenIdsRef.current.clear();
    scheduledLiveIdsRef.current.clear();
  }, []);

  const syncSeenTimers = useCallback(() => {
    const isHidden = typeof document !== 'undefined' && document.hidden;
    // 現在表示中タブに含まれる通知のみを視認・自動既読化の対象とする
    const list = visibleNotificationsRef.current;
    if (!initializedSeenRef.current) {
      initializedSeenRef.current = true;
      if (!isHidden) {
        for (const n of list) {
          if (!n.read && isAutoReadable(n)) {
            seenIdsRef.current.add(n.id);
          }
        }
      }
    }
    if (isHidden) {
      clearAllBatchTimers();
      return;
    }

    const toScheduleSeen: string[] = [];
    const toScheduleLive: string[] = [];
    for (const n of list) {
      if (n.read || !isAutoReadable(n)) continue;
      if (!seenIdsRef.current.has(n.id) && !scheduledSeenIdsRef.current.has(n.id)) {
        toScheduleSeen.push(n.id);
      }
      if (!scheduledLiveIdsRef.current.has(n.id)) {
        toScheduleLive.push(n.id);
      }
    }

    if (toScheduleSeen.length > 0) {
      for (const id of toScheduleSeen) {
        scheduledSeenIdsRef.current.add(id);
      }
      const seenSet = new Set(toScheduleSeen);
      const seenTid = window.setTimeout(() => {
        batchTimersRef.current.delete(seenTid);
        for (const id of toScheduleSeen) {
          scheduledSeenIdsRef.current.delete(id);
        }
        if (!mountedRef.current || (typeof document !== 'undefined' && document.hidden)) return;
        for (const n of visibleNotificationsRef.current) {
          if (!n.read && seenSet.has(n.id) && isAutoReadable(n)) {
            seenIdsRef.current.add(n.id);
          }
        }
      }, 800);
      batchTimersRef.current.add(seenTid);
    }

    if (toScheduleLive.length > 0) {
      for (const id of toScheduleLive) {
        scheduledLiveIdsRef.current.add(id);
      }
      const liveSet = new Set(toScheduleLive);
      // 開いた直後の未読ドット視認と「すべて既読」操作余地を確保するため、ライブ自動既読化は2.5秒後に実行する
      const liveTid = window.setTimeout(() => {
        batchTimersRef.current.delete(liveTid);
        for (const id of toScheduleLive) {
          scheduledLiveIdsRef.current.delete(id);
        }
        if (!mountedRef.current || (typeof document !== 'undefined' && document.hidden)) return;
        const readyIds = new Set<string>();
        for (const n of visibleNotificationsRef.current) {
          if (!n.read && liveSet.has(n.id) && isAutoReadable(n)) {
            readyIds.add(n.id);
          }
        }
        if (readyIds.size > 0) {
          for (const id of readyIds) {
            seenIdsRef.current.add(id);
          }
          onMarkReadByIdsRef.current?.(readyIds);
        }
      }, 2500);
      batchTimersRef.current.add(liveTid);
    }
  }, [clearAllBatchTimers, isAutoReadable]);

  useEffect(() => {
    syncSeenTimers();
  }, [
    notifications,
    visibleNotifications,
    incomingJoinRequests,
    incomingCeasefires,
    incomingCessions, incomingPointRequests,
    isPhaseLocked,
    myFid,
    canManageJoin,
    canManageCeasefire,
    canManageCession,
    syncSeenTimers,
  ]);

  useEffect(() => {
    mountedRef.current = true;
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', syncSeenTimers);
    }
    return () => {
      mountedRef.current = false;
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', syncSeenTimers);
      }
      clearAllBatchTimers();
      onBusyChangeRef.current?.(false);
      // 閉じる直前に届いた未読通知や未同期の要対応通知を誤既読にしないよう確認・同期済みの通知のみ既読化する
      if (onMarkReadByIdsRef.current) {
        const currentMap = new Map(visibleNotificationsRef.current.map((n) => [n.id, n]));
        const flushIds = new Set<string>();
        for (const id of seenIdsRef.current) {
          const item = currentMap.get(id);
          if (item && !item.read && isAutoReadable(item)) {
            flushIds.add(id);
          }
        }
        if (flushIds.size > 0) {
          onMarkReadByIdsRef.current(flushIds);
        }
      } else {
        onMarkAllReadRef.current();
      }
    };
  }, [clearAllBatchTimers, isAutoReadable, syncSeenTimers]);

  const handleRespondCeasefire = (proposalId: number, accept: boolean) => {
    if (accept) {
      const target = incomingCeasefires.find((p) => p.id === proposalId);
      if (target?.terms?.length) {
        const fromName = fMap.get(target.from_faction_id)?.name ?? `勢力 #${target.from_faction_id}`;
        if (!window.confirm(`「${fromName}」からの条件付き停戦提案（${target.terms.length}件の条件）を承認しますか？\n承認後は取り消せず、発効時点で条件が1つでも不成立なら停戦自体が不成立となります。`)) {
          return;
        }
      }
    }
    return user && executeRespondCeasefire({
      actor: user,
      proposalId,
      accept,
      incomingProposals: incomingCeasefires,
      isPhaseLocked,
      wsConnected,
      acceptedMessage: '停戦を承認しました。発効まで交戦は続きます',
      busyRef,
      mountedRef,
      setBusy,
      onRefresh,
      onToast,
      onCeasefireAcceptStart,
      onCeasefireAcceptConfirmed,
      onCeasefireAcceptCancel,
      onCeasefireResponded,
    });
  };

  const handleJoinRequest = async (reqId: number, accept: boolean) => {
    if (busyRef.current || isPhaseLocked || !user || !myFid) return;
    const target = incomingJoinRequests.find((r) => r.id === reqId);
    busyRef.current = true;
    setBusy(true);
    try {
      if (accept) {
        await api.acceptJoinRequest(myFid, reqId, user);
        if (target) {
          onJoinRequestResolved?.(target.user_id, reqId);
        }
        onToast('参加申請を承認しました', 'success');
      } else {
        await api.rejectJoinRequest(myFid, reqId, user);
        if (target) {
          onJoinRequestResolved?.(target.user_id, reqId);
        }
        onToast('参加申請を拒否しました', 'info');
      }
      await onRefresh();
    } catch (err) {
      onToast((err as Error).message, 'error');
      if (isActorChangedError(err)) void onRefresh().catch(() => {});
      if (isResolvedJoinRequestError(err)) {
        if (target) {
          onJoinRequestResolved?.(target.user_id, reqId);
        }
        void onRefresh().catch(() => {});
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const formatTime = (iso: string) => {
    try {
      return new Date(iso).toLocaleTimeString('ja-JP', {
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
      });
    } catch {
      return iso;
    }
  };

  const kindLabel = (kind: NotificationItem['kind']) => {
    switch (kind) {
      case 'war':
        return '開戦';
      case 'ceasefire':
        return '停戦';
      case 'cession':
        return '割譲';
      case 'join_request':
        return '参加申請';
      case 'faction':
        return '勢力';
      default:
        return '通知';
    }
  };

  const { campaigns: pendingCampaigns, invites } = canManageCeasefire
    ? pendingDiplomacy(diplomacy, myFid) : { campaigns: [], invites: 0 };
  const requestCount = !isPhaseLocked && (user?.permissions.is_leader || user?.permissions.is_vice_leader)
    ? incomingAllianceRequests(diplomacy, myFid).length : 0;
  const incomingProtectorates =
    !isPhaseLocked && (user?.permissions.is_leader || user?.permissions.is_vice_leader)
      ? incomingProtectorateProposals(diplomacy, myFid)
      : [];
  const hasActionItems = requestCount > 0 ||
    incomingProtectorates.length > 0 ||
    incomingPointRequests.length > 0 ||
    pendingCampaigns.length > 0 || invites > 0 ||
    incomingCeasefires.length > 0 ||
    incomingCessions.length > 0 ||
    incomingJoinRequests.length > 0;

  const notifSupported =
    typeof window !== 'undefined' &&
    'Notification' in window &&
    typeof Notification === 'function' &&
    !browserNotifUnsupported;
  const notifPerm = notifSupported
    ? (browserNotifPermission ?? Notification.permission)
    : 'denied';
  const isDesktopOn = notifSupported && notifPerm === 'granted' && browserNotifEnabled;
  const unreadCount = categorySummary.all.unread;

  return (
    <div class="modal-backdrop" onClick={() => { if (!busy) onClose(); }}>
      <div ref={cardRef} class="modal-card modal-wide" role="dialog" aria-modal="true" aria-labelledby="notifications-modal-title" tabIndex={-1} onClick={(e) => e.stopPropagation()}>
        <div class="modal-header">
          <h2 id="notifications-modal-title">🔔 通知</h2>
          <button class="btn btn-sm btn-exit" onClick={onClose} disabled={busy}>
            閉じる
          </button>
        </div>
        {cessionFeedback && <div role="alert">{cessionFeedback}</div>}
        <div class="modal-body">
          {isPhaseLocked && (
            <div
              style={{
                padding: '8px 12px',
                marginBottom: '10px',
                borderRadius: '8px',
                background: isFrozen ? 'rgba(239,68,68,0.14)' : 'rgba(245,158,11,0.14)',
                border: isFrozen
                  ? '1px solid rgba(239,68,68,0.35)'
                  : '1px solid rgba(245,158,11,0.35)',
                color: isFrozen ? '#fca5a5' : '#fcd34d',
                fontSize: '12px',
              }}
            >
              {isFrozen
                ? '現在は凍結（結果発表）フェーズのため、停戦・参加承認などの操作はできません。'
                : '現在は準備フェーズのため、停戦・参加承認などの操作はできません（開催開始後に利用できます）。'}
            </div>
          )}
          <div class="notif-inline-box" style={{ marginTop: 0, marginBottom: '12px' }}>
            <div class="notif-inline-row">
              <span>
                {webPushActive
                  ? '🔔 バックグラウンド通知（アプリを閉じた状態でも開戦・侵攻・停戦・申請を通知）'
                  : '🖥 ブラウザ通知（タブ非表示時やバックグラウンドで開戦・侵攻・停戦などを通知）'}
              </span>
              <button
                type="button"
                class={`btn btn-sm ${isDesktopOn ? 'btn-primary' : ''}`}
                disabled={!notifSupported}
                onClick={onToggleBrowserNotif}
              >
                {!notifSupported ? '非対応' : isDesktopOn ? 'ON' : 'OFF'}
              </button>
            </div>
            {browserNotifFeedback && (
              <div
                class="muted-note"
                role={browserNotifFeedback.tone === 'error' ? 'alert' : 'status'}
                style={{
                  marginTop: '6px',
                  fontSize: '12px',
                  color:
                    browserNotifFeedback.tone === 'error'
                      ? '#fca5a5'
                      : browserNotifFeedback.tone === 'success'
                        ? '#86efac'
                        : undefined,
                }}
              >
                {browserNotifFeedback.text}
              </div>
            )}
            {user && notifSupported && !hasPushLock() && (
              <div class="muted-note" style={{ marginTop: '6px', fontSize: '12px' }}>
                このブラウザでは通知設定を他のタブと共有できません。
                <strong>ログイン中に OFF にすると、このブラウザでは手動でも ON に戻せません。</strong>
                OFF にすると、このタブの通知を止め、バックグラウンド通知の購読を解除します。
                自動で再購読はしません。他のタブや再読み込み後はブラウザ通知が届く場合があります。
              </div>
            )}
            {iosPwaHint && (
              <div class="muted-note" style={{ marginTop: '6px', fontSize: '11px' }}>
                iOS でバックグラウンド通知を受け取るには、共有メニューから「ホーム画面に追加」して起動してください。
              </div>
            )}
            <div
              class="notif-inline-row"
              style={{
                marginTop: '8px',
                paddingTop: '8px',
                borderTop: '1px solid rgba(56, 189, 248, 0.2)',
              }}
            >
              <span>💬 トースト通知（画面左上のポップアップ通知）</span>
              <button
                type="button"
                class={`btn btn-sm ${!toastDisabled ? 'btn-primary' : ''}`}
                aria-pressed={!toastDisabled}
                aria-label="トースト通知"
                onClick={() => {
                  const next = !toastDisabled;
                  const saved = setToastDisabled(next);
                  setToastDisabledState(next);
                  setToastSaveFailed(!saved);
                }}
              >
                {toastDisabled ? 'OFF' : 'ON'}
              </button>
            </div>
            {toastSaveFailed && (
              <div class="muted-note" role="alert" style={{ marginTop: '6px', fontSize: '12px', color: '#fca5a5' }}>
                設定を保存できませんでした。このタブのみ適用され、再読み込みすると戻る場合があります。
              </div>
            )}
          </div>
          <div class="section-title">要対応の通知</div>
          {requestCount > 0 && <button class="btn" disabled={busy} onClick={onOpenAlliance}>
            加盟申請{requestCount}件を同盟タブで確認
          </button>}
          {incomingPointRequests.length > 0 && onOpenPoints && (
            <button type="button" class="btn" disabled={busy} onClick={onOpenPoints}>
              ポイント支払い要求{incomingPointRequests.length}件を勢力ポイントで確認
            </button>
          )}
          {pendingCampaigns.length > 0 && <Campaigns pointUnit={pointUnit} onPropose={onProposeJointCeasefire} onInspectJointCeasefire={onInspectJointCeasefire} diplomacy={diplomacy} visibleCampaigns={pendingCampaigns} actor={user} locked={busy} onRefresh={onRefresh} onToast={onToast} />}
          {canManageCeasefire && <AlliancePanel invitesOnly diplomacy={diplomacy} factions={factions}
            fid={myFid} logoutId={user?.logout_id} manage locked={busy} onRefresh={refreshAlliance ?? onRefresh} onToast={onToast} />}
          {incomingProtectorates.length > 0 && user && (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '6px', marginBottom: '8px' }}>
              {incomingProtectorates.map((p) => {
                const isFromSuzerain = p.initiated_by === 'suzerain';
                const senderId = isFromSuzerain ? p.suzerain_faction_id : p.protectorate_faction_id;
                const senderName = factions.find((f) => f.id === senderId)?.name ?? `勢力 #${senderId}`;
                return (
                  <div
                    key={p.id}
                    class="notif-item"
                    style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}
                  >
                    <div style={{ fontSize: '0.86rem' }}>
                      <strong>「{senderName}」</strong>
                      {isFromSuzerain
                        ? 'から保護国化の提案（相手が宗主国）'
                        : 'から保護要請（相手が保護国）'}
                    </div>
                    <div style={{ display: 'flex', gap: '6px' }}>
                      <button
                        type="button"
                        class="btn btn-sm btn-primary"
                        disabled={busy}
                        onClick={async () => {
                          setBusy(true);
                          try {
                            await api.changeProtectorate(
                              { action: 'respond', proposal_id: p.id, accept: true },
                              { faction_id: myFid, logout_id: user.logout_id }
                            );
                            onToast('保護国関係を締結しました', 'success');
                            await onRefresh();
                          } catch (err) {
                            onToast((err as Error).message || '承諾に失敗しました', 'error');
                          } finally {
                            setBusy(false);
                          }
                        }}
                      >
                        承諾
                      </button>
                      <button
                        type="button"
                        class="btn btn-sm"
                        disabled={busy}
                        onClick={async () => {
                          setBusy(true);
                          try {
                            await api.changeProtectorate(
                              { action: 'respond', proposal_id: p.id, accept: false },
                              { faction_id: myFid, logout_id: user.logout_id }
                            );
                            onToast('保護国提案を却下しました', 'info');
                            await onRefresh();
                          } catch (err) {
                            onToast((err as Error).message || '却下に失敗しました', 'error');
                          } finally {
                            setBusy(false);
                          }
                        }}
                      >
                        却下
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
          {!hasActionItems ? (
            <div class="muted-note">現在対応が必要な通知はありません。</div>
          ) : (
            <div class="notif-list">
              {incomingCeasefires.map((p) => {
                const from = fMap.get(p.from_faction_id);
                const hasTerms = Boolean(p.terms && p.terms.length > 0);
                return (
                  <div key={`cf-${p.id}`} class="notif-card notif-card-ceasefire">
                    <div class="notif-card-main">
                      <span class="mini-badge badge-ceasefire">
                        {hasTerms ? '条件付き停戦' : '停戦提案'}
                      </span>
                      <span>
                        {from && (
                          <span
                            class="color-dot"
                            style={{ background: PALETTE_HEX[from.color_id] }}
                          />
                        )}
                        <strong>{from?.name ?? `勢力 #${p.from_faction_id}`}</strong> から停戦提案が届いています{ceasefireTiming(p)}
                      </span>
                      {hasTerms && p.terms && (
                        <CeasefireTermsSummary
                          terms={p.terms}
                          viewerFactionId={myFid}
                          factionMap={fMap}
                          pointUnit={pointUnit}
                          compact
                        />
                      )}
                    </div>
                    <div class="notif-card-actions">
                      {hasTerms && onInspectCeasefire && (
                        <button
                          type="button"
                          class="btn btn-sm"
                          disabled={busy}
                          onClick={() => onInspectCeasefire(p.id, p.from_faction_id)}
                        >
                          詳細・マップ確認
                        </button>
                      )}
                      <button
                        class="btn btn-sm btn-primary"
                        disabled={busy || isPhaseLocked || !user?.permissions.can_ceasefire}
                        title={user?.permissions.can_ceasefire ? '' : '停戦権限がありません'}
                        onClick={() => void handleRespondCeasefire(p.id, true)}
                      >
                        停戦を承認
                      </button>
                      {onCounterCeasefire && (
                        <button
                          type="button"
                          class="btn btn-sm"
                          disabled={busy || isPhaseLocked || !user?.permissions.can_ceasefire}
                          title={user?.permissions.can_ceasefire ? '' : '停戦権限がありません'}
                          onClick={() => onCounterCeasefire(p)}
                        >
                          条件を変えて逆提案
                        </button>
                      )}
                      <button
                        class="btn btn-sm"
                        disabled={busy || isPhaseLocked || !user?.permissions.can_ceasefire}
                        title={user?.permissions.can_ceasefire ? '' : '停戦権限がありません'}
                        onClick={() => void handleRespondCeasefire(p.id, false)}
                      >
                        却下
                      </button>
                    </div>
                  </div>
                );
              })}

              {incomingCessions.map((p) => {
                const dir = normalizeCessionDirection(p.direction);
                const isRequest = dir === 'request';
                const partnerId = isRequest ? p.to_faction_id : p.from_faction_id;
                const partner = fMap.get(partnerId);
                const isAnnex = p.mode === 'all';
                const isLeader = Boolean(user?.permissions.is_leader);
                const isViceLeader = Boolean(user?.permissions.is_vice_leader);
                const canAcceptThis = canAcceptCession(
                  { direction: dir, mode: p.mode },
                  isLeader,
                  isViceLeader
                );
                return (
                  <div key={`ces-${p.id}`} class="notif-card notif-card-cession">
                    <div class="notif-card-main">
                      <span
                        class={`mini-badge ${isAnnex ? 'badge-annex' : isRequest ? 'badge-cession-request' : 'badge-cession'}`}
                      >
                        {isRequest
                          ? isAnnex
                            ? '併合要求'
                            : '割譲要求'
                          : isAnnex
                            ? '併合提案'
                            : '割譲提案'}
                      </span>
                      <span>
                        {partner && (
                          <span
                            class="color-dot"
                            style={{ background: PALETTE_HEX[partner.color_id] }}
                          />
                        )}
                        <strong>{partner?.name ?? `勢力 #${partnerId}`}</strong> から
                        {isAnnex ? '全領土' : '領土'} {p.cell_count.toLocaleString()}マス
                        {p.core_count > 0 ? `（うち中核 ${p.core_count.toLocaleString()}マス）` : ''}
                        {isRequest ? 'の割譲要求が届いています' : 'の割譲提案が届いています'}
                      </span>
                      {cessionResponseId === p.id && <span role="status">割譲内容を確認中…</span>}
                    </div>
                    <div class="notif-card-actions">
                      <button
                        class="btn btn-sm btn-primary"
                        disabled={busy || cessionBusy}
                        onClick={() => onInspectCession?.(p.id)}
                      >
                        マップで確認
                      </button>
                      <button
                        class={`btn btn-sm ${isAnnex || isRequest ? 'btn-danger' : ''}`}
                        disabled={busy || cessionBusy || isPhaseLocked || !canAcceptThis}
                        title={
                          !canManageCession
                            ? '勢力主または副主権限が必要です'
                            : isRequest && isAnnex && !isLeader
                              ? '全領土の割譲（併合）要求を承認できるのは勢力主のみです'
                              : undefined
                        }
                        onClick={() => onRequestRespondCession?.(p, true)}
                      >
                        承認
                      </button>
                      <button
                        class="btn btn-sm"
                        disabled={busy || cessionBusy || isPhaseLocked || !canManageCession}
                        onClick={() => onRequestRespondCession?.(p, false)}
                      >
                        却下
                      </button>
                    </div>
                  </div>
                );
              })}

              {incomingJoinRequests.map((req) => (
                <div key={`jr-${req.id}`} class="notif-card notif-card-join">
                  <div class="notif-card-main">
                    <span class="mini-badge badge-join">参加申請</span>
                    <span>
                      <strong>{req.username}</strong> が自勢力への参加を申請しています
                    </span>
                  </div>
                  <div class="notif-card-actions">
                    {confirmRejectReqId === req.id ? (
                      <>
                        <span style={{ fontSize: '12px', color: '#fecaca', fontWeight: 600 }}>
                          拒否しますか？
                        </span>
                        <button
                          type="button"
                          class="btn btn-sm btn-danger"
                          disabled={busy || isPhaseLocked || !user?.permissions.can_manage_members}
                          onClick={() => {
                            setConfirmRejectReqId(null);
                            void handleJoinRequest(req.id, false);
                          }}
                        >
                          拒否する
                        </button>
                        <button
                          type="button"
                          class="btn btn-sm"
                          disabled={busy}
                          onClick={() => setConfirmRejectReqId(null)}
                        >
                          キャンセル
                        </button>
                      </>
                    ) : (
                      <>
                        <button
                          type="button"
                          class="btn btn-sm btn-primary"
                          disabled={busy || isPhaseLocked || !user?.permissions.can_manage_members}
                          title={user?.permissions.can_manage_members ? '' : 'メンバー管理権限がありません'}
                          onClick={() => void handleJoinRequest(req.id, true)}
                        >
                          承認
                        </button>
                        <button
                          type="button"
                          class="btn btn-sm"
                          disabled={busy || isPhaseLocked || !user?.permissions.can_manage_members}
                          title={user?.permissions.can_manage_members ? '' : 'メンバー管理権限がありません'}
                          onClick={() => setConfirmRejectReqId(req.id)}
                        >
                          拒否
                        </button>
                      </>
                    )}
                  </div>
                </div>
              ))}
            </div>
          )}

          <div
            class="section-title"
            style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}
          >
            <span>
              受信した通知履歴 (
              {activeCategory === 'all'
                ? notifications.length
                : `${visibleNotifications.length} / ${notifications.length}`}
              )
            </span>
            {(unreadCount > 0 || notifications.length > 0) && (
              <div style={{ display: 'flex', gap: '6px' }}>
                {unreadCount > 0 && (
                  <button
                    type="button"
                    class="btn btn-sm"
                    onClick={() => {
                      clearAllBatchTimers();
                      for (const n of notifications) {
                        seenIdsRef.current.add(n.id);
                      }
                      onMarkAllRead();
                    }}
                  >
                    すべて既読
                  </button>
                )}
                {notifications.length > 0 && (
                  <button
                    type="button"
                    class="btn btn-sm"
                    onClick={() => {
                      clearAllBatchTimers();
                      seenIdsRef.current.clear();
                      setActiveCategory('all');
                      onClearHistory();
                    }}
                  >
                    履歴をクリア
                  </button>
                )}
              </div>
            )}
          </div>
          <div class="notif-tabs" role="tablist" aria-label="通知履歴カテゴリ">
            {NOTIFICATION_CATEGORY_TABS.map((tab) => {
              const stat = categorySummary[tab.key];
              const isActive = activeCategory === tab.key;
              return (
                <button
                  key={tab.key}
                  type="button"
                  role="tab"
                  aria-selected={isActive}
                  class={`btn btn-sm notif-tab-btn ${isActive ? 'btn-primary' : ''}`}
                  onClick={() => {
                    if (tab.key !== activeCategory) {
                      clearAllBatchTimers();
                      setActiveCategory(tab.key);
                    }
                  }}
                >
                  <span>{tab.label}</span>
                  {stat.total > 0 && <span class="notif-tab-count">({stat.total})</span>}
                  {stat.unread > 0 && (
                    <span
                      class="notif-tab-unread-dot"
                      aria-label={`未読 ${stat.unread}件`}
                      title={`未読 ${stat.unread}件`}
                    />
                  )}
                </button>
              );
            })}
          </div>
          {notifications.length === 0 ? (
            <div class="muted-note">開戦・停戦・割譲提案・参加申請などの通知はまだありません。</div>
          ) : visibleNotifications.length === 0 ? (
            <div class="muted-note">このカテゴリの通知履歴はありません。</div>
          ) : (
            <div class="notif-list">
              {visibleNotifications.map((n) => {
                const hl = resolveNotificationHighlight(n);
                return (
                  <div key={n.id} class={`notif-card notif-card-${n.kind}`}>
                    <div class="notif-card-main">
                      <div class="notif-meta">
                        <span class={`mini-badge notif-badge-${n.kind}`}>{kindLabel(n.kind)}</span>
                        <span class="notif-time">{formatTime(n.createdAt)}</span>
                        {!n.read && <span class="notif-unread-dot" title="未読" />}
                      </div>
                      <div class="notif-title">{n.title}</div>
                      <div class="notif-desc">
                        {hl.cells && hl.label && onHighlightCells && (
                          <>
                            <button
                              type="button"
                              class="log-coord-link log-area-link"
                              disabled={busy}
                              title={`${hl.label}をマップ上でハイライト表示`}
                              onClick={() => {
                                if (busy || window.getSelection()?.toString()) return;
                                onHighlightCells(
                                  hl.cells!,
                                  hl.label!,
                                  n.kind === 'war' ? 'danger' : 'default'
                                );
                              }}
                            >
                              範囲を表示
                            </button>{' '}
                          </>
                        )}
                        {hl.displayMessage}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
