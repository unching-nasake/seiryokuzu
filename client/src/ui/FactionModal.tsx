import type { SubscribeGeography } from './hooks/useProtectorateConnectivity';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { useModalFocusTrap } from './useModalFocusTrap';
import { incomingAllianceRequests, incomingProtectorateProposals, pendingDiplomacy, warCount } from '../shared/diplomacy';
import { Campaigns } from './modals/Campaigns';
import { AlliancePanel } from './modals/AlliancePanel';
import { ProtectoratePanel } from './modals/ProtectoratePanel';
import { FactionCessionTab, FactionWarTab } from './modals/FactionDiplomacyTabs';
import { FactionCreateJoinView } from './modals/faction/FactionCreateJoinView';
import { FactionMembersTab } from './modals/faction/FactionMembersTab';
import { FactionPolicyTab, FactionSettingsUpdate } from './modals/faction/FactionPolicyTab';
import { FactionPointsPanel } from './modals/faction/FactionPointsPanel';
import { FactionSecessionPanel } from './modals/faction/FactionSecessionPanel';
import { api, ApiError, isActorChangedError } from '../shared/api';
import {
  isIncomingCessionForFaction,
  isOutgoingCessionForFaction,
} from '../shared/cession';
import { formatPointsShort, formatPointsSigned } from '../shared/pointFormat';
import {
  CeasefireProposal,
  CessionDirection,
  CessionProposalSummary,
  DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  DEFAULT_POINT_UNIT,
  DiplomacyState,
  FactionDetail,
  FactionSummary,
  PALETTE_HEX,
  SeasonPhase,
  UserProfile,
} from '../shared/protocol';
import { ColorPaletteGrid } from './ColorPaletteGrid';

export type FactionModalTab = 'policy' | 'color' | 'members' | 'points' | 'war' | 'cession' | 'alliance' | 'protectorate';

function canOpenTabWithPerms(
  t: FactionModalTab | undefined,
  perms: { isLeader: boolean; canManageWar: boolean; canManageCession: boolean }
): t is FactionModalTab {
  if (!t) return false;
  if (t === 'color') return perms.isLeader;
  if (t === 'war') return perms.canManageWar;
  if (t === 'cession') return perms.canManageCession;
  return true;
}

