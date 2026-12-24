import type { MinimapChange } from '../Minimap';
import { useCallback, useRef } from 'preact/hooks';
import { BoardGLRenderer } from '../../renderer/glRenderer';
import {
  ActionMode,
  HoverInfo,
  PALETTE_RGB_FLOAT,
  UserProfile,
} from '../../shared/protocol';
import { RefBox } from './useNotificationController';

export interface UseInspectBridgeParams {
  rendererRef: RefBox<BoardGLRenderer | null>;
  viewingArchiveRef: RefBox<boolean>;
  stateRef: RefBox<{
    selectedCell: { x: number; y: number } | null;
    pinnedFactionId: number;
    actionMode: ActionMode;
    selectedColorId: number;
    user: UserProfile | null;
  }>;
  hoverInfoRef: RefBox<HoverInfo | null>;
  selectedInfoRef: RefBox<HoverInfo | null>;
  nextInspectReqIdRef: RefBox<number>;
  hoverInspectReqIdRef: RefBox<number>;
}

/** セルインスペクト・ミニマップ購読と WebGL2 ホバー/選択ハイライト同期を管理するフック */
export function useInspectBridge({
  rendererRef,
  viewingArchiveRef,
  stateRef,
  hoverInfoRef,
  selectedInfoRef,
  nextInspectReqIdRef,
  hoverInspectReqIdRef,
}: UseInspectBridgeParams) {
  const inspectListenersRef = useRef<Set<() => void>>(new Set());
  const minimapListenersRef = useRef<Set<(change?: MinimapChange) => void>>(new Set());

  const subscribeInspect = useCallback((cb: () => void) => {
    inspectListenersRef.current.add(cb);
    return () => {
      inspectListenersRef.current.delete(cb);
    };
  }, []);

  const subscribeBoardChange = useCallback((cb: (change?: MinimapChange) => void) => {
    minimapListenersRef.current.add(cb);
    return () => {
      minimapListenersRef.current.delete(cb);
    };
  }, []);

  const notifyMinimapListeners = useCallback((change?: MinimapChange) => {
    for (const cb of minimapListenersRef.current) {
      cb(change);
    }
  }, []);

  const getActiveInfo = useCallback((): HoverInfo | null => {
    const sel = stateRef.current.selectedCell;
    const selInfo = selectedInfoRef.current;
    if (sel) {
      return selInfo && selInfo.x === sel.x && selInfo.y === sel.y ? selInfo : null;
    }
    return hoverInfoRef.current;
  }, [hoverInfoRef, selectedInfoRef, stateRef]);

  /** 選択セル・勢力点滅ハイライト・操作アクセント色を WebGL2 レンダラーへ同期 */
  const syncRendererHoverVisuals = useCallback(() => {
    const renderer = rendererRef.current;
    if (!renderer) return;
    // シーズンを跨ぐと同じ勢力IDが別の勢力に割り当てられる。
    if (viewingArchiveRef.current) {
      renderer.highlightFactionId = 0;
      renderer.selectedX = renderer.selectedY = -1;
      return;
    }
    const cur = stateRef.current;
    const activeInfo = getActiveInfo();
    // 海マス選択時は選択ハイライトを表示しないため、不要な連続アニメーション(rAF)も抑止する
    const selectedCell = cur.selectedCell;
    const showSelectedHighlight = selectedCell !== null && activeInfo?.terrain === 1;
    renderer.selectedX = showSelectedHighlight ? selectedCell.x : -1;
    renderer.selectedY = showSelectedHighlight ? selectedCell.y : -1;
    renderer.highlightFactionId =
      cur.pinnedFactionId > 0
        ? cur.pinnedFactionId
        : activeInfo && activeInfo.factionId > 0
          ? activeInfo.factionId
          : 0;

    if (cur.actionMode === 1) {
      const base = (cur.selectedColorId & 0xff) * 3;
      renderer.hoverAccent = [
        PALETTE_RGB_FLOAT[base] ?? 0.98,
        PALETTE_RGB_FLOAT[base + 1] ?? 0.96,
        PALETTE_RGB_FLOAT[base + 2] ?? 0.75,
      ];
    } else if (!activeInfo || activeInfo.terrain !== 1 || !activeInfo.canExecute) {
      renderer.hoverAccent = [0.72, 0.76, 0.84];
    } else if (activeInfo.factionId === 0) {
      renderer.hoverAccent = [0.08, 0.85, 0.56];
    } else if (activeInfo.factionId === (cur.user?.faction_id ?? -1)) {
      renderer.hoverAccent = [0.25, 0.62, 1.0];
    } else if (activeInfo.needsWarConfirm) {
      renderer.hoverAccent = [0.98, 0.65, 0.12];
    } else {
      renderer.hoverAccent = [0.98, 0.28, 0.30];
    }
  }, [getActiveInfo, rendererRef, stateRef, viewingArchiveRef]);

  const notifyInspectListeners = useCallback(() => {
    syncRendererHoverVisuals();
    for (const cb of inspectListenersRef.current) {
      cb();
    }
  }, [syncRendererHoverVisuals]);

  const clearHoverState = useCallback(() => {
    if (rendererRef.current) {
      rendererRef.current.hoverX = -1;
      rendererRef.current.hoverY = -1;
    }
    hoverInspectReqIdRef.current = ++nextInspectReqIdRef.current;
    if (hoverInfoRef.current !== null) {
      hoverInfoRef.current = null;
      notifyInspectListeners();
    }
  }, [hoverInfoRef, hoverInspectReqIdRef, nextInspectReqIdRef, notifyInspectListeners, rendererRef]);

  return {
    subscribeInspect,
    subscribeBoardChange,
    notifyMinimapListeners,
    getActiveInfo,
    syncRendererHoverVisuals,
    notifyInspectListeners,
    clearHoverState,
  };
}
