import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { api, ApiError } from '../../shared/api';
import { compressCellKeysToSpans, MAX_CESSION_SPANS } from '../../shared/cession';
import {
  AbandonPreviewSummary,
  CELL_BYTES,
  CessionSpan,
  SeasonPhase,
  UserProfile,
} from '../../shared/protocol';
import { sabTrySnapshotRead, SharedBoardBuffers } from '../../shared/sab';
import { AddToastFn, RefBox } from './useNotificationController';

export type AbandonEditTool = 'rect' | 'cell' | 'erase' | 'pan';

export interface AbandonRectDragState {
  active: boolean;
  pointerId: number;
  mode: 'add' | 'remove';
  startX: number;
  startY: number;
  curX: number;
  curY: number;
  editEpoch?: number;
}

export interface AbandonCellStrokeState {
  active: boolean;
  pointerId: number;
  mode: 'add' | 'remove';
  visited: Set<number>;
  lastX: number;
  lastY: number;
  isTouch?: boolean;
  startedAt?: number;
  movedCell?: boolean;
  snapshotBefore?: Set<number>;
  editEpoch?: number;
}

export interface UseAbandonControllerParams {
  stateRef: RefBox<{
    user: UserProfile | null;
    boardWidth: number;
    boardHeight: number;
  }>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  user: UserProfile | null;
  seasonPhase: SeasonPhase;
  timelapseMode: boolean;
  timelapseModeRef: RefBox<boolean>;
  autoPaintEditActiveRef: RefBox<boolean>;
  exitAutoPaintEditMode: (restoreModal: boolean) => void;
  exitMultiSelectModeRef: RefBox<() => void>;
  resetCessionState: () => void;
  requestOverlayRedraw: () => void;
  closeModal: () => void;
  openFactionModal: () => void;
  forceRefreshMetadataRef: RefBox<() => Promise<void>>;
  addToast: AddToastFn;
}