export interface FactionModalProps {
  user: UserProfile | null;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  ceasefireDurationTicks?: number;
  ceasefireProposalTicks?: number;
  ceasefireGraceTicks?: number;
  pointUnit?: string;
  pointApDistributionCost?: number;
  pointApDistributionTicks?: number;
  apRefillMin?: number;
  apRefillMax?: number;
  pointApGrantCooldownTicks?: number;
  pointSettlementIntervalTicks?: number;
  nextPointSettlementInTicks?: number;
  seasonId?: number;
  phase: SeasonPhase;
  wsConnected?: boolean;
  timelapseMode?: boolean;
  initialTab?: FactionModalTab;
  protectorateTabOpenRef?: { current: boolean };
  onProtectorateTabOpen?: () => void;
  refreshSeq: number;
  pointRefreshSeq?: number;
  boardSyncSeq?: number;
  subscribeGeography?: SubscribeGeography;
  maxNameLen?: number;
  initialCoreQuota: number;
  factionProtectionTicks?: number;
  spawnCell: { x: number; y: number } | null;
  claimCost: number;
  initialDraft?: { name: string; colorId: number } | null;
  onStartPickSpawnCell: (draft: { name: string; colorId: number }) => void;
  onCaptureFactionCreateSelection?: () => {
    epoch: number;
    selectedCell: { x: number; y: number } | null;
  };
  onFactionCreated?: (snapshot?: {
    epoch: number;
    selectedCell: { x: number; y: number } | null;
  }) => void;
  onClose: () => void;
  refreshAlliance?: (resolved?: { id: number; generation?: string | null }) => Promise<void>;
  onRefresh: () => Promise<void>;
  isPointsOwnerCurrent?: () => boolean;
  onRefreshHistory?: () => Promise<void>;
  onJoinRequestResolved?: (applicantUserId: number, requestId: number) => void;
  onStartCessionEdit?: (direction: CessionDirection) => void;
  onStartAbandonEdit?: () => void;
  cessionBusy?: boolean;
  cessionResponseId?: number | null;
  cessionFeedback?: string | null;
  onInspectCession?: (proposalId: number) => void;
  onCancelCessionPreview?: () => void;
  onRequestRespondCession?: (proposal: CessionProposalSummary, accept: boolean) => void;
  onCancelCession?: (proposalId: number, direction?: CessionDirection) => void;
  onOpenCeasefireModal?: (targetFactionId: number, jointWarId?: number, conference?: boolean) => void;
  onCounterCeasefire?: (proposal: CeasefireProposal) => void;
  cancelPendingDetail?: () => void;
  onInspectJointCeasefire?: (war: number, partner: number, offerId?: number) => void;
  onInspectCeasefire?: (proposalId: number, fallbackPartnerId?: number) => void;
  onInspectScheduledCeasefire?: (targetFactionId: number) => void;
  onCeasefireAcceptStart?: (fromFactionId: number) => number | null;
  onCeasefireAcceptCancel?: (token: number | null) => void;
  onCeasefireAcceptConfirmed?: (
    token: number | null,
    fallbackMessage?: string,
    immediate?: boolean
  ) => void;
  onCeasefireResponded?: (fromFactionId: number, accept: boolean, proposalId: number) => void;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

export function FactionModal({
  user,
  factions,
  diplomacy,
  ceasefireDurationTicks = 20,
  ceasefireProposalTicks = 20,
  ceasefireGraceTicks = 10,
  pointUnit = DEFAULT_POINT_UNIT,
  pointApDistributionCost,
  pointApDistributionTicks,
  apRefillMin,
  apRefillMax,
  pointApGrantCooldownTicks,
  pointSettlementIntervalTicks,
  nextPointSettlementInTicks,
  seasonId,
  phase,
  wsConnected,
  timelapseMode = false,
  initialTab,
  protectorateTabOpenRef,
  onProtectorateTabOpen,
  refreshSeq,
  pointRefreshSeq = 0,
  boardSyncSeq = 0,
  subscribeGeography,
  maxNameLen: configuredMaxNameLen,
  initialCoreQuota,
  factionProtectionTicks = 5,
  spawnCell,
  claimCost,
  initialDraft,
  onStartPickSpawnCell,
  onCaptureFactionCreateSelection,
  onFactionCreated,
  onClose,
  refreshAlliance,
  onRefresh, onRefreshHistory, isPointsOwnerCurrent,
  onJoinRequestResolved,
  onStartCessionEdit,
  onStartAbandonEdit,
  cessionBusy = false,
  cessionResponseId,
  cessionFeedback,
  onInspectCession,
  onCancelCessionPreview,
  onRequestRespondCession,
  onCancelCession,
  onOpenCeasefireModal,
  onCounterCeasefire,
  cancelPendingDetail,
  onInspectJointCeasefire,
  onInspectCeasefire,
  onInspectScheduledCeasefire,
  onCeasefireAcceptStart,
  onCeasefireAcceptCancel,
  onCeasefireAcceptConfirmed,
  onCeasefireResponded,
  onToast,
}: FactionModalProps) {
  const maxNameLen = configuredMaxNameLen ?? 16;
  const [detail, setDetail] = useState<FactionDetail | null>(null);
  const detailRef = useRef<FactionDetail | null>(null);
  detailRef.current = detail;
  const [detailLoading, setDetailLoading] = useState<boolean>((user?.faction_id ?? 0) > 0);
  const [detailFailure, setDetailFailure] = useState<{ factionId: number; message: string } | null>(null);
  const detailGenRef = useRef(0);
  const detailRunning = useRef(false);
  const pointsPending = useRef(false);
  const [balancePending, setBalancePending] = useState(false);
  const geographyPending = useRef(false);
  const geographyTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const nextGeography = useRef(0);
  const [updating, setUpdating] = useState(false);
  const requestGeography = useRef<() => void>(() => {});
  const myFactionId = user?.faction_id ?? 0;
  // 切替直後は取得開始の effect よりも先に描画される。
  const detailError = detailFailure?.factionId === myFactionId ? detailFailure.message : null;
  const currentFactionRef = useRef(myFactionId);
  currentFactionRef.current = myFactionId;
  const isLeader = Boolean(user?.permissions.is_leader);
  const isVice = Boolean(user?.permissions.is_vice_leader);
  const canEditPerms = Boolean(user && (isLeader || isVice));
  const canManageWar = Boolean(user && myFactionId > 0 && user.permissions.can_ceasefire);
  const canManageCession = Boolean(user && myFactionId > 0 && (isLeader || isVice));
  const tabPermsRef = useRef({ isLeader, canManageWar, canManageCession });
  tabPermsRef.current = { isLeader, canManageWar, canManageCession };
  const [factionTab, setFactionTab] = useState<FactionModalTab>(
    canOpenTabWithPerms(initialTab, tabPermsRef.current) ? initialTab : 'policy'
  );
  const [confirmDissolve, setConfirmDissolve] = useState(false);
  const [secedeOpen, setSecedeOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  // Preact state の非同期反映による連打・重複送信を防ぐための同期排他フラグ
  const busyRef = useRef(false);
  const mountedRef = useRef(true);
  // タブ切替で FactionPointsPanel が再マウントされても未確定のAP均等配布操作ID・確認条件を保持する
  const pendingDistributionOpRef = useRef<{
    scopeKey: string;
    opId: string;
    expectedCost: number;
    expectedRefillMin?: number;
    expectedRefillMax?: number;
    expectedDistributionTicks: number;
    expectedMemberCount: number;
  } | null>(null);

  const isFrozen = phase === 'frozen';
  const isPreparation = phase === 'preparation';
  const isPhaseLocked = isFrozen || isPreparation;

  useEffect(() => {
    setConfirmDissolve(false);
  }, [myFactionId, factionTab, user?.id, user?.logout_id, isLeader]);

  useLayoutEffect(() => {
    if (factionTab === 'war' && canManageWar) return () => cancelPendingDetail?.();
  }, [factionTab, canManageWar, cancelPendingDetail]);

  useEffect(() => {
    const isOpen = !timelapseMode && factionTab === 'protectorate';
    if (protectorateTabOpenRef) {
      protectorateTabOpenRef.current = isOpen;
    }
    if (isOpen) {
      onProtectorateTabOpen?.();
    }
    return () => {
      if (protectorateTabOpenRef && isOpen) {
        protectorateTabOpenRef.current = false;
      }
    };
  }, [factionTab, timelapseMode, protectorateTabOpenRef, onProtectorateTabOpen]);

  useEffect(() => {
    setSecedeOpen(false);
  }, [myFactionId]);

  // 勢力詳細取得に世代番号を導入し、factions 更新ごとの不要な再フェッチとレース上書きを防止する
  const loadFactionDetail = useCallback(async (fid: number, silent = false, hasDetail = false) => {
    if (!mountedRef.current || currentFactionRef.current !== fid) return;
    const gen = ++detailGenRef.current;
    pointsPending.current = false;
    geographyPending.current = false;
    if (geographyTimer.current !== null) clearTimeout(geographyTimer.current);
    geographyTimer.current = null;
    detailRunning.current = fid > 0;
    const current = () => mountedRef.current && gen === detailGenRef.current && currentFactionRef.current === fid;
    if (fid <= 0) {
      setDetail(null);
      setDetailLoading(false);
      setDetailFailure(null);
      return;
    }
    const showLoading = !hasDetail && (!silent || detailRef.current?.id !== fid);
    let received = false;
    if (showLoading) {
      setDetailLoading(true);
      setDetailFailure(null);
    }
    try {
      for (let attempt = 0; current() && !pointsPending.current; attempt++) {
        try {
          const d = await api.getFactionDetail(fid);
          if (!current() || d.id !== fid) return;
          // 取得中にポイントだけが変わった場合も勢力名・役職・タブは利用可能にする。
          received = true;
          setBalancePending(pointsPending.current);
          if (!pointsPending.current || showLoading) setDetail(d);
          setDetailLoading(false);
          setDetailFailure(null);
          return;
        } catch (err) {
          if (!current() || pointsPending.current) return;
          if (err instanceof ApiError && err.status === 409 && attempt < 2) {
            // 盤面更新と重なった場合だけ、間隔を延ばしながら再取得する。
            await new Promise(resolve => setTimeout(resolve, 250 * (attempt + 1)));
            continue;
          }
          if (showLoading || (err instanceof ApiError && [401, 403, 404].includes(err.status))) {
            setDetail(null);
          }
          setDetailFailure({
            factionId: fid,
            message: err instanceof Error && err.message ? err.message : '勢力詳細の取得に失敗しました',
          });
          return;
        }
      }
    } finally {
      // 最新世代の完了時は silent 割り込み競合に関わらずローディング表示を確実に解除する
      if (current()) {
        detailRunning.current = false;
        if (pointsPending.current) {
          void loadFactionDetail(fid, true, received || hasDetail);
          return;
        }
        setDetailLoading(false);
        if (geographyPending.current) requestGeography.current();
        else setUpdating(false);
      }
    }
  }, []);

  const myProtectorateTributeKey = useMemo(() => {
    if (myFactionId <= 0) return '';
    const pct = diplomacy.protectorate_point_tribute_pct ?? 50;
    const rels = (diplomacy.protectorates ?? [])
      .filter(
        (p) => p.suzerain_faction_id === myFactionId || p.protectorate_faction_id === myFactionId
      )
      .map((p) => `${p.id}:${p.suzerain_faction_id}:${p.protectorate_faction_id}`)
      .sort()
      .join(',');
    return `${pct}|${rels}`;
  }, [myFactionId, diplomacy.protectorate_point_tribute_pct, diplomacy.protectorates]);

  useLayoutEffect(() => {
    if (factionTab !== 'points' || timelapseMode || !subscribeGeography || myFactionId <= 0) return;
    const related = new Set([myFactionId]);
    for (const rel of diplomacy.protectorates ?? []) {
      if (rel.suzerain_faction_id === myFactionId) related.add(rel.protectorate_faction_id);
    }
    // 領有通知は成功応答を破棄せず、先行・末尾とも開始間隔を1秒以上にする。
    const schedule = () => {
      if (!mountedRef.current || !geographyPending.current || detailRunning.current ||
          geographyTimer.current !== null) return;
      const delay = nextGeography.current - performance.now();
      if (delay > 0) {
        geographyTimer.current = setTimeout(() => {
          geographyTimer.current = null;
          requestGeography.current();
        }, Math.ceil(delay));
        return;
      }
      nextGeography.current = performance.now() + 1000;
      void loadFactionDetail(myFactionId, true);
    };
    requestGeography.current = schedule;
    schedule();
    const unsubscribe = subscribeGeography(ids => {
      if (ids && !ids.some(id => related.has(id))) return;
      geographyPending.current = true;
      setUpdating(true);
      schedule();
    });
    return () => {
      unsubscribe();
      requestGeography.current = () => {};
      if (geographyTimer.current !== null) clearTimeout(geographyTimer.current);
      geographyTimer.current = null;
    };
  }, [factionTab, timelapseMode, subscribeGeography, myFactionId, diplomacy.protectorates, loadFactionDetail]);

  const prevFactionIdRef = useRef<number>(-1);
  const prevRefreshSeqRef = useRef<number>(refreshSeq);
  const prevPointsRef = useRef(pointRefreshSeq);
  const prevProtTributeKeyRef = useRef(myProtectorateTributeKey);
  useEffect(() => {
    const pointsChanged = prevPointsRef.current !== pointRefreshSeq;
    prevPointsRef.current = pointRefreshSeq;
    const protTributeChanged = prevProtTributeKeyRef.current !== myProtectorateTributeKey;
    prevProtTributeKeyRef.current = myProtectorateTributeKey;
    if (prevFactionIdRef.current !== myFactionId) {
      prevFactionIdRef.current = myFactionId;
      prevRefreshSeqRef.current = refreshSeq;
      void loadFactionDetail(myFactionId, false);
      return;
    }
    if (prevRefreshSeqRef.current !== refreshSeq || protTributeChanged) {
      prevRefreshSeqRef.current = refreshSeq;
      if (myFactionId > 0) {
        void loadFactionDetail(myFactionId, true);
      }
    } else if (pointsChanged && myFactionId > 0) {
      // 再接続や権限変更は即時に世代を進め、ポイント通知だけは処理中の末尾に集約する。
      setBalancePending(true);
      if (detailRunning.current) pointsPending.current = true;
      else void loadFactionDetail(myFactionId, true);
    }
  }, [loadFactionDetail, myFactionId, refreshSeq, pointRefreshSeq, myProtectorateTributeKey]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      detailGenRef.current++;
    };
  }, []);

