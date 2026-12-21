import { useCallback, useEffect, useRef } from 'preact/hooks';
import { syncSeaSupplySupport } from '../gameWorkers/encirclementSync';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import {
  resolveSeaSupplySupport,
  resolveSupport,
} from '../../../shared/diplomacy';
import {
  ActionMode,
  DiplomacyState,
  FactionSummary,
  SeasonStatus,
  UserProfile,
} from '../../../shared/protocol';
import { PendingWarAction } from '../../appHelpers';
import { RefBox } from '../useNotificationController';

export type InspectTarget = 'hover' | 'selected' | 'pendingWar';

export interface CanvasInspectStateSnapshot {
  singleSupport?: boolean;
  boardWidth: number;
  boardHeight: number;
  user: UserProfile | null;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  season: SeasonStatus;
  actionMode: ActionMode;
  selectedColorId: number;
  selectedCell: { x: number; y: number } | null;
}

export interface InspectMessagePayload {
  type: 'inspect';
  requestId: number;
  slot: InspectTarget;
  x: number;
  y: number;
  myFactionId: number;
  isLoggedIn: boolean;
  mode: ActionMode;
  selectedColorId: number;
  support?: ReturnType<typeof resolveSupport>;
  warFactionIds: number[];
  allWarPairs: Array<[number, number]>;
  encirclementCaptureTicks: number | undefined;
  truceFactions: Array<{ factionId: number; remainingTicks: number }>;
  protectedFactions: Array<{ factionId: number; remainingTicks: number }>;
  canDeclareWar: boolean;
  canRecolor: boolean;
  phase: SeasonStatus['phase'];
  costConfig: SeasonStatus['cost_config'];
  maxLayers: number | undefined;
  maxDevelopment: number | undefined;
}

/** logicWorker へ送信する inspect メッセージのペイロードを組み立てる */
export function buildInspectPayload(
  cur: CanvasInspectStateSnapshot,
  x: number,
  y: number,
  target: InspectTarget,
  requestId: number
): InspectMessagePayload {
  const myFid = cur.user?.faction_id ?? 0;
  const warIds: number[] = [];
  const truceFactions: Array<{ factionId: number; remainingTicks: number }> = [];
  const protectedFactions: Array<{ factionId: number; remainingTicks: number }> = [];
  for (const f of cur.factions) {
    if ((f.protection_remaining_ticks ?? 0) > 0 && f.id !== myFid) {
      protectedFactions.push({
        factionId: f.id,
        remainingTicks: f.protection_remaining_ticks ?? 0,
      });
    }
  }
  if (myFid > 0) {
    for (const w of cur.diplomacy.wars) {
      if (w.faction_a === myFid) warIds.push(w.faction_b);
      if (w.faction_b === myFid) warIds.push(w.faction_a);
    }
    for (const t of cur.diplomacy.truces ?? []) {
      if (t.remaining_ticks <= 0) continue;
      if (t.faction_a === myFid) {
        truceFactions.push({ factionId: t.faction_b, remainingTicks: t.remaining_ticks });
      } else if (t.faction_b === myFid) {
        truceFactions.push({ factionId: t.faction_a, remainingTicks: t.remaining_ticks });
      }
    }
  }
  return {
    type: 'inspect',
    requestId,
    slot: target,
    x,
    y,
    myFactionId: myFid,
    isLoggedIn: Boolean(cur.user),
    mode: target === 'pendingWar' ? 0 : cur.actionMode,
    selectedColorId: cur.selectedColorId,
    support: resolveSupport(cur.diplomacy, myFid, cur.singleSupport),
    warFactionIds: warIds,
    allWarPairs: cur.diplomacy.wars.map((w) => [w.faction_a, w.faction_b] as [number, number]),
    encirclementCaptureTicks: cur.season.game_rules?.encirclement_capture_ticks,
    truceFactions,
    protectedFactions,
    canDeclareWar: Boolean(cur.user?.permissions.can_declare_war),
    canRecolor: Boolean(cur.user?.permissions.can_recolor),
    phase: cur.season.phase,
    costConfig: cur.season.cost_config,
    maxLayers: cur.season.game_rules?.max_layers,
    maxDevelopment: cur.season.game_rules?.max_development,
  };
}

export interface UseCanvasInspectParams {
  rendererRef: RefBox<BoardGLRenderer | null>;
  logicWorkerRef: RefBox<Worker | null>;
  stateRef: RefBox<CanvasInspectStateSnapshot>;
  user: UserProfile | null;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  season: SeasonStatus;
  actionMode: ActionMode;
  selectedColorId: number;
  selectedCell: { x: number; y: number } | null;
  pinnedFactionId: number;
  pendingWar: PendingWarAction | null;
  pendingWarRef: RefBox<PendingWarAction | null>;
  nextInspectReqIdRef: RefBox<number>;
  hoverInspectReqIdRef: RefBox<number>;
  hoverInspectFailedRef?: RefBox<boolean>;
  selectInspectReqIdRef: RefBox<number>;
  pendingWarInspectReqIdRef: RefBox<number>;
  refreshHoverFromLastMouseRef: RefBox<() => void>;
  refreshActiveInspectRef: RefBox<(slot?: InspectTarget) => void>;
  timelapseModeRef: RefBox<boolean>;
  clearHoverState: () => void;
  syncRendererHoverVisuals: () => void;
}