/** 自勢力の占領地（非中核マス）を選択・見積もり・確認付きで一括放棄するコントローラ */
export function useAbandonController({
  stateRef,
  buffersRef,
  user,
  seasonPhase,
  timelapseMode,
  timelapseModeRef,
  autoPaintEditActiveRef,
  exitAutoPaintEditMode,
  exitMultiSelectModeRef,
  resetCessionState,
  requestOverlayRedraw,
  closeModal,
  openFactionModal,
  forceRefreshMetadataRef,
  addToast,
}: UseAbandonControllerParams) {
  const [abandonEditActive, setAbandonEditActive] = useState(false);
  const abandonEditActiveRef = useRef(false);
  abandonEditActiveRef.current = abandonEditActive;

  const [abandonEditTool, setAbandonEditTool] = useState<AbandonEditTool>('rect');
  const abandonEditToolRef = useRef<AbandonEditTool>('rect');
  abandonEditToolRef.current = abandonEditTool;

  const [abandonSpacePan, setAbandonSpacePan] = useState(false);
  const abandonSpacePanRef = useRef(false);
  abandonSpacePanRef.current = abandonSpacePan;

  const abandonSelectedKeysRef = useRef<Set<number>>(new Set());
  const abandonSelectedSpansRef = useRef<CessionSpan[]>([]);
  const abandonRectDragRef = useRef<AbandonRectDragState | null>(null);
  const abandonCellStrokeRef = useRef<AbandonCellStrokeState | null>(null);
  const abandonEditEpochRef = useRef(0);

  const [abandonSelectedCount, setAbandonSelectedCount] = useState(0);
  const [abandonSpanCount, setAbandonSpanCount] = useState(0);
  const [abandonBusy, setAbandonBusy] = useState(false);
  const abandonBusyRef = useRef(false);
  const [abandonPreview, setAbandonPreview] = useState<AbandonPreviewSummary | null>(null);
  const [abandonPreviewOpen, setAbandonPreviewOpen] = useState(false);
  const [abandonPreviewChangedNotice, setAbandonPreviewChangedNotice] = useState<string | null>(null);
  const previewReqGenRef = useRef(0);
  const opSeqRef = useRef(0);
  const activeOpIdRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      previewReqGenRef.current += 1;
      activeOpIdRef.current = 0;
      abandonBusyRef.current = false;
    };
  }, []);

  const syncAbandonSelectedKeys = useCallback(
    (nextSet: Set<number>) => {
      abandonSelectedKeysRef.current = nextSet;
      const bw = stateRef.current.boardWidth;
      const bh = stateRef.current.boardHeight;
      const spans = bw > 0 && bh > 0 && nextSet.size > 0 ? compressCellKeysToSpans(nextSet, bw, bh) : [];
      abandonSelectedSpansRef.current = spans;
      setAbandonSelectedCount(nextSet.size);
      setAbandonSpanCount(spans.length);
      requestOverlayRedraw();
    },
    [requestOverlayRedraw, stateRef]
  );

  const clearAbandonSelection = useCallback(() => {
    previewReqGenRef.current += 1;
    abandonEditEpochRef.current += 1;
    abandonRectDragRef.current = null;
    abandonCellStrokeRef.current = null;
    syncAbandonSelectedKeys(new Set());
    setAbandonPreview(null);
    setAbandonPreviewOpen(false);
    setAbandonPreviewChangedNotice(null);
  }, [syncAbandonSelectedKeys]);

  const resetAbandonState = useCallback(() => {
    previewReqGenRef.current += 1;
    activeOpIdRef.current = 0;
    abandonBusyRef.current = false;
    abandonEditEpochRef.current += 1;
    abandonRectDragRef.current = null;
    abandonCellStrokeRef.current = null;
    abandonSelectedKeysRef.current = new Set();
    abandonSelectedSpansRef.current = [];
    abandonEditActiveRef.current = false;
    setAbandonEditActive(false);
    setAbandonBusy(false);
    setAbandonSpacePan(false);
    abandonSpacePanRef.current = false;
    setAbandonSelectedCount(0);
    setAbandonSpanCount(0);
    setAbandonPreview(null);
    setAbandonPreviewOpen(false);
    setAbandonPreviewChangedNotice(null);
    requestOverlayRedraw();
  }, [requestOverlayRedraw]);

  const exitAbandonMode = useCallback(
    (returnToFaction: boolean) => {
      resetAbandonState();
      if (returnToFaction) openFactionModal();
    },
    [openFactionModal, resetAbandonState]
  );

  const startAbandonEdit = useCallback(() => {
    const curUser = stateRef.current.user;
    if (!curUser || curUser.faction_id <= 0) return;
    if (!curUser.permissions.is_leader && !curUser.permissions.is_vice_leader) {
      addToast('占領地の放棄は勢力主および副主のみ実行できます', 'error');
      return;
    }
    if (seasonPhase !== 'active') {
      addToast('開催中のみ占領地を放棄できます', 'error');
      return;
    }
    if (timelapseModeRef.current) {
      addToast('タイムラプス再生中は放棄範囲を選択できません', 'info');
      return;
    }
    if (autoPaintEditActiveRef.current) {
      exitAutoPaintEditMode(false);
    }
    exitMultiSelectModeRef.current();
    resetCessionState();
    resetAbandonState();
    closeModal();
    abandonEditActiveRef.current = true;
    setAbandonEditActive(true);
    setAbandonEditTool('rect');
    abandonEditToolRef.current = 'rect';
    requestOverlayRedraw();
  }, [
    addToast,
    autoPaintEditActiveRef,
    closeModal,
    exitAutoPaintEditMode,
    exitMultiSelectModeRef,
    requestOverlayRedraw,
    resetAbandonState,
    resetCessionState,
    seasonPhase,
    stateRef,
    timelapseModeRef,
  ]);

  const canManageAbandon = Boolean(
    user &&
      user.faction_id > 0 &&
      (user.permissions.is_leader || user.permissions.is_vice_leader)
  );

  useEffect(() => {
    if (!abandonEditActive) return;
    if (!canManageAbandon || timelapseMode || seasonPhase !== 'active') {
      resetAbandonState();
    }
  }, [abandonEditActive, canManageAbandon, resetAbandonState, seasonPhase, timelapseMode]);

  const readAbandonRawCells = useCallback(
    (buf: SharedBoardBuffers): { ok: true; value: Uint8Array } | { ok: false } => {
      const snap = sabTrySnapshotRead(buf.ctrl, () => new Uint8Array(buf.rawCells));
      return snap.ok ? { ok: true, value: snap.value } : { ok: false };
    },
    []
  );

  const requestAbandonPreview = useCallback(async () => {
    const curUser = stateRef.current.user;
    if (!curUser || curUser.faction_id <= 0 || abandonBusyRef.current) return;
    const spans = abandonSelectedSpansRef.current;
    if (spans.length === 0) {
      addToast('放棄する占領地を1マス以上選択してください', 'info');
      return;
    }
    if (spans.length > MAX_CESSION_SPANS) {
      addToast(`選択形状が複雑すぎます（${spans.length}/${MAX_CESSION_SPANS}）`, 'error');
      return;
    }
    const gen = ++previewReqGenRef.current;
    const opId = ++opSeqRef.current;
    activeOpIdRef.current = opId;
    abandonBusyRef.current = true;
    setAbandonBusy(true);
    try {
      const preview = await api.previewAbandonTerritory(curUser.faction_id, spans, curUser);
      if (!mountedRef.current || gen !== previewReqGenRef.current) return;
      setAbandonPreview(preview);
      setAbandonPreviewOpen(true);
      setAbandonPreviewChangedNotice(null);
    } catch (err) {
      if (!mountedRef.current || gen !== previewReqGenRef.current) return;
      addToast((err as Error).message || '放棄見積もりの取得に失敗しました', 'error');
    } finally {
      if (opId === activeOpIdRef.current) {
        activeOpIdRef.current = 0;
        abandonBusyRef.current = false;
        if (mountedRef.current) setAbandonBusy(false);
      }
    }
  }, [addToast, stateRef]);

  const confirmAbandon = useCallback(async () => {
    const curUser = stateRef.current.user;
    if (!curUser || curUser.faction_id <= 0 || abandonBusyRef.current) return;
    const preview = abandonPreview;
    const spans = [...abandonSelectedSpansRef.current];
    if (!preview || spans.length === 0 || preview.abandonable_count <= 0) return;

    const gen = ++previewReqGenRef.current;
    const opId = ++opSeqRef.current;
    activeOpIdRef.current = opId;
    abandonBusyRef.current = true;
    setAbandonBusy(true);
    try {
      const res = await api.confirmAbandonTerritory(
        curUser.faction_id,
        spans,
        preview.preview_token,
        curUser
      );
      if (!mountedRef.current || gen !== previewReqGenRef.current) return;
      addToast(`占領地 ${res.abandoned_count.toLocaleString()} マスを放棄しました`, 'success');
      resetAbandonState();
      await forceRefreshMetadataRef.current().catch(() => {});
    } catch (err) {
      if (!mountedRef.current || gen !== previewReqGenRef.current) return;
      if (err instanceof ApiError && err.status === 409) {
        try {
          const refreshed = await api.previewAbandonTerritory(curUser.faction_id, spans, curUser);
          if (!mountedRef.current || gen !== previewReqGenRef.current) return;
          setAbandonPreview(refreshed);
          setAbandonPreviewOpen(true);
          setAbandonPreviewChangedNotice(
            '選択範囲の状態が変化したため見積もりを更新しました。内容を確認して再度実行してください。'
          );
          addToast('状態が変化したため見積もりを更新しました。再確認してください', 'info');
          await forceRefreshMetadataRef.current().catch(() => {});
          return;
        } catch (previewErr) {
          if (!mountedRef.current || gen !== previewReqGenRef.current) return;
          addToast((previewErr as Error).message || (err as Error).message, 'error');
          return;
        }
      }
      addToast((err as Error).message || '占領地の放棄に失敗しました', 'error');
    } finally {
      if (opId === activeOpIdRef.current) {
        activeOpIdRef.current = 0;
        abandonBusyRef.current = false;
        if (mountedRef.current) setAbandonBusy(false);
      }
    }
  }, [abandonPreview, addToast, forceRefreshMetadataRef, resetAbandonState, stateRef]);

  useEffect(() => {
    if (!abandonEditActive) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing) {
        if (abandonBusyRef.current) return;
        e.preventDefault();
        if (abandonPreviewOpen) {
          setAbandonPreviewOpen(false);
        } else {
          exitAbandonMode(true);
        }
      } else if (e.code === 'Space' && !abandonPreviewOpen && !(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement || e.target instanceof HTMLSelectElement)) {
        e.preventDefault();
        abandonSpacePanRef.current = true;
        setAbandonSpacePan(true);
      }
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.code === 'Space') {
        abandonSpacePanRef.current = false;
        setAbandonSpacePan(false);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
    };
  }, [abandonEditActive, abandonPreviewOpen, exitAbandonMode]);

  // 盤面が読み込まれていない状態で放棄編集中なら即解除
  useEffect(() => {
    if (!abandonEditActive) return;
    if (!buffersRef.current) {
      resetAbandonState();
    }
  }, [abandonEditActive, buffersRef, resetAbandonState]);

  // セルバイトが自勢力の非中核マスかを確認する軽量ガード（テスト等で再利用可能）
  const isOwnOccupiedCellBytes = useCallback(
    (raw: Uint8Array, key: number, myFactionId: number): boolean => {
      const off = key * CELL_BYTES;
      if (off + CELL_BYTES > raw.length) return false;
      const terrain = raw[off] & 0x01;
      const isCore = (raw[off + 3] & 0x01) !== 0;
      const fid = raw[off + 4] | (raw[off + 5] << 8);
      return terrain === 1 && fid === myFactionId && !isCore;
    },
    []
  );

  return {
    abandonEditActive,
    abandonEditActiveRef,
    abandonEditTool,
    setAbandonEditTool,
    abandonEditToolRef,
    abandonSpacePan,
    setAbandonSpacePan,
    abandonSpacePanRef,
    abandonSelectedKeysRef,
    abandonSelectedSpansRef,
    abandonRectDragRef,
    abandonCellStrokeRef,
    abandonEditEpochRef,
    abandonSelectedCount,
    abandonSpanCount,
    abandonBusy,
    abandonPreview,
    abandonPreviewOpen,
    setAbandonPreviewOpen,
    abandonPreviewChangedNotice,
    readAbandonRawCells,
    syncAbandonSelectedKeys,
    clearAbandonSelection,
    resetAbandonState,
    exitAbandonMode,
    startAbandonEdit,
    requestAbandonPreview,
    confirmAbandon,
    isOwnOccupiedCellBytes,
  };
}
