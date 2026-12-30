import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { api, ApiError } from '../../shared/api';
import {
  collectAllCeasefireDetailSpans,
  extractCeasefireDetailCessions,
  MAX_CEASEFIRE_RELEASE_TERMS,
  releasePairKey,
} from '../../shared/ceasefireTerms';
import { MAX_CESSION_SPANS } from '../../shared/cession';
import type {
  CeasefireProposal,
  CeasefireProposalDetail,
  AllianceTermInput,
  CeasefireTermInput,
  CessionDirection,
  CessionSpan,
  DiplomacyState,
  FactionSummary,
  SeasonPhase,
  UserProfile,
} from '../../shared/protocol';
import type { GameModalKind } from '../GameModalsHost';
import type { CeasefireCessionPickContext, CeasefireCessionPickResult } from './useCessionController';
import type { AddToastFn, RefBox } from './useNotificationController';

export interface CeasefireCessionDraft {
  lostCount?: number;
  spans: CessionSpan[];
  cellCount: number;
  coreCount: number;
  bbox: [number, number, number, number] | null;
}

export type CeasefireProtectorateChoice = 'none' | 'demand_target' | 'offer_self';
export type CeasefirePointTransferChoice = 'none' | 'demand' | 'offer';

export interface CeasefireTermsModalDraft {
  conference?: boolean;
  targetFactionId: number;
  counterProposalId: number | null;
  jointWarId?: number;
  expectedWar?: [number | null, string];
  returnModal: GameModalKind;
  offerCession: CeasefireCessionDraft | null;
  requestCession: CeasefireCessionDraft | null;
  protectorateChoice: CeasefireProtectorateChoice;
  allianceTerms?: AllianceTermInput[];
  releaseKeys: string[];
  pointTransferChoice: CeasefirePointTransferChoice;
  pointTransferAmount: string;
  effectiveInTicks: number;
}

export interface UseCeasefireTermsControllerParams {
  stateRef: RefBox<{
    user: UserProfile | null;
    diplomacy: DiplomacyState;
  }>;
  user: UserProfile | null;
  diplomacy: DiplomacyState;
  modal?: GameModalKind;
  boardSyncSeq?: number;
  factionMapRef: RefBox<Map<number, FactionSummary>>;
  seasonPhase: SeasonPhase;
  ceasefireProposalTicks: number;
  ceasefireGraceTicks: number;
  unmountedRef: RefBox<boolean>;
  timelapseModeRef: RefBox<boolean>;
  autoPaintEditActiveRef: RefBox<boolean>;
  exitAutoPaintEditMode: (restoreModal: boolean) => void;
  exitMultiSelectModeRef: RefBox<() => void>;
  resetCessionState: () => void;
  startCeasefireCessionPick: (
    ctx: CeasefireCessionPickContext,
    initialSpans?: ReadonlyArray<CessionSpan>
  ) => void;
  focusLogAreaSpansRef: RefBox<(spans: ReadonlyArray<CessionSpan>) => boolean>;
  focusFactionRef: RefBox<(factionId: number) => void>;
  forceRefreshMetadataRef: RefBox<() => Promise<void>>;
  setModal: (next: GameModalKind) => void;
  setPinnedFactionId: (fid: number) => void;
  setSelectedCell: (cell: { x: number; y: number } | null) => void;
  selectedInfoRef: RefBox<unknown>;
  notifyInspectListeners: () => void;
  requestOverlayRedraw: () => void;
  addToast: AddToastFn;
}

function sameViewer(
  a: Pick<UserProfile, 'id' | 'faction_id' | 'logout_id'> | null,
  b: Pick<UserProfile, 'id' | 'faction_id' | 'logout_id'> | null
): boolean {
  return !!a && !!b && a.id === b.id && a.faction_id === b.faction_id && a.logout_id === b.logout_id;
}

