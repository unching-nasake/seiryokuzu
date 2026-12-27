import { useCallback } from 'preact/hooks';
import { BoardGLRenderer } from '../../renderer/glRenderer';
import { computeSpansBoundsAndCount } from '../../shared/cession';
import {
  ActionMode,
  CELL_BYTES,
  CessionSpan,
  FactionClusterAnchor,
  readCellOldCoreTtl,
  UserProfile,
} from '../../shared/protocol';
import { sabTrySnapshotRead, SharedBoardBuffers } from '../../shared/sab';
import { AddToastFn, RefBox } from './useNotificationController';

export interface UseBoardNavigationParams {
  rendererRef: RefBox<BoardGLRenderer | null>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  logicWorkerRef: RefBox<Worker | null>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    actionMode: ActionMode;
    user: UserProfile | null;
  }>;
  timelapseModeRef: RefBox<boolean>;
  factionLabelsRef: RefBox<FactionClusterAnchor[]>;
  labelsStaleRef: RefBox<boolean>;
  labelRecomputeInFlightRef: RefBox<boolean>;
  recomputeTimerRef: RefBox<number | null>;
  pendingFocusFactionRef: RefBox<number | null>;
  focusFactionAnchorRef: RefBox<(fid: number) => void>;
  focusFactionRef: RefBox<(fid: number) => void>;
  focusLogAreaSpansRef: RefBox<(spans: ReadonlyArray<CessionSpan>) => boolean>;
  labelFailRetryCountRef: RefBox<number>;
  boardLabelVersionRef: RefBox<number>;
  inFlightLabelBoardVersionRef: RefBox<number>;
  labelGenRef: RefBox<number>;
  refreshHoverFromLastMouseRef: RefBox<() => void>;
  clearScheduledLabelRecompute: () => void;
  clearLabelFailRetry: () => void;
  setPaintColorId: (cid: number | null) => void;
  setPaintPaletteOpen: (open: boolean) => void;
  setSelectedColorId: (cid: number) => void;
  setEyedropperActive: (active: boolean) => void;
  addToast: AddToastFn;
}

/** 指定バウンディングボックスが画面の約60%に収まる中心座標とズーム倍率を計算する */
export function computeFocusBoundsView(
  minX: number,
  minY: number,
  maxX: number,
  maxY: number,
  cssW: number,
  cssH: number
): { cx: number; cy: number; targetZoom: number } {
  const cx = (minX + maxX + 1) * 0.5;
  const cy = (minY + maxY + 1) * 0.5;
  const spanW = Math.max(1, maxX - minX + 1);
  const spanH = Math.max(1, maxY - minY + 1);
  const safeW = Math.max(1, cssW);
  const safeH = Math.max(1, cssH);
  const fitZoom = Math.min((safeW * 0.6) / spanW, (safeH * 0.6) / spanH);
  const targetZoom = Math.min(18, fitZoom);
  return { cx, cy, targetZoom };
}

