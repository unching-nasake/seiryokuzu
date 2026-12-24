import { useCallback, useEffect, useRef } from 'preact/hooks';
import { inspectContexts } from '../gameWorkers/inspectSync';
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

/** 同一マスの inspect 結果が現操作モード・ルール条件と一致するか照合するためのキーを生成する */
export function computeInspectConditionKey(
  cur: Pick<
    CanvasInspectStateSnapshot,
    'actionMode' | 'selectedColorId' | 'singleSupport' | 'user' | 'season'
  >,
  modeOverride?: ActionMode
): string {
  const mode = modeOverride ?? cur.actionMode;
  const colorPart = mode === 1 ? cur.selectedColorId : -1;
  const fid = cur.user?.faction_id ?? 0;
  const canRecolor = cur.user?.permissions.can_recolor ? 1 : 0;
  const canWar = cur.user?.permissions.can_declare_war ? 1 : 0;
  const support = cur.singleSupport === false ? 0 : 1;
  const rules = cur.season.game_rules;
  const cost = cur.season.cost_config;
  const effMaxAp = cur.season.effective_max_ap ?? cur.season.ap_config?.max_ap ?? '';
  return [
    mode,
    colorPart,
    fid,
    canRecolor,
    canWar,
    support,
    cur.season.phase,
    rules?.max_layers ?? '',
    rules?.max_development ?? '',
    cost?.claim_cost ?? '',
    cost?.reinforce_cost ?? '',
    cost?.dev_ap_base_cost ?? '',
    cost?.enemy_normal_multiplier ?? '',
    cost?.enemy_core_multiplier ?? '',
    cost?.encirclement_attack_discount_pct ?? '',
    effMaxAp,
  ].join('|');
}

export function buildInspectContext(cur: CanvasInspectStateSnapshot) {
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
    myFactionId: myFid,
    isLoggedIn: Boolean(cur.user),
    support: resolveSupport(cur.diplomacy, myFid, cur.singleSupport),
    warFactionIds: warIds,
    allWarPairs: cur.diplomacy.wars.map((w) => [w.faction_a, w.faction_b] as [number, number]),
    truceFactions,
    protectedFactions,
    canDeclareWar: Boolean(cur.user?.permissions.can_declare_war),
    canRecolor: Boolean(cur.user?.permissions.can_recolor),
  };
}

export function postInspect(
  worker: Worker, cur: CanvasInspectStateSnapshot, x: number, y: number,
  slot: InspectTarget, requestId: number
) {
  syncSeaSupplySupport(worker, resolveSeaSupplySupport(cur.diplomacy));
  let sent = inspectContexts.get(worker);
  const user = cur.user;
  // 外交・勢力一覧は不変スナップショット。AP や操作モードの変化では再送しない。
  if (!sent || sent.diplomacy !== cur.diplomacy || sent.factions !== cur.factions ||
      sent.userId !== user?.id || sent.factionId !== user?.faction_id ||
      sent.canDeclareWar !== user?.permissions.can_declare_war ||
      sent.canRecolor !== user?.permissions.can_recolor || sent.singleSupport !== cur.singleSupport ||
      sent.width !== cur.boardWidth || sent.height !== cur.boardHeight) {
    sent = {
      revision: requestId, diplomacy: cur.diplomacy, factions: cur.factions,
      userId: user?.id, factionId: user?.faction_id, singleSupport: cur.singleSupport,
      canDeclareWar: user?.permissions.can_declare_war, canRecolor: user?.permissions.can_recolor,
      width: cur.boardWidth, height: cur.boardHeight,
    };
    worker.postMessage({ type: 'setInspectContext', revision: requestId, context: buildInspectContext(cur) });
    inspectContexts.set(worker, sent);
  }
  const effectiveMode: ActionMode = slot === 'pendingWar' ? 0 : cur.actionMode;
  worker.postMessage({
    type: 'inspect', requestId, slot, x, y, revision: sent.revision,
    mode: effectiveMode,
    selectedColorId: cur.selectedColorId,
    encirclementCaptureTicks: cur.season.game_rules?.encirclement_capture_ticks,
    phase: cur.season.phase,
    costConfig: cur.season.cost_config,
    maxLayers: cur.season.game_rules?.max_layers,
    maxDevelopment: cur.season.game_rules?.max_development,
    conditionKey: computeInspectConditionKey(cur, effectiveMode),
  });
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
      postInspect(worker, cur, x, y, target, reqId);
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
    diplomacy,
    factions,
    user?.id,
    user?.faction_id,
    user?.permissions.can_declare_war,
    user?.permissions.can_recolor,
    requestInspect,
  ]);

  // 選択マスや操作モード変化時に選択中/ホバー中マスの詳細を再評価
  useEffect(() => {
    if (selectedCell) {
      requestInspect(selectedCell.x, selectedCell.y, 'selected');
    }
    if (rendererRef.current && rendererRef.current.hoverX >= 0 && rendererRef.current.hoverY >= 0) {
      requestInspect(rendererRef.current.hoverX, rendererRef.current.hoverY, 'hover');
    }
  }, [
    selectedCell,
    actionMode,
    selectedColorId,
    Boolean(user),
    user?.id,
    user?.faction_id,
    user?.permissions.can_declare_war,
    user?.permissions.can_recolor,
    stateRef.current.singleSupport,
    diplomacy,
    factions,
    season.phase,
    season.cost_config,
    season.game_rules?.max_layers,
    season.game_rules?.max_development,
    season.effective_max_ap,
    season.ap_config?.max_ap,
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