  const handleLeave = async () => {
    if (busyRef.current || isPhaseLocked || !user || !detail || detail.id !== myFactionId) return;
    const member = detail.members.find(m => m.user_id === user.id);
    if (!member) return;
    if (!window.confirm(`「${user.username}」が勢力「${detail.name}」から脱退しますか？\nこの勢力での塗り記録と自動塗り対象は削除され、再加入しても戻りません。`)) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await api.leaveFaction(myFactionId, user, user.username, detail.name, member.joined_gen);
      onToast('勢力から脱退しました', 'info');
      await onRefresh();
    } catch (err) {
      onToast((err as Error).message, 'error');
      if ((err instanceof ApiError && [401, 409].includes(err.status)) || !user.logout_id) {
        if (mountedRef.current) await loadFactionDetail(myFactionId, true).catch(() => {});
        await onRefresh().catch(() => {});
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const handleDissolve = async () => {
    if (busyRef.current || isPhaseLocked || !user || !myFactionId || !isLeader) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await api.dissolveFaction(myFactionId, user);
      if (mountedRef.current) {
        setConfirmDissolve(false);
      }
      onToast('勢力を解散しました', 'info');
      await onRefresh();
    } catch (err) {
      onToast((err as Error).message, 'error');
      if (isActorChangedError(err)) {
        setConfirmDissolve(false);
        void onRefresh().catch(() => {});
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const handleUpdateFactionSettings = async (
    settings: FactionSettingsUpdate
  ): Promise<boolean> => {
    if (busyRef.current || isPhaseLocked || !user || !myFactionId) return false;
    busyRef.current = true;
    setBusy(true);
    try {
      try {
        await api.updateFactionSettings(myFactionId, settings, user);
        onToast(
          settings.color_id !== undefined ? '勢力カラーを変更しました' : '勢力設定を更新しました',
          'success'
        );
      } catch (err) {
        onToast((err as Error).message, 'error');
        if (isActorChangedError(err)) void onRefresh().catch(() => {});
        return false;
      }
      try {
        if (mountedRef.current) await loadFactionDetail(myFactionId, true);
        await onRefresh();
      } catch {
        // 操作成功後の再取得失敗は操作失敗として扱わない
      }
      return true;
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const handleDetailNameUpdated = useCallback((factionId: number, nextName: string) => {
    setDetail((prev) => (prev && prev.id === factionId ? { ...prev, name: nextName } : prev));
  }, []);

  useEffect(() => {
    if (canOpenTabWithPerms(initialTab, tabPermsRef.current)) {
      setFactionTab(initialTab);
    }
  }, [initialTab]);

  const [lostCessionAccess, setLostCessionAccess] = useState<string | null>(null);
  const viewerKey = user ? JSON.stringify([user.id, user.logout_id, user.faction_id]) : null;
  // 役職・権限を失った場合に権限限定タブが開かれたまま空表示にならないよう戻す
  useEffect(() => {
    if (
      (factionTab === 'color' && !isLeader) ||
      (factionTab === 'war' && !canManageWar) ||
      (factionTab === 'cession' && !canManageCession)
    ) {
      if (factionTab === 'cession' && cessionResponseId != null) setLostCessionAccess(viewerKey);
      setFactionTab('policy');
    } else if (canManageCession || factionTab !== 'policy' || lostCessionAccess !== viewerKey) {
      setLostCessionAccess(null);
    }
  }, [isLeader, canManageWar, canManageCession, factionTab, cessionResponseId, viewerKey, lostCessionAccess]);

  const fMap = new Map(factions.map((f) => [f.id, f]));
  const myFactionSummary = fMap.get(myFactionId) ?? null;
  const otherFactionsCount = factions.filter((f) => f.id !== myFactionId).length;

  const myWars = diplomacy.wars.filter(
    (w) => w.faction_a === myFactionId || w.faction_b === myFactionId
  );
  const myTruces = (diplomacy.truces ?? []).filter(
    (t) => t.faction_a === myFactionId || t.faction_b === myFactionId
  );
  const incomingProposals = diplomacy.ceasefire_proposals.filter(
    (p) => p.to_faction_id === myFactionId
  );
  const pending = canManageWar && !isPhaseLocked ? pendingDiplomacy(diplomacy, myFactionId) : null;
  const allianceCount = (pending?.invites ?? 0) +
    (!isPhaseLocked && (isLeader || isVice) ? incomingAllianceRequests(diplomacy, myFactionId).length : 0);
  const protectorateCount =
    !isPhaseLocked && (isLeader || isVice)
      ? incomingProtectorateProposals(diplomacy, myFactionId).length
      : 0;
  const warActions = pending ? incomingProposals.length + pending.campaigns.length : 0;
  const outgoingProposals = diplomacy.ceasefire_proposals.filter(
    (p) => p.from_faction_id === myFactionId
  );
  const allCessions = diplomacy.cession_proposals ?? [];
  const incomingCessions = allCessions.filter((p) => isIncomingCessionForFaction(p, myFactionId));
  const outgoingCessions = allCessions.filter((p) => isOutgoingCessionForFaction(p, myFactionId));
  const incomingPointCount =
    !isPhaseLocked && (isLeader || isVice)
      ? (diplomacy.point_proposals ?? []).filter((p) => p.from_faction_id === myFactionId).length
      : 0;

  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div
        ref={cardRef}
        class="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="faction-modal-title"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="faction-modal-title">勢力管理</h2>
          <button class="btn btn-sm btn-exit" onClick={onClose}>
            閉じる
          </button>
        </div>

        {lostCessionAccess && lostCessionAccess === viewerKey && (
          <div role="alert">割譲の操作権限が変更されました。勢力主または副主に確認してください。</div>
        )}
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
              ? '現在は凍結（結果発表）フェーズのため、勢力の設立・参加・脱退・設定変更・停戦・領土割譲などの操作はできません。'
              : '現在は準備フェーズのため、勢力の設立・参加・脱退・設定変更・停戦・領土割譲などの操作はできません（開催開始後に利用できます）。'}
          </div>
        )}

        {!user && (
          <p style={{ color: 'var(--text-muted)', fontSize: '13px' }}>
            勢力の設立・参加にはログインが必要です。
          </p>
        )}

        {user && myFactionId > 0 && (!detail || detail.id !== myFactionId) && (
          <div style={{ padding: '16px 0', fontSize: '13px', color: 'var(--text-muted)' }}>
            {/* 初回マウント時や勢力切替直後にエラー表示が一瞬フラッシュするのを防ぐため detailError の有無で分岐 */}
            {detailLoading || !detailError ? (
              '勢力情報を読み込み中...'
            ) : (
              <div style={{ display: 'flex', alignItems: 'center', gap: '10px', flexWrap: 'wrap' }}>
                <span style={{ color: '#fca5a5' }}>
                  {detailError}
                </span>
                <button
                  type="button"
                  class="btn btn-sm"
                  onClick={() => void loadFactionDetail(myFactionId)}
                >
                  再試行
                </button>
              </div>
            )}
          </div>
        )}

        {updating && factionTab === 'points' && detail?.id === myFactionId &&
          <small role="status">収支を更新中…</small>}
        {user && myFactionId > 0 && detail && detail.id === myFactionId && (
          <div>
            {detailError && (
              <div role="alert" style={{ color: '#fcd34d', marginBottom: '10px' }}>
                更新できなかったため、前回取得した勢力情報を表示しています。{detailError}
                <button type="button" class="btn btn-sm" onClick={() => void loadFactionDetail(myFactionId, true)}>
                  再試行
                </button>
              </div>
            )}
            <div
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                gap: '10px',
                padding: '10px 12px',
                background: 'rgba(15,23,42,0.7)',
                borderRadius: '10px',
                border: '1px solid var(--border-glass)',
              }}
            >
              <div style={{ minWidth: 0, flex: 1 }}>
                <div
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    gap: '6px',
                    minWidth: 0,
                    fontSize: '16px',
                    fontWeight: 700,
                  }}
                >
                  <span
                    class="color-dot"
                    style={{ background: PALETTE_HEX[detail.color_id], flexShrink: 0, marginRight: 0 }}
                  />
                  <span style={{ overflowWrap: 'anywhere', wordBreak: 'break-word' }}>
                    {detail.name}
                  </span>
                </div>
                <div style={{ fontSize: '12px', color: 'var(--text-muted)', marginTop: '4px' }}>
                  領土: {detail.territory_count.toLocaleString()} / 中核:{' '}
                  {detail.core_count.toLocaleString()} / 初期中核残り:{' '}
                  {Math.max(0, initialCoreQuota - detail.initial_core_used)} マス
                </div>
                {(() => {
                  if (balancePending) return <small role="status">{detailError ? 'ポイント残高は未確認です' : 'ポイント残高を更新中…'}</small>;
                  const pts = detail.points ?? 0;
                  const net = detail.settlement_net ?? 0;
                  const interval =
                    detail.point_settlement_interval_ticks ??
                    pointSettlementIntervalTicks ??
                    DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS;
                  const isDeficit = Boolean(detail.ap_refill_halved) || pts < 0;
                  return (
                    <div
                      style={{ fontSize: '12px', color: 'var(--text-muted)', marginTop: '2px', display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}
                      title={`残高 ${pts.toLocaleString()}${pointUnit} / 純増減 ${net > 0 ? '+' : ''}${net.toLocaleString()}${pointUnit}`}
                    >
                      <span style={isDeficit ? { color: '#fca5a5', fontWeight: 600 } : undefined}>
                        ポイント: {formatPointsShort(pts)}
                        {pointUnit}（{formatPointsSigned(net)}
                        {pointUnit}/{interval}T）
                      </span>
                      {isDeficit && (
                        <span
                          class="mini-badge"
                          style={{
                            background: 'rgba(220, 38, 38, 0.25)',
                            color: '#fca5a5',
                            border: '1px solid rgba(248, 113, 113, 0.5)',
                          }}
                        >
                          赤字: AP補充半減中
                        </span>
                      )}
                    </div>
                  );
                })()}
                {(detail.protection_remaining_ticks ?? 0) > 0 && (
                  <div style={{ marginTop: '6px' }}>
                    <span
                      class="mini-badge badge-protection"
                      title="設立後の保護期間中は他勢力から攻撃されません（開戦・参戦で即時解除）"
                    >
                      保護期間中 残{detail.protection_remaining_ticks} Tick
                    </span>
                  </div>
                )}
              </div>
              <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', flexShrink: 0, justifyContent: 'flex-end' }}>
                {(isLeader || isVice) && onStartAbandonEdit && (
                  <button
                    type="button"
                    class="btn btn-sm"
                    disabled={
                      busy ||
                      isPhaseLocked ||
                      timelapseMode ||
                      detail.territory_count <= detail.core_count
                    }
                    title={
                      timelapseMode
                        ? 'タイムラプス再生中は放棄範囲を選択できません'
                        : detail.territory_count <= detail.core_count
                          ? '放棄できる占領地（非中核マス）がありません'
                          : 'マップ上で放棄する占領地を選択します'
                    }
                    onClick={onStartAbandonEdit}
                  >
                    占領地を放棄
                  </button>
                )}
                {isLeader ? (
                  <button
                    type="button"
                    class="btn btn-danger btn-sm"
                    style={{ flexShrink: 0 }}
                    disabled={busy || isPhaseLocked}
                    onClick={() => setConfirmDissolve((v) => !v)}
                  >
                    解散
                  </button>
                ) : (
                  <>
                    <button
                      type="button"
                      class={`btn btn-sm ${secedeOpen ? 'btn-primary' : ''}`}
                      disabled={busy || isPhaseLocked}
                      onClick={() => setSecedeOpen((v) => !v)}
                      title="自分が塗ったマスをもって新しい勢力として分離独立します"
                    >
                      分離独立
                    </button>
                    <button
                      type="button"
                      class="btn btn-danger btn-sm"
                      disabled={busy || isPhaseLocked}
                      onClick={handleLeave}
                    >
                      脱退
                    </button>
                  </>
                )}
              </div>
            </div>

            {!isLeader && secedeOpen && (
              <FactionSecessionPanel
                userId={user?.id}
                myFactionId={myFactionId}
                factions={factions}
                refreshSeq={refreshSeq + pointRefreshSeq}
                maxNameLen={maxNameLen}
                isPhaseLocked={isPhaseLocked}
                busy={busy}
                busyRef={busyRef}
                mountedRef={mountedRef}
                setBusy={setBusy}
                onClose={() => setSecedeOpen(false)}
                onRefresh={onRefresh}
                onToast={onToast}
              />
            )}

            {isLeader && detail.members.length > 1 && (
              <div class="field-hint" style={{ marginTop: '6px' }}>
                ※ 勢力主は直接脱退できません。脱退するには「メンバー・役職」タブから他のメンバーへ勢力主を移譲してください。
              </div>
            )}

            {isLeader && confirmDissolve && (
              <div
                class="notif-inline-box"
                style={{
                  marginTop: '10px',
                  borderColor: 'rgba(239, 68, 68, 0.45)',
                  background: 'rgba(127, 29, 29, 0.22)',
                }}
              >
                <div style={{ fontWeight: 700, fontSize: '13px', color: '#fecaca', marginBottom: '4px' }}>
                  勢力「{detail.name}」を解散しますか？
                </div>
                <div style={{ fontSize: '12px', color: 'var(--text-main)', marginBottom: '6px' }}>
                  現在 領土 <strong>{detail.territory_count.toLocaleString()}</strong> マス（中核{' '}
                  <strong>{detail.core_count.toLocaleString()}</strong> マス）・メンバー{' '}
                  <strong>{detail.members.length}</strong> 人 が所属しています。
                  解散すると全領土は空き地に戻り、メンバー全員が無所属になります（取り消し不可）。
                </div>
                {myWars.length > 0 && (
                  <div style={{ fontSize: '12px', color: '#fcd34d', marginBottom: '6px' }}>
                    ※ 現在 {warCount(myWars, diplomacy.campaigns)} 件の戦争中です。解散すると全領土が空き地に戻り、戦争状態も終了します。
                  </div>
                )}
                <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                  <button
                    type="button"
                    class="btn btn-danger btn-sm"
                    disabled={busy || isPhaseLocked}
                    onClick={() => void handleDissolve()}
                  >
                    解散を実行する
                  </button>
                  <button
                    type="button"
                    class="btn btn-sm"
                    disabled={busy}
                    onClick={() => setConfirmDissolve(false)}
                  >
                    キャンセル
                  </button>
                </div>
              </div>
            )}

            <div class="help-tabs" style={{ marginTop: '12px' }}>
              <button
                type="button"
                class={`btn btn-sm ${factionTab === 'policy' ? 'btn-primary' : ''}`}
                onClick={() => setFactionTab('policy')}
              >
                方針・設定
              </button>
              {isLeader && (
                <button
                  type="button"
                  class={`btn btn-sm ${factionTab === 'color' ? 'btn-primary' : ''}`}
                  onClick={() => setFactionTab('color')}
                >
                  勢力色
                </button>
              )}
              <button
                type="button"
                class={`btn btn-sm ${factionTab === 'members' ? 'btn-primary' : ''}`}
                onClick={() => setFactionTab('members')}
              >
                メンバー・役職 ({detail.members.length})
                {user.permissions.can_manage_members &&
                  (user.incoming_join_requests?.length ?? 0) > 0 && (
                    <span class="nav-badge" style={{ marginLeft: '6px' }}>
                      {user.incoming_join_requests.length}
                    </span>
                  )}
              </button>
              <button
                type="button"
                class={`btn btn-sm ${factionTab === 'points' ? 'btn-primary' : ''}`}
                onClick={() => setFactionTab('points')}
              >
                ポイント
                {incomingPointCount > 0 && (
                  <span class="nav-badge" style={{ marginLeft: '6px' }}>
                    {incomingPointCount}
                  </span>
                )}
              </button>
              <button type="button" class={`btn btn-sm ${factionTab === 'alliance' ? 'btn-primary' : ''}`}
                onClick={() => setFactionTab('alliance')}>同盟
                {allianceCount > 0 && <span class="nav-badge">{allianceCount}</span>}
              </button>
              <button type="button" class={`btn btn-sm ${factionTab === 'protectorate' ? 'btn-primary' : ''}`}
                onClick={() => setFactionTab('protectorate')}>保護国
                {protectorateCount > 0 && <span class="nav-badge">{protectorateCount}</span>}
              </button>
              {canManageWar && (
                <button
                  type="button"
                  class={`btn btn-sm ${factionTab === 'war' ? 'btn-primary' : ''}`}
                  onClick={() => setFactionTab('war')}
                >
                  戦争・停戦
                  {warActions > 0 && (
                    <span class="nav-badge" style={{ marginLeft: '6px' }}>
                      {warActions}
                    </span>
                  )}
                </button>
              )}
              {canManageCession && (
                <button
                  type="button"
                  class={`btn btn-sm ${factionTab === 'cession' ? 'btn-primary' : ''}`}
                  onClick={() => setFactionTab('cession')}
                >
                  領土割譲
                  {incomingCessions.length > 0 && (
                    <span class="nav-badge" style={{ marginLeft: '6px' }}>
                      {incomingCessions.length}
                    </span>
                  )}
                </button>
              )}
            </div>

            {factionTab === 'policy' && (
              <FactionPolicyTab
                actor={user}
                detail={detail}
                myFactionId={myFactionId}
                isLeader={isLeader}
                canEditPerms={canEditPerms}
                maxNameLen={maxNameLen}
                isPhaseLocked={isPhaseLocked}
                busy={busy}
                busyRef={busyRef}
                mountedRef={mountedRef}
                setBusy={setBusy}
                onDetailNameUpdated={handleDetailNameUpdated}
                onReloadDetail={loadFactionDetail}
                onRefresh={onRefresh}
                onUpdateFactionSettings={handleUpdateFactionSettings}
                onToast={onToast}
              />
            )}

            {factionTab === 'color' && isLeader && (
              <div class="form-field" style={{ marginTop: '10px' }}>
                <label>
                  勢力カラー変更（他勢力と重複不可）:{' '}
                  <span
                    class="color-dot"
                    style={{ background: PALETTE_HEX[detail.color_id] }}
                  />
                  ID #{detail.color_id}
                </label>
                <div class="field-hint" style={{ marginBottom: '8px' }}>
                  勢力カラーを変更すると、独自に色変更（マス色変更）していない自勢力マスも新しい勢力色に自動で切り替わります。
                </div>
                <ColorPaletteGrid
                  compact
                  selectedColorId={detail.color_id}
                  // 自勢力を除外して他勢力の使用色を判定し、リスト更新遅延による旧色の誤ブロックを防ぐ
                  usedColors={new Set(factions.filter((f) => f.id !== detail.id).map((f) => f.color_id))}
                  usedLabel="他勢力が使用中"
                  disabled={busy || isPhaseLocked}
                  onSelect={(idx) => {
                    if (idx === detail.color_id) return;
                    void handleUpdateFactionSettings({
                      color_id: idx,
                    });
                  }}
                />
              </div>
            )}

            {factionTab === 'members' && (
              <FactionMembersTab
                user={user}
                detail={detail}
                myFactionId={myFactionId}
                isLeader={isLeader}
                canEditPerms={canEditPerms}
                isPhaseLocked={isPhaseLocked}
                busy={busy}
                busyRef={busyRef}
                mountedRef={mountedRef}
                setBusy={setBusy}
                onReloadDetail={loadFactionDetail}
                onRefresh={onRefresh}
                onJoinRequestResolved={onJoinRequestResolved}
                onToast={onToast}
              />
            )}

            {factionTab === 'points' && (
              <div hidden={balancePending}>
              <FactionPointsPanel
                isPointsOwnerCurrent={isPointsOwnerCurrent}
                actor={user}
                detail={detail}
                factions={factions}
                diplomacy={diplomacy}
                myFactionId={myFactionId}
                seasonId={seasonId}
                canManage={isLeader || isVice}
                pointUnit={pointUnit}
                pointApDistributionCost={pointApDistributionCost}
                pointApDistributionTicks={pointApDistributionTicks}
                apRefillMin={apRefillMin}
                apRefillMax={apRefillMax}
                pointApGrantCooldownTicks={pointApGrantCooldownTicks}
                pointSettlementIntervalTicks={pointSettlementIntervalTicks}
                nextPointSettlementInTicks={nextPointSettlementInTicks}
                onRefreshHistory={onRefreshHistory}
                pendingDistributionOpRef={pendingDistributionOpRef}
                isPhaseLocked={isPhaseLocked}
                busy={busy}
                busyRef={busyRef}
                mountedRef={mountedRef}
                setBusy={setBusy}
                onReloadDetail={loadFactionDetail}
                onRefresh={onRefresh}
                onToast={onToast}
              />
              </div>
            )}

            {factionTab === 'alliance' && (
              <AlliancePanel diplomacy={diplomacy} factions={factions} fid={myFactionId}
                logoutId={user?.logout_id}
                manage={canManageWar} locked={busy || isPhaseLocked} maxNameLen={configuredMaxNameLen}
                onRefresh={refreshAlliance ?? onRefresh} onToast={onToast} />
            )}
            {factionTab === 'protectorate' && (
              <ProtectoratePanel
                diplomacy={diplomacy}
                factions={factions}
                myFactionId={myFactionId}
                canManage={isLeader || isVice}
                locked={busy || isPhaseLocked}
                actor={{ faction_id: myFactionId, logout_id: user?.logout_id }}
                boardSyncSeq={boardSyncSeq}
                subscribeGeography={subscribeGeography}
                onRefresh={onRefresh}
                onToast={onToast}
              />
            )}
            {factionTab === 'war' && canManageWar && (
              <>
              <p class="muted-note">
                新しい停戦提案の回答期限は {ceasefireProposalTicks} Tick 後です。承認すると提案から
                {ceasefireProposalTicks + ceasefireGraceTicks} Tick 後に発効します。承認後は取り消せず、発効まで交戦が続きます。
              </p>
              <Campaigns pointUnit={pointUnit} onInspectJointCeasefire={onInspectJointCeasefire} onPropose={onOpenCeasefireModal} diplomacy={diplomacy} actor={user} locked={busy || isPhaseLocked} onRefresh={onRefresh} onToast={onToast} />
              <FactionWarTab
                actor={user}
                myFactionId={myFactionId}
                myFactionSummary={myFactionSummary}
                factionMap={fMap}
                myWars={myWars}
                myTruces={myTruces}
                incomingProposals={incomingProposals}
                outgoingProposals={outgoingProposals}
                ceasefireSchedules={diplomacy.ceasefire_schedules}
                ceasefireDurationTicks={ceasefireDurationTicks}
                pointUnit={pointUnit}
                isPhaseLocked={isPhaseLocked}
                wsConnected={wsConnected}
                busy={busy}
                busyRef={busyRef}
                mountedRef={mountedRef}
                setBusy={setBusy}
                onRefresh={onRefresh}
                onOpenCeasefireModal={onOpenCeasefireModal}
                onCounterCeasefire={onCounterCeasefire}
                onInspectCeasefire={onInspectCeasefire}
                onInspectScheduledCeasefire={onInspectScheduledCeasefire}
                onCeasefireAcceptStart={onCeasefireAcceptStart}
                onCeasefireAcceptCancel={onCeasefireAcceptCancel}
                onCeasefireAcceptConfirmed={onCeasefireAcceptConfirmed}
                onCeasefireResponded={onCeasefireResponded}
                onToast={onToast}
              />
              </>
            )}

            {factionTab === 'cession' && canManageCession && (
              <FactionCessionTab
                myFactionSummary={myFactionSummary}
                otherFactionsCount={otherFactionsCount}
                factionMap={fMap}
                incomingCessions={incomingCessions}
                outgoingCessions={outgoingCessions}
                isLeader={isLeader}
                isVice={isVice}
                busy={busy}
                isPhaseLocked={isPhaseLocked}
                onStartCessionEdit={onStartCessionEdit}
                timelapseMode={timelapseMode}
                cessionBusy={cessionBusy}
                cessionResponseId={cessionResponseId}
                cessionFeedback={cessionFeedback}
                onInspectCession={onInspectCession}
                onCancelCessionPreview={onCancelCessionPreview}
                onRequestRespondCession={onRequestRespondCession}
                onCancelCession={onCancelCession}
              />
            )}
          </div>
        )}

        {user && myFactionId === 0 && (
          <FactionCreateJoinView
            user={user}
            factions={factions}
            isPreparation={isPreparation}
            isPhaseLocked={isPhaseLocked}
            maxNameLen={maxNameLen}
            initialCoreQuota={initialCoreQuota}
            factionProtectionTicks={factionProtectionTicks}
            spawnCell={spawnCell}
            claimCost={claimCost}
            initialDraft={initialDraft}
            busy={busy}
            busyRef={busyRef}
            mountedRef={mountedRef}
            setBusy={setBusy}
            onStartPickSpawnCell={onStartPickSpawnCell}
            timelapseMode={timelapseMode}
            onCaptureFactionCreateSelection={onCaptureFactionCreateSelection}
            onFactionCreated={onFactionCreated}
            onRefresh={onRefresh}
            onToast={onToast}
          />
        )}
      </div>
    </div>
  );
}
