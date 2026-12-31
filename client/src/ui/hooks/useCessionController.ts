import { CELL_BYTES } from '../../shared/protocol';
import { useCessionGeometry } from './useCessionGeometry';
import { Dispatch, StateUpdater, useCallback, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { api } from '../../shared/api';
import { spansToCellKeys } from '../../shared/ceasefireTerms';
import {
  buildCessionSeaCache,
  canAcceptCession,
  canManageOutgoingCession,
  CessionEditTool,
  CessionSelectionSummary,
  collectAllFactionCellKeys,
  CessionSelectionIndex,
  countFactionTerritoryAndCores,
  formatAnnexationMembers,
  normalizeCessionDirection,
  summarizeCessionSelection,
} from '../../shared/cession';
import {
  CessionDirection,
  CessionMode,
  CessionProposalDetail,
  CessionProposalSummary,
  CessionSpan,
  DiplomacyState,
  FactionSummary,
  SeasonPhase,
  UserProfile,
} from '../../shared/protocol';
import { geographyRevision, sabLoadSeq, sabTrySnapshotRead, readCachedRawSnapshot, type RawSnapshot, type SharedBoardBuffers } from '../../shared/sab';
import { playSelectSound } from '../../shared/sound';
import { AddToastFn, RefBox } from './useNotificationController';

export interface CessionRectDragState {
  cameraVersion?: number;
  active: boolean;
  pointerId: number;
  mode: 'add' | 'remove';
  startX: number;
  startY: number;
  curX: number;
  curY: number;
  prevTargetFactionId?: number;
  autoSelectedTargetFactionId?: number;
  editEpoch?: number;
}

export interface CessionCellStrokeState {
  active: boolean;
  pointerId: number;
  mode: 'add' | 'remove';
  visited: Set<number>;
  cameraVersion?: number;
  lastX: number;
  lastY: number;
  isTouch?: boolean;
  startedAt?: number;
  movedCell?: boolean;
  changedKeys?: Set<number>;
  selection?: Set<number>;
  prevTargetFactionId?: number;
  autoSelectedTargetFactionId?: number;
  editEpoch?: number;
}

export interface CeasefireCessionPickResult {
  direction: CessionDirection;
  spans: CessionSpan[];
  cellCount: number;
  coreCount: number;
  bbox: [number, number, number, number] | null;
}

export interface CeasefireCessionPickContext {
  targetFactionId: number;
  direction: CessionDirection;
  maxSpans: number;
  onConfirm: (result: CeasefireCessionPickResult) => void;
  onCancel: () => void;
}

function readTerrainWord(buf: SharedBoardBuffers): number {
  return buf.ctrl && buf.ctrl.length >= 4 ? Atomics.load(buf.ctrl, 3) : buf.geographyTerrainRev ?? 0;
}

// 非共有のフォールバックは元配列を上書きするため、確認時の中核位置を値で保持する。
export function selectedCoreKeys(cells: Uint8Array, width: number, spans: CessionSpan[]) {
  const keys: number[] = [];
  for (const [y, left, right] of spans) {
    for (let x = left; x <= right; x++) {
      const key = y * width + x;
      if (cells[key * CELL_BYTES + 3] & 1) keys.push(key);
    }
  }
  return keys;
}

type LiveDraftCheckInput = {
  direction: CessionDirection;
  targetFactionId: number;
  mode: CessionMode;
  spans: CessionSpan[];
  cellCount: number;
  coreCount: number;
  totalCores: number;
  cores?: number[];
};

function verifyDraftAgainstLiveBoard(
  buf: SharedBoardBuffers,
  seaRegionIds: Uint32Array | null,
  expectedTerrain: number | undefined,
  expectedTerrainWord: number,
  myFactionId: number,
  draft: LiveDraftCheckInput
): { status: 'ready'; cores: number[] } | { status: 'changed' | 'pending' } {
  if (buf.terrainRev !== expectedTerrain || readTerrainWord(buf) !== expectedTerrainWord) {
    return { status: 'pending' };
  }
  const bw = buf.boardWidth;
  const bh = buf.boardHeight;
  const isReq = draft.direction === 'request';
  const subjectFid = isReq ? draft.targetFactionId : myFactionId;
  const receiver = isReq ? myFactionId : draft.targetFactionId;
  const selectedKeys = spansToCellKeys(draft.spans, bw, bh);
  const snap = sabTrySnapshotRead(buf.ctrl, () => {
    if (readTerrainWord(buf) !== expectedTerrainWord) return { status: 'pending' as const };
    const totals = countFactionTerritoryAndCores(buf.rawCells, bw, subjectFid, bh);
    const seaCache = buildCessionSeaCache(buf.rawCells, bw, seaRegionIds, bh);
    const summary = summarizeCessionSelection(
      buf.rawCells, bw, selectedKeys, subjectFid, totals, seaCache, bh
    );
    if (
      !summary.adjacentFactionIds.includes(receiver) ||
      summary.selectedCount !== draft.cellCount ||
      summary.selectedCoreCount !== draft.coreCount ||
      summary.totalCores !== draft.totalCores ||
      summary.isAnnexation !== (draft.mode === 'all') ||
      summary.wouldLoseAllCoresOnPartial
    ) {
      return { status: 'changed' as const };
    }
    const cores = selectedCoreKeys(buf.rawCells, bw, draft.spans);
    if (draft.cores && (cores.length !== draft.cores.length || cores.some((key, i) => key !== draft.cores![i]))) {
      return { status: 'changed' as const };
    }
    return { status: 'ready' as const, cores };
  });
  return snap.ok ? snap.value : { status: 'pending' };
}

export type CessionConfirmState =
  | {
      kind: 'propose';
      checking?: boolean;
      owner: CessionViewer;
      direction: CessionDirection;
      targetFactionId: number;
      mode: CessionMode;
      spans: CessionSpan[];
      cellCount: number;
      coreCount: number;
      annexationMembers: string | null;
      agreedDebtFloor?: number | null;
      absorbedDebt?: number | null;
    }
  | {
      kind: 'accept';
      owner: CessionViewer;
      confirmationToken: string;
      direction: CessionDirection;
      proposalId: number;
      fromFactionId: number;
      toFactionId: number;
      mode: CessionMode;
      cellCount: number;
      coreCount: number;
      annexationMembers: string | null;
      absorbedDebt?: number | null;
      acceptedDebtFloor?: number | null;
    }
  | {
      kind: 'reject';
      owner: CessionViewer;
      direction: CessionDirection;
      proposalId: number;
      fromFactionId: number;
      toFactionId: number;
      mode: CessionMode;
      cellCount: number;
      coreCount: number;
      isExpired: boolean;
    }
  | null;

export interface UseCessionControllerParams {
  modal?: string | null;
  stateRef: RefBox<{
    user: UserProfile | null;
    boardWidth: number;
    boardHeight: number;
  }>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  factionMapRef: RefBox<Map<number, FactionSummary>>;
  user: UserProfile | null;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  myFaction: FactionSummary | undefined;
  seasonPhase: SeasonPhase;
  boardLoaded: boolean;
  boardSummarySeq: number;
  actionSeq: number;
  unmountedRef: RefBox<boolean>;
  timelapseModeRef: RefBox<boolean>;
  multiSelectRunningRef: RefBox<boolean>;
  autoPaintEditActiveRef: RefBox<boolean>;
  selectedInfoRef: RefBox<unknown>;
  resetCessionStateRef: RefBox<() => void>;
  exitMultiSelectModeRef: RefBox<() => void>;
  focusLogAreaSpansRef: RefBox<(spans: ReadonlyArray<CessionSpan>) => boolean>;
  focusFactionRef: RefBox<(factionId: number) => void>;
  forceRefreshMetadataRef: RefBox<() => Promise<void>>;
  notifyInspectListeners: () => void;
  exitAutoPaintEditMode: (restoreModal: boolean) => void;
  requestOverlayRedraw: () => void;
  closeModal: () => void;
  openFactionCessionModal: () => void;
  setPinnedFactionId: Dispatch<StateUpdater<number>>;
  setSelectedCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  addToast: AddToastFn;
}

/**
 * 領土割譲範囲エディタ・割譲提案プレビュー・承認確認フローを管理するフック
 */
/** 割譲詳細から承認ブロック理由メッセージを返す（承認可能なら null） */
export function resolveCessionAcceptBlockReason(
  detail: Pick<
    CessionProposalDetail,
    'would_lose_all_on_partial' | 'would_lose_all_cores_on_partial' | 'not_adjacent_to_target'
  >,
  direction: CessionDirection
): string | null {
  const isReq = direction === 'request';
  if (detail.would_lose_all_on_partial) {
    return isReq
      ? '要求後に自勢力の他領土が減少したため、この部分割譲は承認できません'
      : '提案後に割譲元の他領土が減少したため、この部分割譲は承認できません';
  }
  if (detail.would_lose_all_cores_on_partial) {
    return isReq
      ? '要求後に自勢力の中核マスが減少したため、この部分割譲は承認できません'
      : '提案後に割譲元の中核マスが減少したため、この部分割譲は承認できません';
  }
  if (detail.not_adjacent_to_target) {
    return isReq
      ? '要求後の戦況変化により対象領土が要求元勢力と隣接・海越え沿岸で接続されなくなったため、この要求は承認できません'
      : '提案後の戦況変化により割譲対象の領土が自勢力と隣接・海越え沿岸で接続されなくなったため、この提案は承認できません';
  }
  return null;
}

function cessionReadError(err: unknown): string {
  const reason = err instanceof Error ? err.message : '通信エラー';
  return `割譲内容を確認できませんでした（${reason}）。一覧を確認し、再度操作してください`;
}

type CessionViewer = Pick<UserProfile, 'id' | 'logout_id' | 'faction_id'>;

function cessionOwner({ id, faction_id, logout_id }: UserProfile): CessionViewer {
  return { id, faction_id, logout_id };
}

export function sameCessionViewer(owner: CessionViewer | null, current: CessionViewer | null): boolean {
  return !!owner && !!current && owner.id === current.id &&
    owner.logout_id === current.logout_id && owner.faction_id === current.faction_id;
}

/** 提案ID単位で進行中の詳細取得を失効管理する */
export class CessionProposalFetchGuard {
  private nextGen = 0;
  private revokeSeq = 0;
  // 現在取得している提案だけを保持し、失効通知の件数で古い応答が再び有効になるのを防ぐ。
  private currentByProposal = new Map<
    number,
    { gen: number; factionIds: Set<number>; startedRevokeSeq: number }
  >();
  // 勢力消滅時刻を記録し、詳細取得開始時に当事勢力が不明だった要求も後着失効できるようにする。
  private revokedFactionSeq = new Map<number, number>();

  begin(proposalId: number, factionIds: Iterable<number> = []): number {
    const gen = ++this.nextGen;
    const fids = new Set<number>();
    for (const id of factionIds) {
      if (id > 0) fids.add(id);
    }
    this.currentByProposal.set(proposalId, {
      gen,
      factionIds: fids,
      startedRevokeSeq: this.revokeSeq,
    });
    return gen;
  }

  invalidateProposal(proposalId: number): void {
    this.currentByProposal.delete(proposalId);
  }

  invalidateFaction(factionId: number): void {
    if (factionId <= 0) return;
    this.revokeSeq += 1;
    this.revokedFactionSeq.set(factionId, this.revokeSeq);
    for (const [proposalId, entry] of this.currentByProposal) {
      if (entry.factionIds.has(factionId)) {
        this.currentByProposal.delete(proposalId);
      }
    }
  }

  invalidateAll(): void {
    this.currentByProposal.clear();
  }

  isCurrent(proposalId: number, gen: number, detailFactionIds?: Iterable<number>): boolean {
    const entry = this.currentByProposal.get(proposalId);
    if (!entry || entry.gen !== gen) return false;
    if (detailFactionIds) {
      for (const fid of detailFactionIds) {
        if (fid <= 0) continue;
        const seq = this.revokedFactionSeq.get(fid);
        if (seq !== undefined && seq > entry.startedRevokeSeq) {
          this.currentByProposal.delete(proposalId);
          return false;
        }
      }
    }
    return true;
  }
}

export function useCessionController({
  modal,
  stateRef,
  buffersRef,
  factionMapRef,
  user,
  factions,
  diplomacy,
  myFaction,
  seasonPhase,
  boardLoaded,
  boardSummarySeq,
  actionSeq,
  unmountedRef,
  timelapseModeRef,
  multiSelectRunningRef,
  autoPaintEditActiveRef,
  selectedInfoRef,
  resetCessionStateRef,
  exitMultiSelectModeRef,
  focusLogAreaSpansRef,
  focusFactionRef,
  forceRefreshMetadataRef,
  notifyInspectListeners,
  exitAutoPaintEditMode,
  requestOverlayRedraw,
  closeModal,
  openFactionCessionModal,
  setPinnedFactionId,
  setSelectedCell,
  addToast,
}: UseCessionControllerParams) {
  const [cessionEditActive, setCessionEditActive] = useState<boolean>(false);
  const cessionEditActiveRef = useRef<boolean>(false);
  cessionEditActiveRef.current = cessionEditActive;

  const [cessionEditDirection, setCessionEditDirection] = useState<CessionDirection>('offer');
  const cessionEditDirectionRef = useRef<CessionDirection>('offer');
  cessionEditDirectionRef.current = cessionEditDirection;

  const [cessionTargetFactionId, setCessionTargetFactionId] = useState<number>(0);
  const cessionTargetFactionIdRef = useRef<number>(0);
  cessionTargetFactionIdRef.current = cessionTargetFactionId;

  const [cessionEditTool, setCessionEditTool] = useState<CessionEditTool>('cell');
  const cessionEditToolRef = useRef<CessionEditTool>('cell');
  cessionEditToolRef.current = cessionEditTool;

  const [cessionSpacePan, setCessionSpacePan] = useState<boolean>(false);
  const cessionSpacePanRef = useRef<boolean>(false);
  cessionSpacePanRef.current = cessionSpacePan;

  const [selection, setSelection] = useState(() => ({ keys: new Set<number>() }));
  const cessionSelectedKeys = selection.keys;
  const selectionIndex = useRef<CessionSelectionIndex | null>(null);
  const dirtyKeys = useRef(new Set<number>());
  const cessionSelectedKeysRef = useRef<Set<number>>(new Set());
  const cessionSelectedSpansRef = useRef<CessionSpan[]>([]);
  const cessionRectDragRef = useRef<CessionRectDragState | null>(null);
  const cessionCellStrokeRef = useRef<CessionCellStrokeState | null>(null);
  const cessionEditEpochRef = useRef<number>(0);

  const [cessionPreview, setCessionPreview] = useState<CessionProposalDetail | null>(null);
  const cessionPreviewRef = useRef<CessionProposalDetail | null>(null);
  cessionPreviewRef.current = cessionPreview;

  const [ceasefirePick, setCeasefirePick] = useState<CeasefireCessionPickContext | null>(null);
  const ceasefirePickRef = useRef<CeasefireCessionPickContext | null>(null);
  ceasefirePickRef.current = ceasefirePick;
  const ceasefirePickActiveRef = useRef<boolean>(false);
  ceasefirePickActiveRef.current = ceasefirePick !== null;

  const [cessionResponseId, setCessionResponseId] = useState<number | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const cessionBusy = submitting || cessionResponseId !== null;
  const cessionBusyRef = useRef<boolean>(false);
  const scratchRawCacheRef = useRef<RawSnapshot | null>(null);
  const readRawCellsSnapshot = useCallback(
    (buf: SharedBoardBuffers) => readCachedRawSnapshot(buf, scratchRawCacheRef), []
  );
  cessionBusyRef.current = cessionBusy;

  const draftOwner = useRef<CessionViewer | null>(null);
  const [cessionConfirm, setCessionConfirm] = useState<CessionConfirmState>(null);
  const display = useRef({ modal, cessionConfirm });
  if (display.current.modal !== modal || display.current.cessionConfirm !== cessionConfirm) {
    display.current = { modal, cessionConfirm };
  }
  const cessionIsAnnexationRef = useRef<boolean>(false);
  const cessionFetchGuardRef = useRef(new CessionProposalFetchGuard());
  const pendingRead = useRef<{
    id: number;
    generation: number;
    controller: AbortController;
    response: boolean;
    owner: CessionViewer | null;
  } | null>(null);
  const diplomacyRef = useRef(diplomacy);
  diplomacyRef.current = diplomacy;
  const prevProposalIdsRef = useRef<Set<number> | null>(null);

  const [feedback, setFeedback] = useState<{
    owner: CessionViewer;
    modal: typeof modal;
    proposalId: number;
    message: string;
  } | null>(null);
  const feedbackEpoch = useRef(0);
  const reportCession = useCallback((proposalId: number, message: string, level: 'error' | 'info') => {
    const viewer = stateRef.current.user;
    if (!viewer || unmountedRef.current) return;
    setFeedback({ owner: cessionOwner(viewer), modal: display.current.modal, proposalId, message });
    addToast(message, level);
  }, [addToast, stateRef, unmountedRef]);
  const cessionFeedback = feedback && sameCessionViewer(feedback.owner, user) && feedback.modal === modal &&
    (modal || !cessionPreview || cessionPreview.id === feedback.proposalId)
    ? feedback.message : null;

  const stopRead = useCallback((expired: boolean) => {
    const read = pendingRead.current;
    if (!read) return;
    pendingRead.current = null;
    read.controller.abort();
    if (read.response) {
      cessionBusyRef.current = false;
      if (!unmountedRef.current) setCessionResponseId(null);
    }
    if (expired && !unmountedRef.current && sameCessionViewer(read.owner, stateRef.current.user)) {
      reportCession(read.id, '割譲の状況が変わりました。一覧を確認してください', 'info');
    }
  }, [reportCession, stateRef, unmountedRef]);

  // マップ確認と回答確認は同じ画面を更新するため、画面離脱時は両方の取得を失効させる。
  const cancelPendingCessionPreview = useCallback(() => {
    feedbackEpoch.current++;
    setFeedback(null);
    stopRead(false);
    cessionFetchGuardRef.current.invalidateAll();
  }, [stopRead]);

  useEffect(() => {
    if (feedback && (!sameCessionViewer(feedback.owner, user) || feedback.modal !== modal)) {
      setFeedback(null);
    }
    const read = pendingRead.current;
    if (read && !sameCessionViewer(read.owner, user)) cancelPendingCessionPreview();
  }, [feedback, modal, user, cancelPendingCessionPreview]);

  const invalidateCessionProposal = useCallback((proposalId: number, extinctFactionId?: number) => {
    if (proposalId > 0) {
      cessionFetchGuardRef.current.invalidateProposal(proposalId);
    } else if (extinctFactionId !== undefined && extinctFactionId > 0) {
      cessionFetchGuardRef.current.invalidateFaction(extinctFactionId);
    } else {
      cessionFetchGuardRef.current.invalidateAll();
    }
    const read = pendingRead.current;
    if (read && !cessionFetchGuardRef.current.isCurrent(read.id, read.generation)) stopRead(true);
  }, [stopRead]);

  // 最新の外交一覧から消えた提案はプレビュー・確認ダイアログを閉じ、取得中の詳細も失効させる
  useEffect(() => {
    const activeIds = new Set((diplomacy.cession_proposals ?? []).map((p) => p.id));
    if (prevProposalIdsRef.current !== null) {
      for (const prevId of prevProposalIdsRef.current) {
        if (!activeIds.has(prevId)) {
          invalidateCessionProposal(prevId);
        }
      }
    }
    prevProposalIdsRef.current = activeIds;
    if (cessionPreviewRef.current && !activeIds.has(cessionPreviewRef.current.id)) {
      invalidateCessionProposal(cessionPreviewRef.current.id);
      cessionPreviewRef.current = null;
      setCessionPreview(null);
      requestOverlayRedraw();
    }
    setCessionConfirm((prev) => {
      if (prev && prev.kind !== 'propose' && !activeIds.has(prev.proposalId)) {
        cessionFetchGuardRef.current.invalidateProposal(prev.proposalId);
        return null;
      }
      return prev;
    });
  }, [diplomacy.cession_proposals, invalidateCessionProposal, requestOverlayRedraw]);

  const syncCessionSelectedKeys = useCallback(
    (nextSet: Set<number>, changed?: Iterable<number>) => {
      if (changed && nextSet === cessionSelectedKeysRef.current) {
        for (const key of changed) dirtyKeys.current.add(key);
      } else {
        selectionIndex.current = null;
        dirtyKeys.current.clear();
      }
      cessionSelectedKeysRef.current = nextSet;
      // 有効な領土だけを集計時に一度圧縮し、更新前の選択は送信しない。
      cessionSelectedSpansRef.current = [];
      setSelection({ keys: nextSet });
    },
    []
  );

  const resetCessionState = useCallback((opts?: { notifyCeasefireCancel?: boolean }) => {
    const pendingPick = opts?.notifyCeasefireCancel ? ceasefirePickRef.current : null;
    cancelPendingCessionPreview();
    draftOwner.current = null;
    ceasefirePickRef.current = null;
    ceasefirePickActiveRef.current = false;
    setCeasefirePick(null);
    cessionRectDragRef.current = null;
    cessionCellStrokeRef.current = null;
    cessionSpacePanRef.current = false;
    setCessionSpacePan(false);
    cessionEditActiveRef.current = false;
    setCessionEditActive(false);
    cessionEditDirectionRef.current = 'offer';
    setCessionEditDirection('offer');
    cessionTargetFactionIdRef.current = 0;
    setCessionTargetFactionId(0);
    cessionSelectedKeysRef.current = new Set();
    cessionSelectedSpansRef.current = [];
    scratchRawCacheRef.current = null;
    selectionIndex.current = null;
    dirtyKeys.current.clear();
    setSelection({ keys: cessionSelectedKeysRef.current });
    cessionPreviewRef.current = null;
    setCessionPreview(null);
    setCessionConfirm(null);
    requestOverlayRedraw();
    if (pendingPick) {
      pendingPick.onCancel();
    }
  }, [cancelPendingCessionPreview, requestOverlayRedraw]);
  resetCessionStateRef.current = resetCessionState;

  const exitCessionMode = useCallback(
    (restoreFaction: boolean) => {
      const pendingPick = ceasefirePickRef.current;
      resetCessionState();
      if (pendingPick) {
        pendingPick.onCancel();
        return;
      }
      if (restoreFaction) {
        openFactionCessionModal();
      }
    },
    [openFactionCessionModal, resetCessionState]
  );

  const factionId = user?.faction_id ?? 0;
  const cessionGeoState = useCessionGeometry(
    cessionEditActive && boardLoaded && factionId > 0 ? buffersRef.current : null,
    factionId,
    cessionEditDirection, boardSummarySeq, actionSeq,
    cessionConfirm?.kind === 'propose'
  );
  const indexedGeometry = useRef<typeof cessionGeoState>(null);
  const confirmedGeometry = useRef<{
    buffer: typeof geometryBuffer; terrain: typeof terrainGeneration; terrainWord: number; cores: number[]; totalCores: number;
  } | null>(null);
  useEffect(() => {
    if (!cessionEditActive) indexedGeometry.current = null;
    if (!cessionConfirm) confirmedGeometry.current = null;
  }, [cessionEditActive, cessionConfirm]);
  const geometryBuffer = buffersRef.current;
  const terrainGeneration = geometryBuffer?.terrainRev;
  const geometryCurrent = useCallback(() => {
    const buf = buffersRef.current;
    if (!buf || !cessionGeoState || buf !== geometryBuffer || buf.terrainRev !== terrainGeneration) return false;
    if (!buf.ctrl) return cessionGeoState.rev === (buf.geographyRev ?? buf.fallbackRev ?? 0);
    const seq = sabLoadSeq(buf.ctrl);
    return !(seq & 1) && cessionGeoState.rev === geographyRevision(buf.ctrl, seq);
  }, [buffersRef, geometryBuffer, terrainGeneration, cessionGeoState]);
  const requestAdjacentFactionIds = cessionGeoState?.ids ?? [];
  const requestAdjacentFactionIdSetRef = useRef<Set<number>>(new Set());
  requestAdjacentFactionIdSetRef.current = new Set(requestAdjacentFactionIds);

  const isRequest = cessionEditDirection === 'request';
  const subjectFaction = isRequest ? factionMapRef.current.get(cessionTargetFactionId) : myFaction;
  const subjectFactionId = isRequest ? cessionTargetFactionId : factionId;
  const cessionSummary = useMemo(() => {
    const empty: CessionSelectionSummary = {
      selectedCount: 0,
      selectedCoreCount: 0,
      totalTerritory: subjectFaction?.territory_count ?? 0,
      totalCores: subjectFaction?.core_count ?? 0,
      isAnnexation: false,
      wouldLoseAllCoresOnPartial: false,
      bbox: null,
      adjacentFactionIds: [],
    };
    if (!cessionEditActive || factionId <= 0) {
      if (cessionSelectedKeys.size === 0) {
        cessionSelectedSpansRef.current = [];
      }
      return empty;
    }
    if (subjectFactionId <= 0) {
      if (cessionSelectedKeys.size === 0) {
        cessionSelectedSpansRef.current = [];
      }
      return empty;
    }
    const buf = buffersRef.current;
    if (!buf || !cessionGeoState) {
      cessionSelectedSpansRef.current = [];
      return empty;
    }
    const { cells, totalsByFaction, seaCache } = cessionGeoState;
    const totals = totalsByFaction.get(subjectFactionId) ?? { totalTerritory: 0, totalCores: 0 };
    let index = selectionIndex.current;
    // 解析結果は地理版・盤面世代ごとに発行され、色変更だけなら同一オブジェクトを保つ。
    const rebuild = !index || indexedGeometry.current !== cessionGeoState || index.cells !== cells || index.owner !== subjectFactionId ||
      index.width !== buf.boardWidth || index.height !== buf.boardHeight;
    if (!index || rebuild) {
      indexedGeometry.current = cessionGeoState;
      index = selectionIndex.current = new CessionSelectionIndex(
        cells, buf.boardWidth, buf.boardHeight, subjectFactionId, seaCache
      );
    }
    cessionSelectedSpansRef.current = index.update(cessionSelectedKeys, rebuild ? cessionSelectedKeys : dirtyKeys.current);
    dirtyKeys.current.clear();
    return index.summary(totals);
  }, [
    buffersRef,
    cessionEditActive,
    factionId,
    subjectFactionId,
    selection,
    cessionGeoState ? undefined : subjectFaction?.territory_count,
    cessionGeoState ? undefined : subjectFaction?.core_count,
    cessionGeoState,
  ]);
  cessionIsAnnexationRef.current = cessionSummary.isAnnexation;
  const confirmationStatus = useCallback(() => {
    const saved = confirmedGeometry.current;
    if (cessionConfirm?.kind !== 'propose') return 'ready';
    if (!saved) return 'pending';
    if (saved.buffer !== geometryBuffer || saved.terrain !== terrainGeneration) return 'changed';
    if (!cessionGeoState || !geometryBuffer) return 'pending';
    if (readTerrainWord(geometryBuffer) !== saved.terrainWord) return 'pending';
    if (!geometryCurrent()) {
      // 無関係な手動塗り中はWorker再解析完了を待たず、確認ボタンが永遠に無効になるのを防ぐ。
      return 'ready';
    }
    const spans = cessionSelectedSpansRef.current;
    const receiver = isRequest ? factionId : cessionTargetFactionId;
    if (cessionConfirm.targetFactionId !== cessionTargetFactionId ||
        cessionConfirm.direction !== cessionEditDirection ||
        !cessionSummary.adjacentFactionIds.includes(receiver) ||
        cessionSummary.selectedCount !== cessionConfirm.cellCount ||
        cessionSummary.selectedCoreCount !== cessionConfirm.coreCount ||
        cessionSummary.totalCores !== saved.totalCores ||
        cessionSummary.isAnnexation !== (cessionConfirm.mode === 'all') ||
        cessionSummary.wouldLoseAllCoresOnPartial ||
        spans.length !== cessionConfirm.spans.length ||
        spans.some((span, i) => span.some((v, j) => v !== cessionConfirm.spans[i][j]))) return 'changed';
    const cores = selectedCoreKeys(cessionGeoState.cells, geometryBuffer.boardWidth, spans);
    return cores.length === saved.cores.length && cores.every((key, i) => key === saved.cores[i])
      ? 'ready' : 'changed';
  }, [cessionConfirm, geometryBuffer, terrainGeneration, geometryCurrent, cessionGeoState,
      isRequest, factionId, cessionTargetFactionId, cessionEditDirection, cessionSummary]);
  const checking = Boolean(
    cessionConfirm?.kind === 'propose' &&
    (!confirmedGeometry.current ||
      !geometryBuffer ||
      !cessionGeoState ||
      confirmedGeometry.current.terrain !== terrainGeneration ||
      readTerrainWord(geometryBuffer) !== confirmedGeometry.current.terrainWord)
  );

  useEffect(() => {
    requestOverlayRedraw();
  }, [
    cessionEditActive,
    cessionEditDirection,
    cessionTargetFactionId,
    cessionSelectedKeys,
    cessionSummary,
    cessionPreview,
    requestOverlayRedraw,
  ]);

  useEffect(() => {
    if (!cessionEditActive) return;
    if (
      !sameCessionViewer(draftOwner.current, user) || !user ||
      user.faction_id <= 0 ||
      seasonPhase !== 'active' ||
      (!user.permissions.is_leader && !user.permissions.is_vice_leader)
    ) {
      resetCessionState();
      return;
    }
    if (ceasefirePickRef.current) return;
    if (!cessionGeoState) return;
    if (cessionEditDirection === 'request') {
      const adjSet = new Set(requestAdjacentFactionIds);
      const validFactions = factions.filter((f) => f.id !== user.faction_id && adjSet.has(f.id));
      if (validFactions.length === 0) {
        if (cessionTargetFactionId === 0) {
          addToast('隣接または同一海域の沿岸で接続できる他勢力がありません', 'info');
          exitCessionMode(true);
        } else {
          cessionEditEpochRef.current += 1;
          cessionRectDragRef.current = null;
          cessionCellStrokeRef.current = null;
          cessionTargetFactionIdRef.current = 0;
          setCessionTargetFactionId(0);
          syncCessionSelectedKeys(new Set());
        }
        return;
      }
      if (validFactions.some((f) => f.id === cessionTargetFactionId)) return;
      const requestedSet = new Set<number>(
        (diplomacy.cession_proposals ?? [])
          .filter(
            (p) =>
              normalizeCessionDirection(p.direction) === 'request' &&
              p.to_faction_id === user.faction_id
          )
          .map((p) => p.from_faction_id)
      );
      const nextTarget =
        validFactions.find((f) => !requestedSet.has(f.id))?.id ?? validFactions[0].id;
      if (nextTarget !== cessionTargetFactionId) {
        cessionEditEpochRef.current += 1;
        cessionRectDragRef.current = null;
        cessionCellStrokeRef.current = null;
        cessionTargetFactionIdRef.current = nextTarget;
        setCessionTargetFactionId(nextTarget);
        syncCessionSelectedKeys(new Set());
      }
      return;
    }
    const adjacentIdSet = new Set(cessionSummary.adjacentFactionIds);
    const adjacentFactions = factions.filter(
      (f) => f.id !== user.faction_id && adjacentIdSet.has(f.id)
    );
    if (adjacentFactions.length === 0) {
      if (cessionTargetFactionId !== 0) {
        cessionTargetFactionIdRef.current = 0;
        setCessionTargetFactionId(0);
      }
      return;
    }
    if (adjacentFactions.some((f) => f.id === cessionTargetFactionId)) return;
    const proposedSet = new Set<number>(
      (diplomacy.cession_proposals ?? [])
        .filter(
          (p) =>
            normalizeCessionDirection(p.direction) === 'offer' &&
            p.from_faction_id === user.faction_id
        )
        .map((p) => p.to_faction_id)
    );
    const nextTarget =
      adjacentFactions.find((f) => !proposedSet.has(f.id))?.id ?? adjacentFactions[0].id;
    if (nextTarget !== cessionTargetFactionId) {
      cessionTargetFactionIdRef.current = nextTarget;
      setCessionTargetFactionId(nextTarget);
    }
  }, [
    cessionEditActive,
    cessionEditDirection,
    cessionSummary.adjacentFactionIds,
    cessionGeoState,
    addToast,
    exitCessionMode,
    requestAdjacentFactionIds,
    cessionTargetFactionId,
    diplomacy.cession_proposals,
    factions,
    user,
    seasonPhase,
    resetCessionState,
    syncCessionSelectedKeys,
  ]);

  useEffect(() => {
    if (!cessionConfirm) return;
    const isLeader = Boolean(user?.permissions.is_leader);
    const isVice = Boolean(user?.permissions.is_vice_leader);
    if (!sameCessionViewer(cessionConfirm.owner, user) || !user || user.faction_id <= 0 || seasonPhase !== 'active') {
      setCessionConfirm(null);
      return;
    }
    if (cessionConfirm.kind === 'propose') {
      if (confirmationStatus() === 'changed') {
        setCessionConfirm(null);
        return;
      }
      if (
        !canManageOutgoingCession(
          { direction: cessionConfirm.direction, mode: cessionConfirm.mode },
          isLeader,
          isVice
        )
      ) {
        setCessionConfirm(null);
      }
    } else if (cessionConfirm.kind === 'reject') {
      if (!isLeader && !isVice) {
        setCessionConfirm(null);
      }
    } else if (
      !canAcceptCession(
        { direction: cessionConfirm.direction, mode: cessionConfirm.mode },
        isLeader,
        isVice
      )
    ) {
      setCessionConfirm(null);
    }
  }, [cessionConfirm, user, seasonPhase, confirmationStatus]);

  useEffect(() => {
    if (!cessionPreview) return;
    const myFid = user?.faction_id ?? 0;
    if (
      !user ||
      myFid <= 0 ||
      (myFid !== cessionPreview.from_faction_id && myFid !== cessionPreview.to_faction_id)
    ) {
      cessionPreviewRef.current = null;
      setCessionPreview(null);
      requestOverlayRedraw();
    }
  }, [cessionPreview, user, requestOverlayRedraw]);

  const startCessionEdit = useCallback(
    (direction: CessionDirection = 'offer') => {
      if (timelapseModeRef.current) {
        addToast(
          'タイムラプス再生中は割譲範囲エディタを開けません。再生を終了してから操作してください',
          'info'
        );
        return;
      }
      const isRequest = direction === 'request';
      const curUser = stateRef.current.user;
      if (!curUser || curUser.faction_id <= 0) {
        addToast('勢力に所属している必要があります', 'error');
        return;
      }
      if (seasonPhase !== 'active') {
        addToast(
          seasonPhase === 'preparation'
            ? isRequest
              ? '準備フェーズ中は領土割譲を要求できません'
              : '準備フェーズ中は領土割譲を提案できません'
            : isRequest
              ? '凍結フェーズ中は領土割譲を要求できません'
              : '凍結フェーズ中は領土割譲を提案できません',
          'info'
        );
        return;
      }
      if (!curUser.permissions.is_leader && !curUser.permissions.is_vice_leader) {
        addToast(
          isRequest
            ? '領土割譲の要求は勢力主または副主のみ実行できます'
            : '領土割譲の提案は勢力主または副主のみ実行できます',
          'error'
        );
        return;
      }
      if (multiSelectRunningRef.current) {
        addToast('一括実行中は割譲範囲エディタを開けません', 'info');
        return;
      }
      const otherFactions = factions.filter((f) => f.id !== curUser.faction_id);
      if (otherFactions.length === 0) {
        addToast(
          isRequest ? '要求先となる他の勢力が存在しません' : '割譲先となる他の勢力が存在しません',
          'info'
        );
        return;
      }

      const initialTarget = 0;
      if (isRequest && (!buffersRef.current || !boardLoaded)) {
        addToast('盤面更新中のため接続可能勢力を確認できませんでした。再度お試しください', 'info');
        return;
      }

      // 新規編集の開始で未完了の割譲プレビュー要求を失効させる
      cancelPendingCessionPreview();
      if (autoPaintEditActiveRef.current) {
        exitAutoPaintEditMode(false);
      }
      exitMultiSelectModeRef.current();
      cessionRectDragRef.current = null;
      cessionCellStrokeRef.current = null;
      cessionSpacePanRef.current = false;
      setCessionSpacePan(false);
      cessionPreviewRef.current = null;
      setCessionPreview(null);
      setCessionConfirm(null);
      draftOwner.current = cessionOwner(curUser);
      cessionEditDirectionRef.current = direction;
      setCessionEditDirection(direction);
      cessionTargetFactionIdRef.current = initialTarget;
      setCessionTargetFactionId(initialTarget);
      cessionEditToolRef.current = 'cell';
      setCessionEditTool('cell');
      syncCessionSelectedKeys(new Set());
      closeModal();
      cessionEditActiveRef.current = true;
      setCessionEditActive(true);
      requestOverlayRedraw();
    },
    [
      addToast,
      autoPaintEditActiveRef,
      boardLoaded,
      buffersRef,
      cancelPendingCessionPreview,
      closeModal,
      exitAutoPaintEditMode,
      exitMultiSelectModeRef,
      factions,
      multiSelectRunningRef,
      requestOverlayRedraw,
      seasonPhase,
      stateRef,
      syncCessionSelectedKeys,
      timelapseModeRef,
    ]
  );

  const inspectCessionProposal = useCallback(
    async (proposalId: number) => {
      if (cessionBusyRef.current) return;
      const owner = stateRef.current.user;
      if (timelapseModeRef.current) {
        addToast('タイムラプス再生中は割譲提案のマップ確認を行えません', 'info');
        return;
      }
      cancelPendingCessionPreview();
      const summary = diplomacyRef.current.cession_proposals?.find((p) => p.id === proposalId);
      const fetchGen = cessionFetchGuardRef.current.begin(
        proposalId,
        summary ? [summary.from_faction_id, summary.to_faction_id] : []
      );
      if (!owner) return;
      const controller = new AbortController();
      pendingRead.current = { id: proposalId, generation: fetchGen, controller, response: false, owner: cessionOwner(owner) };
      try {
        const detail = await api.getCessionProposal(proposalId, controller.signal);
        if (pendingRead.current?.controller !== controller) return;
        pendingRead.current = null;
        if (
          unmountedRef.current ||
          timelapseModeRef.current ||
          !sameCessionViewer(owner, stateRef.current.user) ||
          !cessionFetchGuardRef.current.isCurrent(proposalId, fetchGen, [
            detail.from_faction_id,
            detail.to_faction_id,
          ])
        ) {
          return;
        }
        const myFid = stateRef.current.user?.faction_id ?? 0;
        if (myFid <= 0 || (myFid !== detail.from_faction_id && myFid !== detail.to_faction_id)) {
          return;
        }
        if (autoPaintEditActiveRef.current) {
          exitAutoPaintEditMode(false);
        }
        exitMultiSelectModeRef.current();
        cessionRectDragRef.current = null;
        cessionCellStrokeRef.current = null;
        cessionSpacePanRef.current = false;
        setCessionSpacePan(false);
        cessionEditActiveRef.current = false;
        setCessionEditActive(false);
        setCessionConfirm(null);
        cessionPreviewRef.current = detail;
        setCessionPreview(detail);
        closeModal();
        setPinnedFactionId(0);
        setSelectedCell(null);
        selectedInfoRef.current = null;
        notifyInspectListeners();
        const spans = detail.active_spans.length > 0 ? detail.active_spans : detail.lost_spans;
        if (spans.length > 0) {
          focusLogAreaSpansRef.current(spans);
        }
        requestOverlayRedraw();
      } catch (err) {
        if (
          unmountedRef.current ||
          !sameCessionViewer(owner, stateRef.current.user) ||
          !cessionFetchGuardRef.current.isCurrent(proposalId, fetchGen)
        ) {
          return;
        }
        reportCession(proposalId, cessionReadError(err), 'error');
        void forceRefreshMetadataRef.current();
      } finally {
        if (pendingRead.current?.controller === controller) pendingRead.current = null;
      }
    },
    [
      cancelPendingCessionPreview,
      reportCession,
      addToast,
      autoPaintEditActiveRef,
      closeModal,
      exitAutoPaintEditMode,
      exitMultiSelectModeRef,
      focusLogAreaSpansRef,
      forceRefreshMetadataRef,
      notifyInspectListeners,
      requestOverlayRedraw,
      selectedInfoRef,
      setPinnedFactionId,
      setSelectedCell,
      stateRef,
      timelapseModeRef,
      unmountedRef,
    ]
  );

  const handleRespondCessionDirect = useCallback(
    async (proposal: CessionProposalSummary, accept: boolean) => {
      if (cessionBusyRef.current) return;
      cancelPendingCessionPreview();
      const epoch = feedbackEpoch.current;
      const report = (message: string, level: 'info' | 'error') => {
        if (epoch === feedbackEpoch.current) reportCession(proposal.id, message, level);
      };
      const curUser = stateRef.current.user;
      const dir = normalizeCessionDirection(proposal.direction);
      const currentOfficer = () => {
        const latest = stateRef.current.user;
        if (unmountedRef.current || !latest || !sameCessionViewer(curUser, latest) ||
            (!latest.permissions.is_leader && !latest.permissions.is_vice_leader)) return null;
        return latest;
      };
      if (
        accept &&
        !canAcceptCession(
          { direction: dir, mode: proposal.mode },
          Boolean(curUser?.permissions.is_leader),
          Boolean(curUser?.permissions.is_vice_leader)
        )
      ) {
        report('全領土の割譲（併合）要求を承認できるのは勢力主のみです', 'error');
        return;
      }
      if (
        !accept &&
        (!curUser ||
          curUser.faction_id <= 0 ||
          (!curUser.permissions.is_leader && !curUser.permissions.is_vice_leader))
      ) {
        report('割譲の却下は勢力主または副主のみ実行できます', 'error');
        return;
      }
      const fetchGen = cessionFetchGuardRef.current.begin(proposal.id, [
        proposal.from_faction_id,
        proposal.to_faction_id,
      ]);
      cessionBusyRef.current = true;
      setCessionResponseId(proposal.id);
      const controller = new AbortController();
      pendingRead.current = {
        id: proposal.id, generation: fetchGen, controller, response: true, owner: curUser && cessionOwner(curUser),
      };
      const checkResponse = (detail?: CessionProposalDetail) => {
        if (controller.signal.aborted || unmountedRef.current) return null;
        const latest = currentOfficer();
        if (!latest) {
          if (sameCessionViewer(curUser, stateRef.current.user)) {
            report('割譲の操作権限が変更されました。勢力主または副主に確認してください', 'error');
          }
          return null;
        }
        if (!cessionFetchGuardRef.current.isCurrent(proposal.id, fetchGen,
          detail && [detail.from_faction_id, detail.to_faction_id])) {
          report('割譲の状況が変わりました。一覧を確認してください', 'info');
          return null;
        }
        return latest;
      };
      try {
        const detail = await api.getCessionProposal(proposal.id, controller.signal);
        if (pendingRead.current?.controller !== controller) return;
        // 詳細取得後の失効処理 POST は、画面離脱や WS で中断しない。
        pendingRead.current = null;
        const latest = checkResponse(detail);
        if (!latest) return;
        const detailDir = normalizeCessionDirection(detail.direction ?? dir);
        if (accept) {
          const detailIsReq = detailDir === 'request';
          if (
            !canAcceptCession(
              { direction: detailDir, mode: detail.mode },
              Boolean(latest.permissions.is_leader),
              Boolean(latest.permissions.is_vice_leader)
            )
          ) {
            report('全領土の割譲（併合）要求を承認できるのは勢力主のみです', 'error');
            return;
          }
          const preview = cessionPreviewRef.current;
          if (preview?.id === proposal.id) {
            cessionPreviewRef.current = detail;
            setCessionPreview(detail);
            requestOverlayRedraw();
          }
          if (detail.active_cell_count === 0) {
            const res = await api.respondCession(proposal.id, { accept: false, expire_if_empty: true }, latest);
            if (!currentOfficer()) return;
            if (res.expired) {
              report(
                detailIsReq
                  ? '要求対象の領土がすべて失われているため要求を取り消しました'
                  : '割譲対象の領土がすべて失われているため提案を取り消しました',
                'info'
              );
            }
            if (cessionPreviewRef.current?.id === proposal.id) {
              cessionPreviewRef.current = null;
              setCessionPreview(null);
              requestOverlayRedraw();
            }
            await forceRefreshMetadataRef.current();
            return;
          }
          const blockReason = resolveCessionAcceptBlockReason(detail, detailDir);
          if (blockReason) {
            report(blockReason, 'error');
            void forceRefreshMetadataRef.current();
            return;
          }
          if (!detail.confirmation_token) {
            report('割譲の確認情報を取得できませんでした。再読み込みしてください', 'error');
            return;
          }
          if (preview?.id === proposal.id && preview.confirmation_token !== detail.confirmation_token) {
            report('割譲対象が変わったため表示を更新しました。範囲と内容を確認して再度承認してください', 'info');
            return;
          }
          setCessionConfirm({
            kind: 'accept',
            owner: cessionOwner(latest),
            confirmationToken: detail.confirmation_token,
            direction: detailDir,
            proposalId: detail.id,
            fromFactionId: detail.from_faction_id,
            toFactionId: detail.to_faction_id,
            mode: detail.mode,
            cellCount: detail.active_cell_count,
            coreCount: detail.active_core_count,
            annexationMembers: detail.mode === 'all' ? formatAnnexationMembers(detail) : null,
            absorbedDebt:
              detail.mode === 'all' && typeof detail.from_points === 'number' && detail.from_points < 0
                ? detail.from_points
                : null,
            acceptedDebtFloor:
              detail.mode === 'all' && !detailIsReq && typeof detail.from_points === 'number'
                ? Math.min(0, detail.from_points)
                : null,
          });
          return;
        }
        if (cessionPreviewRef.current?.id === proposal.id) {
          cessionPreviewRef.current = detail;
          setCessionPreview(detail);
          requestOverlayRedraw();
        }
        setCessionConfirm({
          kind: 'reject',
          owner: cessionOwner(latest),
          direction: detailDir,
          proposalId: detail.id,
          fromFactionId: detail.from_faction_id,
          toFactionId: detail.to_faction_id,
          mode: detail.mode,
          cellCount: detail.active_cell_count,
          coreCount: detail.active_core_count,
          isExpired: detail.active_cell_count === 0,
        });
      } catch (err) {
        if (!checkResponse()) return;
        report(cessionReadError(err), 'error');
        void forceRefreshMetadataRef.current();
      } finally {
        if (pendingRead.current?.controller === controller) pendingRead.current = null;
        if (!controller.signal.aborted) {
          cessionBusyRef.current = false;
          if (!unmountedRef.current) setCessionResponseId(null);
        }
      }
    },
    [reportCession, cancelPendingCessionPreview, forceRefreshMetadataRef, requestOverlayRedraw, stateRef, unmountedRef]
  );

  const handleCancelCession = useCallback(
    async (proposalId: number, direction?: CessionDirection) => {
      if (cessionBusyRef.current) return;
      const owner = stateRef.current.user;
      const isRequest = normalizeCessionDirection(direction) === 'request';
      cessionBusyRef.current = true;
      setSubmitting(true);
      try {
        if (!owner) return;
        cancelPendingCessionPreview();
        await api.cancelCession(proposalId, owner);
        if (unmountedRef.current || !sameCessionViewer(owner, stateRef.current.user)) return;
        addToast(isRequest ? '割譲要求を取り下げました' : '割譲提案を取り下げました', 'info');
        if (cessionPreviewRef.current?.id === proposalId) {
          cessionPreviewRef.current = null;
          setCessionPreview(null);
          requestOverlayRedraw();
        }
        await forceRefreshMetadataRef.current();
      } catch (err) {
        if (unmountedRef.current || !sameCessionViewer(owner, stateRef.current.user)) return;
        addToast(
          err instanceof Error
            ? err.message
            : isRequest
              ? '割譲要求の取り下げに失敗しました'
              : '割譲提案の取り下げに失敗しました',
          'error'
        );
        void forceRefreshMetadataRef.current();
      } finally {
        cessionBusyRef.current = false;
        if (!unmountedRef.current) {
          setSubmitting(false);
        }
      }
    },
    [addToast, cancelPendingCessionPreview, forceRefreshMetadataRef, requestOverlayRedraw, stateRef, unmountedRef]
  );

  const confirmCessionAction = useCallback(async () => {
    const confirmTarget = cessionConfirm;
    if (!confirmTarget || cessionBusyRef.current) return;
    let status = confirmationStatus();
    if (status === 'ready' && confirmTarget.kind === 'propose' && !geometryCurrent()) {
      const saved = confirmedGeometry.current;
      const buf = buffersRef.current;
      if (!saved || !buf || !cessionGeoState) {
        status = 'pending';
      } else {
        status = verifyDraftAgainstLiveBoard(
          buf,
          cessionGeoState.seaCache.seaRegionIds,
          saved.terrain,
          saved.terrainWord,
          stateRef.current.user?.faction_id ?? 0,
          {
            direction: confirmTarget.direction,
            targetFactionId: confirmTarget.targetFactionId,
            mode: confirmTarget.mode,
            spans: confirmTarget.spans,
            cellCount: confirmTarget.cellCount,
            coreCount: confirmTarget.coreCount,
            totalCores: saved.totalCores,
            cores: saved.cores,
          }
        ).status;
      }
    }
    if (status === 'pending') {
      addToast('盤面更新中のため確認できませんでした。再度お試しください', 'info');
      return;
    }
    if (status === 'changed') {
      setCessionConfirm(null);
      addToast('領地が変わりました。割譲範囲を再確認してください', 'error');
      return;
    }
    const officer = stateRef.current.user;
    if (!sameCessionViewer(confirmTarget.owner, officer)) {
      resetCessionState();
      addToast('セッションまたは所属勢力が変わりました。割譲案を作り直してください', 'error');
      return;
    }
    const leader = Boolean(officer?.permissions.is_leader);
    const vice = Boolean(officer?.permissions.is_vice_leader);
    const allowed = confirmTarget.kind === 'propose'
      ? canManageOutgoingCession(confirmTarget, leader, vice)
      : confirmTarget.kind === 'accept'
        ? canAcceptCession(confirmTarget, leader, vice)
        : leader || vice;
    if (!allowed || !officer || (confirmTarget.kind !== 'propose' &&
        officer.faction_id !== (confirmTarget.direction === 'request'
          ? confirmTarget.fromFactionId : confirmTarget.toFactionId))) {
      setCessionConfirm(null);
      addToast('所属勢力または割譲の操作権限が変更されました', 'error');
      return;
    }
    // WS先着の取り下げ・成立や画面遷移後も、確定済み操作の再取得だけは行う。
    const origin = display.current;
    const id = confirmTarget.kind === 'propose' ? 0 : confirmTarget.proposalId;
    const generation = cessionFetchGuardRef.current.begin(id, confirmTarget.kind === 'propose'
      ? [officer.faction_id, confirmTarget.targetFactionId]
      : [confirmTarget.fromFactionId, confirmTarget.toFactionId]);
    const canApply = () => {
      if (unmountedRef.current || !sameCessionViewer(officer, stateRef.current.user)) return false;
      if (origin === display.current && cessionFetchGuardRef.current.isCurrent(id, generation)) return true;
      void forceRefreshMetadataRef.current();
      return false;
    };
    cessionBusyRef.current = true;
    setSubmitting(true);
    try {
      if (confirmTarget.kind === 'propose') {
        const curUser = stateRef.current.user;
        const targetId = confirmTarget.targetFactionId;
        if (!curUser || curUser.faction_id <= 0 || targetId <= 0) {
          setCessionConfirm(null);
          return;
        }
        const mode: CessionMode = confirmTarget.mode;
        const spans = mode === 'all' ? undefined : confirmTarget.spans;
        const targetName = factionMapRef.current.get(targetId)?.name ?? `勢力 #${targetId}`;
        if (confirmTarget.direction === 'request') {
          if (mode === 'all' && typeof confirmTarget.agreedDebtFloor !== 'number') {
            addToast('相手の勢力ポイント残高を確認できませんでした。画面を再読み込みして再試行してください', 'error');
            setCessionConfirm(null);
            return;
          }
          const res = await api.requestCession({
            from_faction_id: targetId,
            mode,
            spans,
            ...(mode === 'all' ? { agreed_debt_floor: confirmTarget.agreedDebtFloor as number } : {}),
          }, confirmTarget.owner);
          if (!canApply()) return;
          addToast(
            res.mode === 'all'
              ? `${targetName} に全領土の割譲（併合・${res.cell_count}マス）を要求しました`
              : `${targetName} に領土割譲（${res.cell_count}マス）を要求しました`,
            'success'
          );
        } else {
          const res = await api.proposeCession({
            target_faction_id: targetId,
            mode,
            spans,
            ...(mode === 'partial' ? { expected_core_count: confirmTarget.coreCount } : {}),
          }, confirmTarget.owner);
          if (!canApply()) return;
          addToast(
            res.mode === 'all'
              ? `${targetName} に全領土割譲（併合・${res.cell_count}マス）を提案しました`
              : `${targetName} に領土割譲（${res.cell_count}マス）を提案しました`,
            'success'
          );
        }
        resetCessionState();
        openFactionCessionModal();
        await forceRefreshMetadataRef.current();
      } else if (confirmTarget.kind === 'reject') {
        const isRequest = confirmTarget.direction === 'request';
        const res = await api.respondCession(confirmTarget.proposalId, {
          accept: false,
          expire_if_empty: confirmTarget.isExpired,
        }, confirmTarget.owner);
        if (!canApply()) return;
        const partnerId = isRequest ? confirmTarget.toFactionId : confirmTarget.fromFactionId;
        const partnerName =
          factionMapRef.current.get(partnerId)?.name ?? `勢力 #${partnerId}`;
        if (res.expired) {
          addToast(
            isRequest
              ? '対象領土がすべて失われていたため割譲要求を取り消しました'
              : '対象領土がすべて失われていたため割譲提案を取り消しました',
            'info'
          );
        } else {
          addToast(
            isRequest
              ? `${partnerName} からの割譲要求を却下しました`
              : `${partnerName} からの割譲提案を却下しました`,
            'info'
          );
        }
        setCessionConfirm(null);
        cessionFetchGuardRef.current.invalidateProposal(confirmTarget.proposalId);
        if (cessionPreviewRef.current?.id === confirmTarget.proposalId) {
          cessionPreviewRef.current = null;
          setCessionPreview(null);
          requestOverlayRedraw();
        }
        await forceRefreshMetadataRef.current();
      } else {
        const res = await api.respondCession(confirmTarget.proposalId, {
          accept: true,
          confirmation_token: confirmTarget.confirmationToken,
          ...(confirmTarget.mode === 'all' &&
          confirmTarget.direction !== 'request' &&
          typeof confirmTarget.acceptedDebtFloor === 'number'
            ? { accepted_debt_floor: confirmTarget.acceptedDebtFloor }
            : {}),
        }, confirmTarget.owner);
        if (!canApply()) return;
        if (confirmTarget.direction === 'request') {
          const toName =
            factionMapRef.current.get(confirmTarget.toFactionId)?.name ??
            `勢力 #${confirmTarget.toFactionId}`;
          addToast(
            res.is_annexation
              ? `${toName} への併合要求を承認しました（${res.ceded_cells ?? confirmTarget.cellCount}マス割譲・${res.transferred_members ?? 0}人が移籍）`
              : `${toName} へ領土（${res.ceded_cells ?? confirmTarget.cellCount}マス）を割譲しました`,
            'success'
          );
        } else {
          const fromName =
            factionMapRef.current.get(confirmTarget.fromFactionId)?.name ??
            `勢力 #${confirmTarget.fromFactionId}`;
          addToast(
            res.is_annexation
              ? `${fromName} を併合しました（${res.ceded_cells ?? confirmTarget.cellCount}マス獲得・${res.transferred_members ?? 0}人移籍）`
              : `${fromName} からの割譲（${res.ceded_cells ?? confirmTarget.cellCount}マス）を受け取りました`,
            'success'
          );
        }
        setCessionConfirm(null);
        cessionPreviewRef.current = null;
        setCessionPreview(null);
        closeModal();
        requestOverlayRedraw();
        await forceRefreshMetadataRef.current();
      }
    } catch (err) {
      if (!canApply()) return;
      const fallbackMsg =
        confirmTarget.kind === 'reject'
          ? confirmTarget.direction === 'request'
            ? '割譲要求の却下に失敗しました'
            : '割譲提案の却下に失敗しました'
          : '割譲操作に失敗しました';
      addToast(err instanceof Error ? err.message : fallbackMsg, 'error');
      setCessionConfirm(null);
      void forceRefreshMetadataRef.current();
    } finally {
      cessionBusyRef.current = false;
      if (!unmountedRef.current) {
        setSubmitting(false);
      }
    }
  }, [
    addToast,
    buffersRef,
    cessionConfirm,
    cessionGeoState,
    confirmationStatus,
    closeModal,
    factionMapRef,
    forceRefreshMetadataRef,
    geometryCurrent,
    openFactionCessionModal,
    requestOverlayRedraw,
    resetCessionState,
    stateRef,
    unmountedRef,
  ]);

  const selectAllCessionTerritory = useCallback(() => {
    const buf = buffersRef.current;
    const isRequest = cessionEditDirectionRef.current === 'request';
    const subjectFid = isRequest ? cessionTargetFactionIdRef.current : (user?.faction_id ?? 0);
    if (!buf || subjectFid <= 0) return;
    const snap = readRawCellsSnapshot(buf);
    if (!snap.ok) {
      addToast('盤面更新中のため領土を取得できませんでした', 'info');
      return;
    }
    const allKeys = collectAllFactionCellKeys(
      snap.value,
      buf.boardWidth,
      subjectFid,
      buf.boardHeight
    );
    if (allKeys.size === 0) {
      addToast(isRequest ? '相手勢力の領土がありません' : '自勢力の領土がありません', 'info');
      return;
    }
    syncCessionSelectedKeys(allKeys);
    playSelectSound();
  }, [addToast, buffersRef, syncCessionSelectedKeys, user?.faction_id]);

  const focusCessionSelectionOrFaction = useCallback(() => {
    if (cessionSelectedSpansRef.current.length > 0) {
      focusLogAreaSpansRef.current(cessionSelectedSpansRef.current);
    } else if (cessionEditDirectionRef.current === 'request' && cessionTargetFactionIdRef.current > 0) {
      focusFactionRef.current(cessionTargetFactionIdRef.current);
    } else if (myFaction) {
      focusFactionRef.current(myFaction.id);
    }
  }, [focusFactionRef, focusLogAreaSpansRef, myFaction]);

  const startCeasefireCessionPick = useCallback(
    (ctx: CeasefireCessionPickContext, initialSpans: ReadonlyArray<CessionSpan> = []) => {
      if (timelapseModeRef.current) {
        addToast(
          'タイムラプス再生中は割譲範囲を選択できません。再生を終了してから操作してください',
          'info'
        );
        ctx.onCancel();
        return;
      }
      const curUser = stateRef.current.user;
      if (!curUser || curUser.faction_id <= 0) {
        addToast('勢力に所属している必要があります', 'error');
        ctx.onCancel();
        return;
      }
      if (seasonPhase !== 'active') {
        addToast('開催中のみ割譲条件の範囲を選択できます', 'info');
        ctx.onCancel();
        return;
      }
      if (!curUser.permissions.is_leader && !curUser.permissions.is_vice_leader) {
        addToast('停戦条件の割譲範囲選択は勢力主または副主のみ実行できます', 'error');
        ctx.onCancel();
        return;
      }
      if (multiSelectRunningRef.current) {
        addToast('一括実行中は割譲範囲を選択できません', 'info');
        ctx.onCancel();
        return;
      }
      if (ctx.direction === 'request' && (!buffersRef.current || !boardLoaded)) {
        addToast('盤面更新中のため接続可能勢力を確認できませんでした。再度お試しください', 'info');
        ctx.onCancel();
        return;
      }

      cancelPendingCessionPreview();
      if (autoPaintEditActiveRef.current) {
        exitAutoPaintEditMode(false);
      }
      exitMultiSelectModeRef.current();
      cessionEditEpochRef.current += 1;
      cessionRectDragRef.current = null;
      cessionCellStrokeRef.current = null;
      cessionSpacePanRef.current = false;
      setCessionSpacePan(false);
      cessionPreviewRef.current = null;
      setCessionPreview(null);
      setCessionConfirm(null);
      draftOwner.current = cessionOwner(curUser);
      ceasefirePickRef.current = ctx;
      ceasefirePickActiveRef.current = true;
      setCeasefirePick(ctx);
      cessionEditDirectionRef.current = ctx.direction;
      setCessionEditDirection(ctx.direction);
      cessionTargetFactionIdRef.current = ctx.targetFactionId;
      setCessionTargetFactionId(ctx.targetFactionId);
      cessionEditToolRef.current = 'cell';
      setCessionEditTool('cell');
      const bw = buffersRef.current?.boardWidth ?? stateRef.current.boardWidth;
      const bh = buffersRef.current?.boardHeight ?? stateRef.current.boardHeight;
      const restored =
        initialSpans.length > 0 ? spansToCellKeys(initialSpans, bw, bh) : new Set<number>();
      syncCessionSelectedKeys(restored);
      closeModal();
      cessionEditActiveRef.current = true;
      setCessionEditActive(true);
      requestOverlayRedraw();
      if (initialSpans.length > 0) {
        focusLogAreaSpansRef.current(initialSpans);
      } else {
        focusFactionRef.current(
          ctx.direction === 'request' ? ctx.targetFactionId : curUser.faction_id
        );
      }
    },
    [
      addToast,
      autoPaintEditActiveRef,
      boardLoaded,
      buffersRef,
      cancelPendingCessionPreview,
      closeModal,
      exitAutoPaintEditMode,
      exitMultiSelectModeRef,
      focusFactionRef,
      focusLogAreaSpansRef,
      multiSelectRunningRef,
      requestOverlayRedraw,
      seasonPhase,
      stateRef,
      syncCessionSelectedKeys,
      timelapseModeRef,
    ]
  );

  const confirmCeasefireCessionPick = useCallback(() => {
    const ctx = ceasefirePickRef.current;
    if (!ctx) return;
    const owner = draftOwner.current;
    if (!owner || !sameCessionViewer(owner, stateRef.current.user)) {
      resetCessionState();
      ctx.onCancel();
      return;
    }
    if (!cessionSummary.selectedCount || !geometryBuffer || !cessionGeoState) return;
    const spans = [...cessionSelectedSpansRef.current];
    if (!geometryCurrent()) {
      const check = verifyDraftAgainstLiveBoard(
        geometryBuffer,
        cessionGeoState.seaCache.seaRegionIds,
        terrainGeneration,
        readTerrainWord(geometryBuffer),
        owner.faction_id,
        {
          direction: ctx.direction,
          targetFactionId: ctx.targetFactionId,
          mode: cessionSummary.isAnnexation ? 'all' : 'partial',
          spans,
          cellCount: cessionSummary.selectedCount,
          coreCount: cessionSummary.selectedCoreCount,
          totalCores: cessionSummary.totalCores,
        }
      );
      if (check.status === 'pending') {
        addToast('盤面更新中のため確認できませんでした。再度お試しください', 'info');
        return;
      }
      if (check.status === 'changed') {
        addToast('領地が変わりました。割譲範囲を再確認してください', 'error');
        return;
      }
    }
    const result: CeasefireCessionPickResult = {
      direction: ctx.direction,
      spans,
      cellCount: cessionSummary.selectedCount,
      coreCount: cessionSummary.selectedCoreCount,
      bbox: cessionSummary.bbox,
    };
    resetCessionState();
    ctx.onConfirm(result);
  }, [addToast, cessionGeoState, cessionSummary, geometryBuffer, geometryCurrent, resetCessionState, stateRef, terrainGeneration]);

  return {
    cessionEditActive,
    cessionEditActiveRef,
    cessionEditDirection,
    cessionEditDirectionRef,
    cessionTargetFactionId,
    setCessionTargetFactionId,
    cessionTargetFactionIdRef,
    ceasefirePick,
    ceasefirePickRef,
    ceasefirePickActiveRef,
    requestAdjacentFactionIds,
    requestAdjacentFactionIdSetRef,
    cessionEditTool,
    setCessionEditTool,
    cessionEditToolRef,
    cessionSpacePan,
    setCessionSpacePan,
    cessionSpacePanRef,
    cessionSelectedKeys,
    cessionSelectedKeysRef,
    cessionSelectedSpansRef,
    cessionRectDragRef,
    cessionCellStrokeRef,
    cessionEditEpochRef,
    cessionPreview,
    setCessionPreview,
    cessionPreviewRef,
    cessionBusy,
    cessionResponseId: pendingRead.current && !sameCessionViewer(pendingRead.current.owner, user)
      ? null : cessionResponseId,
    cessionFeedback,
    mapCessionFeedback: modal ? null : cessionFeedback,
    cessionBusyRef,
    cessionConfirm: checking && cessionConfirm?.kind === 'propose'
      ? { ...cessionConfirm, checking }
      : cessionConfirm,
    openCessionProposeConfirm: (draft: Omit<Extract<CessionConfirmState, { kind: 'propose' }>, 'owner'>) => {
      const owner = draftOwner.current;
      if (!owner || !sameCessionViewer(owner, stateRef.current.user)) return;
      if (!geometryBuffer || !cessionGeoState) return;
      const terrainWord = readTerrainWord(geometryBuffer);
      let cores: number[];
      if (!geometryCurrent()) {
        const check = verifyDraftAgainstLiveBoard(
          geometryBuffer,
          cessionGeoState.seaCache.seaRegionIds,
          terrainGeneration,
          terrainWord,
          owner.faction_id,
          {
            direction: draft.direction,
            targetFactionId: draft.targetFactionId,
            mode: draft.mode,
            spans: draft.spans,
            cellCount: draft.cellCount,
            coreCount: draft.coreCount,
            totalCores: cessionSummary.totalCores,
          }
        );
        if (check.status !== 'ready') {
          if (check.status === 'pending') {
            addToast('盤面更新中のため確認できませんでした。再度お試しください', 'info');
          } else {
            addToast('領地が変わりました。割譲範囲を再確認してください', 'error');
          }
          return;
        }
        cores = check.cores;
      } else {
        cores = selectedCoreKeys(cessionGeoState.cells, geometryBuffer.boardWidth, draft.spans);
      }
      confirmedGeometry.current = {
        buffer: geometryBuffer, terrain: terrainGeneration, terrainWord, totalCores: cessionSummary.totalCores,
        cores,
      };
      setCessionConfirm({ ...draft, owner, spans: draft.spans.map(([y, l, r]) => [y, l, r]) });
    },
    setCessionConfirm,
    cancelPendingCessionPreview,
    invalidateCessionProposal,
    cessionIsAnnexationRef,
    cessionSummary,
    readRawCellsSnapshot,
    syncCessionSelectedKeys,
    resetCessionState,
    exitCessionMode,
    startCessionEdit,
    startCeasefireCessionPick,
    confirmCeasefireCessionPick,
    inspectCessionProposal,
    handleRespondCessionDirect,
    handleCancelCession,
    confirmCessionAction,
    selectAllCessionTerritory,
    focusCessionSelectionOrFaction,
  };
}