/** 盤面セルの inspect 要求・マウスホバー同期・レンダラー視覚同期を管理するサブフック */
export function useCanvasInspect({
  rendererRef,
  logicWorkerRef,
  stateRef,
  user,
  factions,
  diplomacy,
  season,
  actionMode,
  selectedColorId,
  selectedCell,
  pinnedFactionId,
  pendingWar,
  pendingWarRef,
  nextInspectReqIdRef,
  hoverInspectReqIdRef,
  hoverInspectFailedRef,
  selectInspectReqIdRef,
  pendingWarInspectReqIdRef,
  refreshHoverFromLastMouseRef,
  refreshActiveInspectRef,
  timelapseModeRef,
  clearHoverState,
  syncRendererHoverVisuals,
}: UseCanvasInspectParams) {
  const lastMouseClientRef = useRef<{ x: number; y: number } | null>(null);

  const requestInspect = useCallback(
    (x: number, y: number, target: InspectTarget = 'hover') => {
      const worker = logicWorkerRef.current;
      if (!worker || timelapseModeRef.current) return;
      const reqId = ++nextInspectReqIdRef.current;
      if (target === 'selected') {
        selectInspectReqIdRef.current = reqId;
      } else if (target === 'pendingWar') {
        pendingWarInspectReqIdRef.current = reqId;
      } else {
        hoverInspectReqIdRef.current = reqId;
        if (hoverInspectFailedRef) hoverInspectFailedRef.current = false;
      }
      const cur = stateRef.current;
      syncSeaSupplySupport(worker, resolveSeaSupplySupport(cur.diplomacy));
      worker.postMessage(buildInspectPayload(cur, x, y, target, reqId));
    },
    [
      hoverInspectFailedRef,
      hoverInspectReqIdRef,
      logicWorkerRef,
      nextInspectReqIdRef,
      pendingWarInspectReqIdRef,
      selectInspectReqIdRef,
      stateRef,
      timelapseModeRef,
    ]
  );

  /** 指定クライアント座標に対応する盤面セルへホバー表示と inspect を同期する */
  const syncMouseHoverAt = useCallback(
    (clientX: number, clientY: number) => {
      const renderer = rendererRef.current;
      if (!renderer || timelapseModeRef.current) return;
      const bw = stateRef.current.boardWidth;
      const bh = stateRef.current.boardHeight;
      const pos = renderer.screenToBoard(clientX, clientY);
      if (pos.x >= 0 && pos.x < bw && pos.y >= 0 && pos.y < bh) {
        if (
          renderer.hoverX !== pos.x ||
          renderer.hoverY !== pos.y ||
          hoverInspectFailedRef?.current
        ) {
          renderer.hoverX = pos.x;
          renderer.hoverY = pos.y;
          if (hoverInspectFailedRef) hoverInspectFailedRef.current = false;
          requestInspect(pos.x, pos.y);
        }
      } else {
        clearHoverState();
      }
    },
    [clearHoverState, hoverInspectFailedRef, rendererRef, requestInspect, stateRef, timelapseModeRef]
  );

  const refreshHoverFromLastMouse = useCallback(() => {
    const pt = lastMouseClientRef.current;
    if (!pt) return;
    syncMouseHoverAt(pt.x, pt.y);
  }, [syncMouseHoverAt]);
  refreshHoverFromLastMouseRef.current = refreshHoverFromLastMouse;

  refreshActiveInspectRef.current = (slot?: InspectTarget) => {
    if (timelapseModeRef.current) return;
    const cur = stateRef.current;
    if ((!slot || slot === 'selected') && cur.selectedCell) {
      requestInspect(cur.selectedCell.x, cur.selectedCell.y, 'selected');
    }
    const r = rendererRef.current;
    if ((!slot || slot === 'hover') && r && r.hoverX >= 0 && r.hoverY >= 0) {
      requestInspect(r.hoverX, r.hoverY, 'hover');
    }
    const pw = pendingWarRef.current;
    if ((!slot || slot === 'pendingWar') && pw) {
      requestInspect(pw.x, pw.y, 'pendingWar');
    }
  };

  useEffect(() => {
    if (!pendingWar) return;
    requestInspect(pendingWar.x, pendingWar.y, 'pendingWar');
  }, [
    pendingWar?.x,
    pendingWar?.y,
    season.cost_config,
    season.phase,
    season.game_rules?.max_layers,
    stateRef.current.singleSupport,
    diplomacy.wars,
    diplomacy.alliances,
    diplomacy.campaigns,
    diplomacy.truces,
    factions,
    user?.faction_id,
    user?.permissions.can_declare_war,
    user?.permissions.can_recolor,
    requestInspect,
  ]);

  // 選択マスや操作モード変化時に選択中/ホバー中マスの詳細を再評価
  useEffect(() => {
    if (selectedCell) {
      requestInspect(selectedCell.x, selectedCell.y, 'selected');
    } else if (rendererRef.current && rendererRef.current.hoverX >= 0 && rendererRef.current.hoverY >= 0) {
      requestInspect(rendererRef.current.hoverX, rendererRef.current.hoverY, 'hover');
    }
  }, [
    selectedCell,
    actionMode,
    selectedColorId,
    Boolean(user),
    user?.faction_id,
    user?.permissions.can_declare_war,
    user?.permissions.can_recolor,
    stateRef.current.singleSupport,
    diplomacy.wars,
    diplomacy.alliances,
    diplomacy.campaigns,
    diplomacy.truces,
    factions,
    season.phase,
    season.cost_config,
    season.game_rules?.max_layers,
    rendererRef,
    requestInspect,
  ]);

  // WebGL2 レンダラーへ選択セル・勢力点滅ハイライト・操作アクセント色を同期
  useEffect(() => {
    syncRendererHoverVisuals();
  }, [selectedCell, pinnedFactionId, actionMode, selectedColorId, user?.faction_id, syncRendererHoverVisuals]);

  return {
    lastMouseClientRef,
    syncMouseHoverAt,
    refreshHoverFromLastMouse,
  };
}