/** 勢力・範囲へのカメラ移動、セル読み取り、スポイト色取得、座標リンクコピー、ミニマップ操作を集約するフック */
export function useBoardNavigation({
  rendererRef,
  buffersRef,
  logicWorkerRef,
  stateRef,
  timelapseModeRef,
  factionLabelsRef,
  labelsStaleRef,
  labelRecomputeInFlightRef,
  recomputeTimerRef,
  pendingFocusFactionRef,
  focusFactionAnchorRef,
  focusFactionRef,
  focusLogAreaSpansRef,
  labelFailRetryCountRef,
  boardLabelVersionRef,
  inFlightLabelBoardVersionRef,
  labelGenRef,
  refreshHoverFromLastMouseRef,
  clearScheduledLabelRecompute,
  clearLabelFailRetry,
  setPaintColorId,
  setPaintPaletteOpen,
  setSelectedColorId,
  setEyedropperActive,
  addToast,
}: UseBoardNavigationParams) {
  const jumpToFactionAnchor = useCallback(
    (fid: number) => {
      if (fid <= 0) return;
      const anchor =
        factionLabelsRef.current.find((a) => a.factionId === fid && a.isPrimary) ??
        factionLabelsRef.current.find((a) => a.factionId === fid);
      if (!anchor) {
        addToast('この勢力の領土位置が見つかりません', 'info');
        return;
      }
      const minSide = Math.min(window.innerWidth, window.innerHeight);
      const targetZoom = Math.max(
        0.8,
        Math.min(10, (minSide * 0.45) / Math.max(anchor.spanW, anchor.spanH, 6))
      );
      rendererRef.current?.focusOn(anchor.centerX, anchor.centerY, targetZoom);
      refreshHoverFromLastMouseRef.current();
    },
    [addToast, factionLabelsRef, refreshHoverFromLastMouseRef, rendererRef]
  );
  focusFactionAnchorRef.current = jumpToFactionAnchor;

  const focusFaction = useCallback(
    (fid: number) => {
      if (fid <= 0) return;
      // 勢力名非表示中や再計算待ちの間に呼ばれた場合は、最新ラベル取得完了後にジャンプする
      if (
        !timelapseModeRef.current &&
        logicWorkerRef.current &&
        (labelsStaleRef.current || labelRecomputeInFlightRef.current || recomputeTimerRef.current !== null)
      ) {
        pendingFocusFactionRef.current = fid;
        if (labelsStaleRef.current || recomputeTimerRef.current !== null) {
          clearScheduledLabelRecompute();
          clearLabelFailRetry();
          labelFailRetryCountRef.current = 0;
          labelsStaleRef.current = false;
          labelRecomputeInFlightRef.current = true;
          inFlightLabelBoardVersionRef.current = boardLabelVersionRef.current;
          const labelGen = ++labelGenRef.current;
          logicWorkerRef.current.postMessage({ type: 'recomputeLabels', labelGen });
        }
        return;
      }
      jumpToFactionAnchor(fid);
    },
    [
      boardLabelVersionRef,
      clearLabelFailRetry,
      clearScheduledLabelRecompute,
      inFlightLabelBoardVersionRef,
      jumpToFactionAnchor,
      labelFailRetryCountRef,
      labelGenRef,
      labelRecomputeInFlightRef,
      labelsStaleRef,
      logicWorkerRef,
      pendingFocusFactionRef,
      recomputeTimerRef,
      timelapseModeRef,
    ]
  );
  focusFactionRef.current = focusFaction;

  const focusBounds = useCallback(
    (minX: number, minY: number, maxX: number, maxY: number) => {
      const cssSize = rendererRef.current?.getCssSize();
      const cssW = cssSize && cssSize.width > 0 ? cssSize.width : window.innerWidth;
      const cssH = cssSize && cssSize.height > 0 ? cssSize.height : window.innerHeight;
      const { cx, cy, targetZoom } = computeFocusBoundsView(minX, minY, maxX, maxY, cssW, cssH);
      pendingFocusFactionRef.current = null;
      rendererRef.current?.focusOn(cx, cy, targetZoom);
      refreshHoverFromLastMouseRef.current();
    },
    [pendingFocusFactionRef, refreshHoverFromLastMouseRef, rendererRef]
  );

  const focusLogAreaCells = useCallback(
    (cells: ReadonlyArray<[number, number]>): Array<[number, number]> => {
      const bw = buffersRef.current?.boardWidth ?? stateRef.current.boardWidth;
      const bh = buffersRef.current?.boardHeight ?? stateRef.current.boardHeight;
      const valid: Array<[number, number]> = [];
      let minX = bw;
      let maxX = -1;
      let minY = bh;
      let maxY = -1;
      for (const [cx, cy] of cells) {
        if (!Number.isInteger(cx) || !Number.isInteger(cy)) continue;
        if (cx < 0 || cy < 0 || cx >= bw || cy >= bh) continue;
        valid.push([cx, cy]);
        if (cx < minX) minX = cx;
        if (cx > maxX) maxX = cx;
        if (cy < minY) minY = cy;
        if (cy > maxY) maxY = cy;
      }
      if (valid.length === 0) {
        addToast('盤面範囲外の座標です', 'info');
        return [];
      }
      focusBounds(minX, minY, maxX, maxY);
      return valid;
    },
    [addToast, buffersRef, focusBounds, stateRef]
  );

  const focusLogAreaSpans = useCallback(
    (spans: ReadonlyArray<CessionSpan>): boolean => {
      const bw = buffersRef.current?.boardWidth ?? stateRef.current.boardWidth;
      const bh = buffersRef.current?.boardHeight ?? stateRef.current.boardHeight;
      const { cellCount, bbox } = computeSpansBoundsAndCount(spans, bw, bh);
      if (cellCount === 0 || !bbox) {
        addToast('盤面範囲外の座標です', 'info');
        return false;
      }
      focusBounds(bbox[0], bbox[1], bbox[2], bbox[3]);
      return true;
    },
    [addToast, buffersRef, focusBounds, stateRef]
  );
  focusLogAreaSpansRef.current = focusLogAreaSpans;

  const readCellOwnerAndTerrain = useCallback(
    (x: number, y: number): { terrain: number; factionId: number; hasOldCore: boolean } | null => {
      const buf = buffersRef.current;
      if (!buf) return null;
      const bw = buf.boardWidth;
      const bh = buf.boardHeight;
      if (x < 0 || y < 0 || x >= bw || y >= bh) return null;
      const snap = sabTrySnapshotRead(buf.ctrl, () => {
        const off = (y * bw + x) * CELL_BYTES;
        const raw = buf.rawCells;
        const oldCoreTtl = readCellOldCoreTtl(raw, off);
        const oldCoreFaction = raw[off + 6] | (raw[off + 7] << 8);
        return {
          terrain: raw[off] & 1,
          factionId: raw[off + 4] | (raw[off + 5] << 8),
          hasOldCore: oldCoreTtl > 0 && oldCoreFaction > 0,
        };
      });
      return snap.ok ? snap.value : null;
    },
    [buffersRef]
  );

  const pickColorAt = useCallback(
    (x: number, y: number) => {
      const cur = stateRef.current;
      if (cur.actionMode === 0 && !cur.user?.permissions.can_recolor) {
        setEyedropperActive(false);
        addToast('所属勢力でマス色変更権限がないため塗る色を指定できません', 'info');
        return;
      }
      const buf = buffersRef.current;
      if (!buf) return;
      const bw = buf.boardWidth;
      const bh = buf.boardHeight;
      if (x < 0 || x >= bw || y < 0 || y >= bh) return;
      const snap = sabTrySnapshotRead(buf.ctrl, () => {
        const off = (y * bw + x) * CELL_BYTES;
        const raw = buf.rawCells;
        return {
          terrain: raw[off] & 1,
          fid: raw[off + 4] | (raw[off + 5] << 8),
          colorId: raw[off + 1] & 0xff,
        };
      });
      if (!snap.ok) {
        addToast('盤面更新中のため色を取得できませんでした。再度お試しください', 'info');
        return;
      }
      const { terrain, fid, colorId } = snap.value;
      if (terrain !== 1) {
        addToast('海域からは色を拾えません', 'info');
        return;
      }
      if (fid === 0) {
        addToast('無所属の空き地からは色を拾えません', 'info');
        return;
      }
      if (cur.actionMode === 0) {
        setPaintColorId(colorId);
        setPaintPaletteOpen(false);
        setEyedropperActive(false);
        addToast(`塗る色にカラー #${colorId} をスポイトで取得しました`, 'info');
      } else {
        setSelectedColorId(colorId);
        setEyedropperActive(false);
        addToast(`カラー #${colorId} をスポイトで取得しました`, 'info');
      }
    },
    [addToast, buffersRef, setEyedropperActive, setPaintColorId, setPaintPaletteOpen, setSelectedColorId, stateRef]
  );

  const copyCoordLink = useCallback(
    (x: number, y: number) => {
      const url = new URL(window.location.href);
      url.searchParams.set('x', String(x));
      url.searchParams.set('y', String(y));
      const zoom = rendererRef.current?.camera.zoom;
      if (zoom !== undefined) {
        url.searchParams.set('z', zoom.toFixed(2));
      }
      if (!navigator.clipboard) {
        addToast('この環境ではクリップボードコピーを利用できません', 'error');
        return;
      }
      navigator.clipboard.writeText(url.toString()).then(
        () => addToast(`座標 (${x}, ${y}) のリンクをコピーしました`, 'success'),
        () => addToast('クリップボードへのコピーに失敗しました', 'error')
      );
    },
    [addToast, rendererRef]
  );

  const getMinimapGpuTex = useCallback(() => buffersRef.current?.gpuTex ?? null, [buffersRef]);
  const getMinimapCtrl = useCallback(() => buffersRef.current?.ctrl, [buffersRef]);
  const getMinimapViewport = useCallback(
    () => rendererRef.current?.getViewportBounds() ?? null,
    [rendererRef]
  );
  const handleMinimapJumpTo = useCallback(
    (bx: number, by: number) => {
      pendingFocusFactionRef.current = null;
      rendererRef.current?.focusOn(bx, by);
      refreshHoverFromLastMouseRef.current();
    },
    [pendingFocusFactionRef, refreshHoverFromLastMouseRef, rendererRef]
  );

  return {
    jumpToFactionAnchor,
    focusFaction,
    focusBounds,
    focusLogAreaCells,
    focusLogAreaSpans,
    readCellOwnerAndTerrain,
    pickColorAt,
    copyCoordLink,
    getMinimapGpuTex,
    getMinimapCtrl,
    getMinimapViewport,
    handleMinimapJumpTo,
  };
}