/** 停戦条件提示モーダル・逆提案ドラフト・2方向マッププレビューを一元管理するフック */
export function useCeasefireTermsController({
  stateRef,
  user,
  diplomacy,
  modal,
  boardSyncSeq = 0,
  factionMapRef,
  seasonPhase,
  ceasefireProposalTicks,
  ceasefireGraceTicks,
  unmountedRef,
  timelapseModeRef,
  autoPaintEditActiveRef,
  exitAutoPaintEditMode,
  exitMultiSelectModeRef,
  resetCessionState,
  startCeasefireCessionPick,
  focusLogAreaSpansRef,
  focusFactionRef,
  forceRefreshMetadataRef,
  setModal,
  setPinnedFactionId,
  setSelectedCell,
  selectedInfoRef,
  notifyInspectListeners,
  requestOverlayRedraw,
  addToast,
}: UseCeasefireTermsControllerParams) {
  const [ceasefireModalDraft, setCeasefireModalDraft] =
    useState<CeasefireTermsModalDraft | null>(null);
  const ceasefireModalDraftRef = useRef<CeasefireTermsModalDraft | null>(null);
  ceasefireModalDraftRef.current = ceasefireModalDraft;

  const [pickingCessionForDraft, setPickingCessionForDraft] = useState<boolean>(false);
  const pickingCessionForDraftRef = useRef<boolean>(false);
  pickingCessionForDraftRef.current = pickingCessionForDraft;

  const [ceasefirePreview, setCeasefirePreview] = useState<CeasefireProposalDetail | null>(null);
  const ceasefirePreviewRef = useRef<CeasefireProposalDetail | null>(null);
  ceasefirePreviewRef.current = ceasefirePreview;

  const [ceasefireTermsBusy, setCeasefireTermsBusy] = useState<boolean>(false);
  const ceasefireTermsBusyRef = useRef<boolean>(false);
  // 草稿を閉じても、送信の finally まで通信の所有権は維持する。
  const operationRef = useRef(0);
  const beginOperation = useCallback(() => {
    ceasefireTermsBusyRef.current = true;
    setCeasefireTermsBusy(true);
    return ++operationRef.current;
  }, []);
  const finishOperation = useCallback((operation: number) => {
    if (operation !== operationRef.current) return;
    ceasefireTermsBusyRef.current = false;
    if (!unmountedRef.current) setCeasefireTermsBusy(false);
  }, [unmountedRef]);

  // 自動再取得では維持し、別の閲覧操作（同じ提案の再表示を含む）ごとに入れ替える。
  const previewSession = useRef({ current: false });
  const fetchGenRef = useRef<number>(0);
  const draftGenRef = useRef<number>(0);
  const draftOwnerRef = useRef<Pick<UserProfile, 'id' | 'faction_id' | 'logout_id'> | null>(null);
  const previewRefreshKeyRef = useRef<string | null>(null);

  const screen = useRef(modal);
  screen.current = modal;
  const pendingDetail = useRef<{
    operation: number;
    origin: typeof modal;
    owner: Pick<UserProfile, 'id' | 'faction_id' | 'logout_id'>;
    proposalId?: number;
    jointWarId?: number;
    partner: number;
  } | null>(null);
  const cancelPendingDetail = useCallback((proposalId?: number, from?: number, to?: number) => {
    const p = pendingDetail.current;
    if (!p || (p.jointWarId && (proposalId || from || to)) || (proposalId && proposalId !== p.proposalId)) return;
    if (from && to && !((from === p.partner && to === p.owner.faction_id) ||
        (to === p.partner && from === p.owner.faction_id))) return;
    pendingDetail.current = null;
    fetchGenRef.current++;
    finishOperation(p.operation);
  }, [finishOperation]);

  const isPendingValid = (d: DiplomacyState, viewer: UserProfile | null) => {
    const p = pendingDetail.current;
    if (!p || p.origin !== screen.current || !sameViewer(p.owner, viewer)) return false;
    const pair = (a: number, b: number) =>
      (a === p.partner && b === p.owner.faction_id) || (b === p.partner && a === p.owner.faction_id);
    if (p.jointWarId != null) {
      const c = d.campaigns?.find(c => c.id === p.jointWarId);
      return p.proposalId == null
        ? c?.schedules?.some(q => pair(q.from, q.to))
        : c?.offers.some(q => q.id === p.proposalId && pair(q.from, q.to));
    }
    return p.proposalId !== undefined
      ? d.ceasefire_proposals.some(q => q.id === p.proposalId && pair(q.from_faction_id, q.to_faction_id))
      : d.ceasefire_schedules?.some(q => pair(q.sender, q.recipient));
  };
  useEffect(() => {
    if (!isPendingValid(diplomacy, user)) cancelPendingDetail();
  }, [modal, diplomacy, user, cancelPendingDetail]);

  const closeCeasefirePreview = useCallback(() => {
    previewSession.current = { current: false };
    fetchGenRef.current += 1;
    previewRefreshKeyRef.current = null;
    if (ceasefirePreviewRef.current !== null) {
      ceasefirePreviewRef.current = null;
      setCeasefirePreview(null);
      requestOverlayRedraw();
    }
  }, [requestOverlayRedraw]);

  const capturePreviewAction = (id: number) => {
    const viewer = stateRef.current.user;
    const owner = viewer && { id: viewer.id, faction_id: viewer.faction_id, logout_id: viewer.logout_id };
    const session = previewSession.current;
    const original = ceasefirePreviewRef.current;
    const current = () => !unmountedRef.current && previewSession.current === session &&
      sameViewer(owner, stateRef.current.user) && ceasefirePreviewRef.current?.id === id &&
      !ceasefirePreviewRef.current.is_scheduled;
    return {
      // 409 は同一 Tick のルール変更でも返る。表示を切り替えた後の応答は捨てる。
      reloadJoint: async () => {
        if (!current() || !original?.jointWarId || !owner) return;
        const gen = ++fetchGenRef.current;
        const partner = original.from_faction_id === owner.faction_id
          ? original.to_faction_id : original.from_faction_id;
        try {
          const detail = await api.getJointCeasefire(original.jointWarId, partner, id);
          if (current() && gen === fetchGenRef.current && detail.id === id &&
              detail.jointWarId === original.jointWarId && detail.from_faction_id === original.from_faction_id &&
              detail.to_faction_id === original.to_faction_id) refreshPendingPreview(detail);
        } catch (err) {
          if (current() && gen === fetchGenRef.current) {
            closeCeasefirePreview();
            addToast(err instanceof Error ? err.message : '停戦条件の再確認に失敗しました', 'error');
          }
        }
      },
      busyRef: session,
      current,
      close: () => { if (current()) closeCeasefirePreview(); },
      refresh: (detail: CeasefireProposalDetail) => { if (current()) refreshPendingPreview(detail); },
    };
  };

  const refreshPendingPreview = useCallback((detail: CeasefireProposalDetail) => {
    const current = ceasefirePreviewRef.current;
    if (!current || current.is_scheduled || current.id !== detail.id) return;
    fetchGenRef.current++;
    ceasefirePreviewRef.current = detail;
    setCeasefirePreview(detail);
    requestOverlayRedraw();
  }, [requestOverlayRedraw]);

  const closeCeasefireModal = useCallback(
    (restoreReturnModal = true) => {
      draftGenRef.current += 1;
      const cur = ceasefireModalDraftRef.current;
      draftOwnerRef.current = null;
      pickingCessionForDraftRef.current = false;
      setPickingCessionForDraft(false);
      ceasefireModalDraftRef.current = null;
      setCeasefireModalDraft(null);
      if (restoreReturnModal && cur?.returnModal) {
        setModal(cur.returnModal);
      }
    },
    [setModal]
  );

  const resetCeasefireTermsState = useCallback(() => {
    pendingDetail.current = null;
    previewSession.current = { current: false };
    finishOperation(++operationRef.current);
    fetchGenRef.current += 1;
    draftGenRef.current += 1;
    previewRefreshKeyRef.current = null;
    draftOwnerRef.current = null;
    pickingCessionForDraftRef.current = false;
    setPickingCessionForDraft(false);
    ceasefireModalDraftRef.current = null;
    setCeasefireModalDraft(null);
    ceasefirePreviewRef.current = null;
    setCeasefirePreview(null);
    requestOverlayRedraw();
  }, [requestOverlayRedraw]);

  // 認証喪失・勢力変更・フェーズロック時はドラフト・プレビューを安全にリセットする
  useEffect(() => {
    const myFid = user?.faction_id ?? 0;
    const canCf = Boolean(user && myFid > 0 && user.permissions.can_ceasefire);
    if (ceasefireModalDraft) {
      if (
        !sameViewer(draftOwnerRef.current, user) ||
        !canCf ||
        seasonPhase !== 'active'
      ) {
        draftOwnerRef.current = null;
        pickingCessionForDraftRef.current = false;
        setPickingCessionForDraft(false);
        ceasefireModalDraftRef.current = null;
        setCeasefireModalDraft(null);
      }
    }
    if (ceasefirePreview) {
      if (
        !user ||
        myFid <= 0 ||
        (myFid !== ceasefirePreview.from_faction_id && myFid !== ceasefirePreview.to_faction_id)
      ) {
        ceasefirePreviewRef.current = null;
        setCeasefirePreview(null);
        requestOverlayRedraw();
      }
    }
  }, [ceasefireModalDraft, ceasefirePreview, requestOverlayRedraw, seasonPhase, user]);

  // 外交一覧から消えた提案・予定のプレビューを自動で閉じる（条件不成立で交戦継続中でも閉じる）
  useEffect(() => {
    const preview = ceasefirePreviewRef.current;
    if (!preview) return;
    if (preview.jointWarId != null) {
      const c = diplomacy.campaigns?.find(c => c.id === preview.jointWarId);
      const exists = preview.is_scheduled
        ? c?.schedules?.some(q => q.from === preview.from_faction_id && q.to === preview.to_faction_id)
        : c?.offers.some(q => q.id === preview.id);
      if (!exists) closeCeasefirePreview();
      return;
    }
    if (preview.is_scheduled) {
      const stillExists = (diplomacy.ceasefire_schedules ?? []).some(
        (s) =>
          (s.sender === preview.from_faction_id && s.recipient === preview.to_faction_id) ||
          (s.sender === preview.to_faction_id && s.recipient === preview.from_faction_id)
      );
      if (!stillExists) {
        closeCeasefirePreview();
      }
    } else if (preview.id != null) {
      const stillExists = diplomacy.ceasefire_proposals.some((p) => p.id === preview.id);
      if (!stillExists) {
        closeCeasefirePreview();
      }
    }
  }, [closeCeasefirePreview, diplomacy.campaigns, diplomacy.ceasefire_proposals, diplomacy.ceasefire_schedules, diplomacy.wars]);

  // 表示中の詳細を盤面や外交状態に合わせて再取得し、古い応答で上書きしない
  // 個別予約は公開戦線、一括予約は該当戦争の署名範囲の変化で再評価する。
  const previewWarId = ceasefirePreview?.jointWarId ?? (ceasefirePreview && diplomacy.wars.find(w =>
    w.faction_a === Math.min(ceasefirePreview.from_faction_id, ceasefirePreview.to_faction_id) &&
    w.faction_b === Math.max(ceasefirePreview.from_faction_id, ceasefirePreview.to_faction_id)
  )?.war_id);
  const previewRefreshKey = ceasefirePreview
    ? JSON.stringify([
        previewWarId ? diplomacy.campaigns?.find(c => c.id === previewWarId)?.schedules : null,
        boardSyncSeq, diplomacy.clock_ticks, diplomacy.wars.map(w => [
          w.faction_a, w.faction_b, w.war_id, w.war_id === previewWarId && w.effective_in != null,
        ]),
        diplomacy.protectorates?.map(p => [p.id, p.suzerain_faction_id, p.protectorate_faction_id]),
        diplomacy.alliances?.map(a => [a.id, a.members]),
        diplomacy.protectorate_max_subjects, diplomacy.protectorate_rejoin_cooldown_ticks,
        ceasefirePreview.jointWarId ? null : diplomacy.ceasefire_proposals.find(p => p.id === ceasefirePreview.id)?.terms_version,
        diplomacy.protectorate_suzerain_rank_limit, diplomacy.protectorate_rejoin_remaining_ticks,
      ])
    : null;
  useEffect(() => {
    const preview = ceasefirePreviewRef.current;
    if (!preview || !previewRefreshKey) {
      previewRefreshKeyRef.current = null;
      return;
    }
    if (previewRefreshKeyRef.current === null) {
      previewRefreshKeyRef.current = previewRefreshKey;
      return;
    }
    if (previewRefreshKeyRef.current === previewRefreshKey) {
      return;
    }
    previewRefreshKeyRef.current = previewRefreshKey;
    const curUser = stateRef.current.user;
    if (!curUser || curUser.faction_id <= 0 || timelapseModeRef.current) return;
    const owner = {
      id: curUser.id,
      faction_id: curUser.faction_id,
      logout_id: curUser.logout_id,
    };
    const partnerFid =
      preview.from_faction_id === curUser.faction_id
        ? preview.to_faction_id
        : preview.from_faction_id;
    const gen = ++fetchGenRef.current;
    const fetcher = preview.jointWarId != null
      ? () => api.getJointCeasefire(preview.jointWarId!, partnerFid, preview.id ?? undefined)
      : preview.is_scheduled
      ? () => api.getScheduledCeasefire(partnerFid)
      : preview.id != null
        ? () => api.getCeasefireProposal(preview.id!)
        : null;
    if (!fetcher) return;
    void fetcher()
      .then((detail) => {
        if (
          unmountedRef.current ||
          timelapseModeRef.current ||
          gen !== fetchGenRef.current ||
          !sameViewer(owner, stateRef.current.user) ||
          ceasefirePreviewRef.current === null
        ) {
          return;
        }
        ceasefirePreviewRef.current = detail;
        setCeasefirePreview(detail);
        requestOverlayRedraw();
      })
      .catch((err) => {
        if (unmountedRef.current || gen !== fetchGenRef.current) return;
        if (err instanceof ApiError && err.status === 404) {
          closeCeasefirePreview();
        }
      });
  }, [
    closeCeasefirePreview,
    previewRefreshKey,
    requestOverlayRedraw,
    stateRef,
    timelapseModeRef,
    unmountedRef,
  ]);

  function currentWar(d: DiplomacyState, a: number, b: number) {
    return d.wars.find(w => (w.faction_a === a && w.faction_b === b) ||
      (w.faction_a === b && w.faction_b === a));
  }

  const openProposeModal = useCallback(
    (targetFactionId: number, returnModal: GameModalKind = 'faction', jointWarId?: number, conference = false) => {
      const curUser = stateRef.current.user;
      if (!curUser || curUser.faction_id <= 0 || !curUser.permissions.can_ceasefire) {
        addToast('停戦権限がありません', 'error');
        return;
      }
      if (seasonPhase !== 'active') {
        addToast('開催中のみ停戦を提案できます', 'info');
        return;
      }
      closeCeasefirePreview();
      draftGenRef.current += 1;
      draftOwnerRef.current = {
        id: curUser.id,
        faction_id: curUser.faction_id,
        logout_id: curUser.logout_id,
      };
      const war = currentWar(stateRef.current.diplomacy, curUser.faction_id, targetFactionId);
      if (jointWarId == null && !war?.started_at) {
        addToast('交戦情報を更新してから再確認してください', 'error');
        return;
      }
      const draft: CeasefireTermsModalDraft = {
        targetFactionId,
        jointWarId, conference,
        expectedWar: war?.started_at ? [war.war_id ?? null, war.started_at] : undefined,
        counterProposalId: null,
        returnModal,
        offerCession: null,
        requestCession: null,
        protectorateChoice: 'none',
        releaseKeys: [],
        pointTransferChoice: 'none',
        pointTransferAmount: '',
        effectiveInTicks: ceasefireProposalTicks + ceasefireGraceTicks,
      };
      pickingCessionForDraftRef.current = false;
      setPickingCessionForDraft(false);
      ceasefireModalDraftRef.current = draft;
      setCeasefireModalDraft(draft);
      setModal(null);
    },
    [
      addToast,
      ceasefireGraceTicks,
      ceasefireProposalTicks,
      closeCeasefirePreview,
      seasonPhase,
      setModal,
      stateRef,
    ]
  );

  const openCounterModal = useCallback(
    async (
      proposal: Pick<CeasefireProposal, 'id' | 'from_faction_id' | 'to_faction_id' | 'terms'>,
      returnModal: GameModalKind = 'faction'
    ) => {
      if (ceasefireTermsBusyRef.current) return;
      const curUser = stateRef.current.user;
      if (!curUser || curUser.faction_id <= 0 || !curUser.permissions.can_ceasefire) {
        addToast('停戦権限がありません', 'error');
        return;
      }
      if (seasonPhase !== 'active') {
        addToast('開催中のみ逆提案できます', 'info');
        return;
      }
      const myFid = curUser.faction_id;
      const targetFactionId = proposal.from_faction_id;
      const hasCession = Boolean(proposal.terms?.some((t) => t.kind === 'cession'));
      const owner = {
        id: curUser.id,
        faction_id: curUser.faction_id,
        logout_id: curUser.logout_id,
      };

      let offerCession: CeasefireCessionDraft | null = null;
      let requestCession: CeasefireCessionDraft | null = null;
      let protectorateChoice: CeasefireProtectorateChoice = 'none';
      const allianceTerms: NonNullable<CeasefireTermsModalDraft['allianceTerms']> = [];
      const releaseKeys: string[] = [];
      let pointTransferChoice: CeasefirePointTransferChoice = 'none';
      let pointTransferAmount = '';

      const applySummaryTerms = (terms: NonNullable<CeasefireProposal['terms']>) => {
        for (const t of terms) {
          if (t.kind === 'protectorate') {
            protectorateChoice =
              t.suzerain_faction_id === myFid ? 'demand_target' : 'offer_self';
          } else if (t.kind === 'disband_alliance' || t.kind === 'alliance_ban') {
            allianceTerms.push(t);
          } else if (t.kind === 'release_protectorate') {
            releaseKeys.push(releasePairKey(t.suzerain_faction_id, t.protectorate_faction_id));
          } else if (t.kind === 'point_transfer') {
            pointTransferChoice = t.to_faction_id === myFid ? 'demand' : 'offer';
            pointTransferAmount = String(t.amount);
          }
        }
      };

      if (hasCession || !proposal.terms) {
        const gen = ++fetchGenRef.current;
        const operation = beginOperation();
        pendingDetail.current = { operation, origin: screen.current, owner, partner: targetFactionId, proposalId: proposal.id };
        const valid = () => !unmountedRef.current && !timelapseModeRef.current &&
          gen === fetchGenRef.current && pendingDetail.current?.operation === operation &&
          isPendingValid(stateRef.current.diplomacy, stateRef.current.user);
        try {
          const detail = await api.getCeasefireProposal(proposal.id);
          if (!valid() || detail.id !== proposal.id) return;
          for (const t of detail.terms) {
            if (t.kind === 'cession') {
              const draftCes: CeasefireCessionDraft = {
                spans: t.active_spans,
                cellCount: t.active_cell_count,
                coreCount: t.active_core_count,
                lostCount: t.lost_cell_count,
                bbox: t.bbox,
              };
              if (t.from_faction_id === myFid) {
                offerCession = draftCes;
              } else {
                requestCession = draftCes;
              }
            } else if (t.kind === 'protectorate') {
              protectorateChoice =
                t.suzerain_faction_id === myFid ? 'demand_target' : 'offer_self';
            } else if (t.kind === 'disband_alliance' || t.kind === 'alliance_ban') {
              allianceTerms.push(t);
            } else if (t.kind === 'release_protectorate') {
              releaseKeys.push(releasePairKey(t.suzerain_faction_id, t.protectorate_faction_id));
            } else if (t.kind === 'point_transfer') {
              pointTransferChoice = t.to_faction_id === myFid ? 'demand' : 'offer';
              pointTransferAmount = String(t.amount);
            }
          }
        } catch (err) {
          if (!valid()) return;
          addToast(
            err instanceof Error ? err.message : '停戦条件の詳細取得に失敗しました',
            'error'
          );
          if (err instanceof ApiError && (err.status === 404 || err.status === 409)) {
            void forceRefreshMetadataRef.current();
          }
          return;
        } finally {
          if (pendingDetail.current?.operation === operation) pendingDetail.current = null;
          finishOperation(operation);
        }
      } else {
        applySummaryTerms(proposal.terms);
      }

      closeCeasefirePreview();
      draftGenRef.current += 1;
      draftOwnerRef.current = owner;
      const draft: CeasefireTermsModalDraft = {
        targetFactionId,
        counterProposalId: proposal.id,
        returnModal,
        offerCession,
        requestCession,
        protectorateChoice,
        allianceTerms,
        releaseKeys: releaseKeys.slice(0, MAX_CEASEFIRE_RELEASE_TERMS),
        pointTransferChoice,
        pointTransferAmount,
        effectiveInTicks: ceasefireProposalTicks + ceasefireGraceTicks,
      };
      pickingCessionForDraftRef.current = false;
      setPickingCessionForDraft(false);
      ceasefireModalDraftRef.current = draft;
      setCeasefireModalDraft(draft);
      setModal(null);
    },
    [
      addToast,
      ceasefireGraceTicks,
      ceasefireProposalTicks,
      closeCeasefirePreview,
      forceRefreshMetadataRef,
      seasonPhase,
      setModal,
      stateRef,
      unmountedRef,
    ]
  );

  const updateDraft = useCallback(
    (updater: (prev: CeasefireTermsModalDraft) => CeasefireTermsModalDraft) => {
      setCeasefireModalDraft((prev) => {
        if (!prev) return prev;
        const next = updater(prev);
        ceasefireModalDraftRef.current = next;
        return next;
      });
    },
    []
  );

  const startPickCessionForDraft = useCallback(
    (direction: CessionDirection) => {
      const draft = ceasefireModalDraftRef.current;
      if (!draft) return;
      const otherSpans =
        direction === 'offer'
          ? (draft.requestCession?.spans.length ?? 0)
          : (draft.offerCession?.spans.length ?? 0);
      const maxSpans = Math.max(0, MAX_CESSION_SPANS - otherSpans);
      if (maxSpans === 0) {
        addToast(
          `もう一方の割譲条件だけでスパン上限（${MAX_CESSION_SPANS}件）に達しています`,
          'error'
        );
        return;
      }
      const initialSpans =
        direction === 'offer'
          ? (draft.offerCession?.spans ?? [])
          : (draft.requestCession?.spans ?? []);
      pickingCessionForDraftRef.current = true;
      setPickingCessionForDraft(true);
      startCeasefireCessionPick(
        {
          targetFactionId: draft.targetFactionId,
          direction,
          maxSpans,
          onConfirm: (result: CeasefireCessionPickResult) => {
            pickingCessionForDraftRef.current = false;
            setPickingCessionForDraft(false);
            updateDraft((prev) => ({
              ...prev,
              ...(result.direction === 'offer'
                ? {
                    offerCession:
                      result.cellCount > 0
                        ? {
                            spans: result.spans,
                            cellCount: result.cellCount,
                            coreCount: result.coreCount,
                            bbox: result.bbox,
                          }
                        : null,
                  }
                : {
                    requestCession:
                      result.cellCount > 0
                        ? {
                            spans: result.spans,
                            cellCount: result.cellCount,
                            coreCount: result.coreCount,
                            bbox: result.bbox,
                          }
                        : null,
                  }),
            }));
          },
          onCancel: () => {
            pickingCessionForDraftRef.current = false;
            setPickingCessionForDraft(false);
          },
        },
        initialSpans
      );
    },
    [addToast, startCeasefireCessionPick, updateDraft]
  );

  const inspectDetail = useCallback(
    async (fetcher: () => Promise<CeasefireProposalDetail>, focusFallbackFactionId: number, proposalId?: number, jointWarId?: number) => {
      if (ceasefireTermsBusyRef.current) return;
      const curUser = stateRef.current.user;
      if (timelapseModeRef.current) {
        addToast('タイムラプス再生中は停戦条件のマップ確認を行えません', 'info');
        return;
      }
      if (!curUser || curUser.faction_id <= 0) return;
      const owner = {
        id: curUser.id,
        faction_id: curUser.faction_id,
        logout_id: curUser.logout_id,
      };
      const gen = ++fetchGenRef.current;
      const operation = beginOperation();
      const proposal = jointWarId == null && stateRef.current.diplomacy.ceasefire_proposals.find(p => p.id === proposalId);
      const partner = proposal
        ? (proposal.from_faction_id === owner.faction_id ? proposal.to_faction_id : proposal.from_faction_id)
        : focusFallbackFactionId;
      pendingDetail.current = { operation, origin: screen.current, owner, partner, proposalId, jointWarId };
      const valid = () => !unmountedRef.current && !timelapseModeRef.current &&
        gen === fetchGenRef.current && pendingDetail.current?.operation === operation &&
        isPendingValid(stateRef.current.diplomacy, stateRef.current.user);
      try {
        if (!valid()) return;
        const detail = await fetcher();
        if (!valid() || (proposalId !== undefined && detail.id !== proposalId) ||
            (detail.from_faction_id !== partner && detail.to_faction_id !== partner)) return;
        const myFid = stateRef.current.user?.faction_id ?? 0;
        if (myFid <= 0 || (myFid !== detail.from_faction_id && myFid !== detail.to_faction_id)) {
          return;
        }
        if (autoPaintEditActiveRef.current) {
          exitAutoPaintEditMode(false);
        }
        exitMultiSelectModeRef.current();
        resetCessionState();
        previewSession.current = { current: false };
        ceasefirePreviewRef.current = detail;
        setCeasefirePreview(detail);
        setModal(null);
        setPinnedFactionId(0);
        setSelectedCell(null);
        selectedInfoRef.current = null;
        notifyInspectListeners();
        const spans = collectAllCeasefireDetailSpans(detail);
        if (spans.length > 0) {
          focusLogAreaSpansRef.current(spans);
        } else {
          focusFactionRef.current(focusFallbackFactionId);
        }
        requestOverlayRedraw();
      } catch (err) {
        if (!valid()) return;
        addToast(err instanceof Error ? err.message : '停戦詳細の取得に失敗しました', 'error');
        void forceRefreshMetadataRef.current();
      } finally {
        if (pendingDetail.current?.operation === operation) pendingDetail.current = null;
        finishOperation(operation);
      }
    },
    [
      addToast,
      autoPaintEditActiveRef,
      exitAutoPaintEditMode,
      exitMultiSelectModeRef,
      focusFactionRef,
      focusLogAreaSpansRef,
      forceRefreshMetadataRef,
      notifyInspectListeners,
      requestOverlayRedraw,
      resetCessionState,
      selectedInfoRef,
      setModal,
      setPinnedFactionId,
      setSelectedCell,
      stateRef,
      timelapseModeRef,
      unmountedRef,
    ]
  );

  const inspectCeasefireProposal = useCallback(
    (proposalId: number, fallbackPartnerId = 0) =>
      inspectDetail(() => api.getCeasefireProposal(proposalId), fallbackPartnerId, proposalId),
    [inspectDetail]
  );

  const inspectJointCeasefire = useCallback(
    (war: number, partner: number, offerId?: number) =>
      inspectDetail(() => api.getJointCeasefire(war, partner, offerId), partner, offerId, war),
    [inspectDetail]
  );

  const inspectScheduledCeasefire = useCallback(
    (targetFactionId: number) =>
      inspectDetail(() => api.getScheduledCeasefire(targetFactionId), targetFactionId),
    [inspectDetail]
  );

  const submitDraft = useCallback(async () => {
    const draft = ceasefireModalDraftRef.current;
    const curUser = stateRef.current.user;
    if (!draft || !curUser || ceasefireTermsBusyRef.current) return;
    if (!sameViewer(draftOwnerRef.current, curUser) || seasonPhase !== 'active') {
      resetCeasefireTermsState();
      addToast('セッションまたは状態が変わりました。条件を作り直してください', 'error');
      return;
    }

    const myFid = curUser.faction_id;
    const targetFid = draft.targetFactionId;
    if (draft.jointWarId == null && draft.counterProposalId == null) {
      const war = currentWar(stateRef.current.diplomacy, myFid, targetFid);
      if (!war || !draft.expectedWar || (war.war_id ?? null) !== draft.expectedWar[0] ||
          war.started_at !== draft.expectedWar[1]) {
        addToast('交戦が変わりました。条件を作り直してください', 'error');
        return;
      }
    }
    if ([draft.offerCession, draft.requestCession].some(c => c && (!c.cellCount || !c.spans.length))) {
      addToast('有効な割譲範囲がありません。条件を削除するか再選択してください', 'error');
      return;
    }
    const terms: CeasefireTermInput[] = [];
    if (draft.offerCession && draft.offerCession.spans.length > 0) {
      terms.push({
        kind: 'cession',
        from_faction_id: myFid,
        to_faction_id: targetFid,
        spans: draft.offerCession.spans,
      });
    }
    if (draft.requestCession && draft.requestCession.spans.length > 0) {
      terms.push({
        kind: 'cession',
        from_faction_id: targetFid,
        to_faction_id: myFid,
        spans: draft.requestCession.spans,
      });
    }
    terms.push(...(draft.allianceTerms ?? []));
    for (const key of draft.releaseKeys) {
      const [suzStr, protStr] = key.split(':');
      const suz = Number(suzStr);
      const prot = Number(protStr);
      if (Number.isInteger(suz) && Number.isInteger(prot) && suz > 0 && prot > 0) {
        terms.push({
          kind: 'release_protectorate',
          suzerain_faction_id: suz,
          protectorate_faction_id: prot,
        });
      }
    }
    if (draft.protectorateChoice === 'demand_target') {
      terms.push({
        kind: 'protectorate',
        suzerain_faction_id: myFid,
        protectorate_faction_id: targetFid,
      });
    } else if (draft.protectorateChoice === 'offer_self') {
      terms.push({
        kind: 'protectorate',
        suzerain_faction_id: targetFid,
        protectorate_faction_id: myFid,
      });
    }
    if (draft.pointTransferChoice !== 'none') {
      const parsedAmount = Number(draft.pointTransferAmount.trim());
      if (!Number.isSafeInteger(parsedAmount) || parsedAmount <= 0) {
        addToast('ポイント移譲額は1以上の整数で入力してください', 'error');
        return;
      }
      terms.push({
        kind: 'point_transfer',
        from_faction_id: draft.pointTransferChoice === 'demand' ? targetFid : myFid,
        to_faction_id: draft.pointTransferChoice === 'demand' ? myFid : targetFid,
        amount: parsedAmount,
      });
    }

    const isCounter = draft.counterProposalId != null;
    const targetName = factionMapRef.current.get(targetFid)?.name ?? `勢力 #${targetFid}`;
    const submitGen = draftGenRef.current;
    const operation = beginOperation();
    try {
      if (draft.jointWarId != null) {
        await api.changeCampaign(draft.jointWarId, draft.conference
          ? { action: 'demand', recipient: targetFid, terms }
          : terms.length
          ? { action: 'propose_with_terms', recipient: targetFid, terms }
          : { action: 'propose_to', recipient: targetFid }, curUser);
      } else await api.proposeCeasefire(targetFid, curUser, {
        ...(draft.expectedWar ? { expected_war: draft.expectedWar } : {}),
        ...(terms.length > 0 ? { terms } : {}),
        ...(isCounter ? { counter_proposal_id: draft.counterProposalId! } : {}),
      });
      if (
        unmountedRef.current ||
        submitGen !== draftGenRef.current ||
        !sameViewer(curUser, stateRef.current.user)
      ) {
        return;
      }
      addToast(
        draft.conference ? '講和会議に要求を提出しました' : draft.jointWarId
          ? `「${targetName}」へ${terms.length ? '条件付き' : ''}一括停戦を提案しました`
          : isCounter
          ? `「${targetName}」へ停戦の逆提案を送信しました`
          : terms.length > 0
            ? `「${targetName}」へ条件付き停戦を提案しました`
            : `「${targetName}」へ停戦を提案しました`,
        'success'
      );
      closeCeasefireModal(true);
      await forceRefreshMetadataRef.current();
    } catch (err) {
      if (unmountedRef.current || submitGen !== draftGenRef.current) return;
      addToast(err instanceof Error ? err.message : '停戦提案の送信に失敗しました', 'error');
      if (err instanceof ApiError && (err.status === 404 || err.status === 409)) {
        void forceRefreshMetadataRef.current();
      }
    } finally {
      finishOperation(operation);
    }
  }, [
    addToast,
    closeCeasefireModal,
    factionMapRef,
    forceRefreshMetadataRef,
    resetCeasefireTermsState,
    seasonPhase,
    stateRef,
    unmountedRef,
  ]);

  const handleFocusCeasefirePreview = useCallback(() => {
    const preview = ceasefirePreviewRef.current;
    if (!preview) return;
    const spans = collectAllCeasefireDetailSpans(preview);
    if (spans.length > 0) {
      focusLogAreaSpansRef.current(spans);
    } else {
      const myFid = stateRef.current.user?.faction_id ?? 0;
      const partner = preview.from_faction_id === myFid ? preview.to_faction_id : preview.from_faction_id;
      focusFactionRef.current(partner);
    }
  }, [focusFactionRef, focusLogAreaSpansRef, stateRef]);

  return {
    capturePreviewAction,
    previewSession,
    ceasefireModalDraft,
    ceasefireModalDraftRef,
    pickingCessionForDraft,
    pickingCessionForDraftRef,
    ceasefirePreview,
    ceasefirePreviewRef,
    ceasefireTermsBusy,
    ceasefireTermsBusyRef,
    openProposeModal,
    openCounterModal,
    updateDraft,
    startPickCessionForDraft,
    closeCeasefireModal,
    closeCeasefirePreview,
    resetCeasefireTermsState,
    cancelPendingDetail,
    inspectCeasefireProposal,
    inspectScheduledCeasefire,
    inspectJointCeasefire,
    handleFocusCeasefirePreview,
    submitDraft,
    extractCeasefireDetailCessions,
  };
}
