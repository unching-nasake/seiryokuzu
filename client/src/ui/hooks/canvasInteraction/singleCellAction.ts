import { Dispatch, StateUpdater } from 'preact/hooks';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { resolveSupport } from '../../../shared/diplomacy';
import { formatAp } from '../../../shared/apFormat';
import { ENEMY_REQUIRES_ADJACENCY_REASON } from '../../../shared/multiPaint';
import {
  ActionMode,
  CeasefireProposalDetail,
  CessionProposalDetail,
  DiplomacyState,
  FactionSummary,
  HoverInfo,
  MAX_LAYERS,
  DEFAULT_MAX_DEVELOPMENT,
  SeasonStatus,
  UserProfile,
  WireActionMode,
} from '../../../shared/protocol';
import { playSelectSound } from '../../../shared/sound';
import { PendingWarAction } from '../../appHelpers';
import { SentBatchActionQueueItem } from '../../useMultiSelectController';
import { isAtWarInDiplomacy } from '../serverEvent/helpers';
import { GlContextStatus, guardGlContextAction } from '../glContextGuard';
import { AddToastFn, RefBox } from '../useNotificationController';
import { sendSingleAction } from './sendSingleAction';
import { computeInspectConditionKey } from './useCanvasInspect';

export interface SingleCellActionStateSnapshot {
  singleSupport?: boolean;
  user: UserProfile | null;
  factions: FactionSummary[];
  diplomacy?: DiplomacyState;
  season: SeasonStatus;
  actionMode: ActionMode;
  selectedColorId: number;
  paintColorId: number | null;
  eyedropperActive: boolean;
  selectedCell: { x: number; y: number } | null;
  confirmTapMode: boolean;
  timelapseMode?: boolean;
  boardWidth?: number;
  boardHeight?: number;
}

export interface ExecuteSingleCellActionDeps {
  netWorkerRef: RefBox<Worker | null>;
  abandonEditActiveRef?: RefBox<boolean>;
  abandonPreviewOpenRef?: RefBox<boolean>;
  abandonBusyRef?: RefBox<boolean>;
  boardSyncedRef?: RefBox<boolean>;
  developmentGenRef?: RefBox<number>;
  boardSyncConnSeqRef?: RefBox<number | null>;
  stateRef: RefBox<SingleCellActionStateSnapshot>;
  glContextStatusRef?: RefBox<GlContextStatus>;
  glContextLossSeqRef?: RefBox<number>;
  liveViewGenRef?: RefBox<number>;
  nextActionIdRef: RefBox<number>;
  wsGenRef: RefBox<number>;
  sentActionQueueRef: RefBox<SentBatchActionQueueItem[]>;
  readCellOwnerAndTerrain: (
    x: number,
    y: number
  ) => { terrain: number; factionId: number; hasOldCore: boolean } | null;
  readLiveCellForBatch: (
    x: number,
    y: number,
    myFactionId: number
  ) => {
    terrain: number;
    factionId: number;
    colorId: number;
    layers: number;
    adjacent: boolean;
  } | null;
  checkLiveOverseasCoastalAccess: (x: number, y: number, myFactionId: number, targetFactionId: number) => boolean | null;
  openAuthModal: () => void;
  openFactionModal: () => void;
  setFactionSpawnCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  setPendingJoinFactionId: Dispatch<StateUpdater<number | null>>;
  setPendingWar: Dispatch<StateUpdater<PendingWarAction | null>>;
  setSelectedCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  addToast: AddToastFn;
}

export interface NormalBoardClickDeps {
  canvasRef: RefBox<HTMLCanvasElement | null>;
  rendererRef: RefBox<BoardGLRenderer | null>;
  stateRef: RefBox<SingleCellActionStateSnapshot>;
  liveViewGenRef?: RefBox<number>;
  hoverInfoRef: RefBox<HoverInfo | null>;
  selectedInfoRef: RefBox<HoverInfo | null>;
  cessionPreviewRef: RefBox<CessionProposalDetail | null>;
  ceasefirePreviewRef?: RefBox<CeasefireProposalDetail | null>;
  multiSelectActiveRef: RefBox<boolean>;
  multiSelectRunningRef: RefBox<boolean>;
  factionSpawnPickActiveRef: RefBox<boolean>;
  setFactionSpawnPickActive: Dispatch<StateUpdater<boolean>>;
  setFactionSpawnCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  readCellOwnerAndTerrain: (
    x: number,
    y: number
  ) => { terrain: number; factionId: number; hasOldCore: boolean } | null;
  pickColorAt: (x: number, y: number) => void;
  notifyInspectListeners: () => void;
  openFactionModal: () => void;
  setSelectedCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  setPinnedFactionId: Dispatch<StateUpdater<number>>;
  addToast: AddToastFn;
}

export interface HudClearanceInput {
  canvasTop: number;
  canvasHeight: number;
  cameraCy: number;
  cameraZoom: number;
  targetCellY: number;
  hudTop: number;
  topBarBottom: number;
  clearance?: number;
}

/** 操作モードと色指定からサーバー送信用の wireMode / wireColorId を決定する */
export function resolveWireAction(
  actionMode: ActionMode,
  canRecolor: boolean,
  selectedColorId: number,
  paintColorId: number | null
): { wireMode: WireActionMode; wireColorId: number } {
  if (actionMode === 2) {
    return { wireMode: 3, wireColorId: 0 };
  }
  const effPaintColor = actionMode === 0 && canRecolor ? paintColorId : null;
  const wireMode: WireActionMode = actionMode === 1 ? 1 : effPaintColor !== null ? 2 : 0;
  const wireColorId = actionMode === 1 ? selectedColorId : (effPaintColor ?? 0);
  return { wireMode, wireColorId };
}

let latestHudClearancePanSeq = 0;

/** タッチ選択時に下部 HUD と重なるセルを上方向へ逃がす最小シフト量（px）を計算する */
export function computeHudClearanceShift(input: HudClearanceInput): number {
  const clearance = input.clearance ?? 24;
  const cellCenterY =
    input.canvasTop +
    input.canvasHeight * 0.5 +
    (input.targetCellY + 0.5 - input.cameraCy) * input.cameraZoom;
  const cellBottomY = cellCenterY + input.cameraZoom * 0.5;
  const overlap = cellBottomY - (input.hudTop - clearance);
  if (overlap <= 0) return 0;
  const safeTop = input.topBarBottom + clearance;
  const maxShift = Math.max(0, cellCenterY - safeTop);
  const shift = Math.min(overlap, maxShift);
  return shift > 2 ? shift : 0;
}

/** 単発セルの塗り・色変更・勢力参加/設立アクションを検証し送信する */
export function executeSingleCellAction(
  deps: ExecuteSingleCellActionDeps,
  x: number,
  y: number,
  info: HoverInfo | null
): void {
  if (guardGlContextAction(deps.glContextStatusRef?.current, deps.addToast)) {
    return;
  }
  if (
    deps.abandonEditActiveRef?.current ||
    deps.abandonPreviewOpenRef?.current ||
    deps.abandonBusyRef?.current
  ) {
    return;
  }
  if (deps.boardSyncedRef && !deps.boardSyncedRef.current) {
    deps.addToast('盤面を同期中です。同期完了後に再度お試しください', 'info');
    return;
  }
  const cur = deps.stateRef.current;
  if (!cur.user) {
    deps.openAuthModal();
    return;
  }
  if (cur.user.faction_id <= 0) {
    const matchedInfo = info && info.x === x && info.y === y ? info : null;
    const cellMeta = matchedInfo
      ? {
          terrain: matchedInfo.terrain,
          factionId: matchedInfo.factionId,
          hasOldCore: matchedInfo.oldCoreFaction > 0 && matchedInfo.oldCoreTtl > 0,
        }
      : deps.readCellOwnerAndTerrain(x, y);
    const clickedFactionId = cellMeta?.factionId ?? 0;
    if (clickedFactionId > 0 && cur.factions.some((f) => f.id === clickedFactionId)) {
      if (cur.season.phase !== 'active') {
        deps.addToast(
          cur.season.phase === 'preparation'
            ? '準備フェーズ中は勢力へ参加できません'
            : '凍結フェーズ中は勢力へ参加できません',
          'info'
        );
        return;
      }
      deps.setPendingJoinFactionId(clickedFactionId);
      return;
    }
    if (cellMeta && cellMeta.terrain === 0) {
      deps.addToast(
        '海マスには勢力を設立できません。空き地（陸地）を選択してください',
        'info'
      );
      return;
    }
    if (cellMeta && cellMeta.terrain === 1 && clickedFactionId === 0) {
      if (cur.season.phase !== 'active') {
        deps.addToast(
          cur.season.phase === 'preparation'
            ? '準備フェーズ中は勢力を設立できません'
            : '凍結フェーズ中は勢力を設立できません',
          'info'
        );
        return;
      }
      if (cellMeta.hasOldCore) {
        deps.addToast(
          '他勢力の旧中核履歴が残っているマスには勢力を設立できません。別の空き地を選択してください',
          'info'
        );
        return;
      }
      deps.setFactionSpawnCell({ x, y });
      deps.setSelectedCell({ x, y });
      deps.openFactionModal();
      return;
    }
    deps.openFactionModal();
    return;
  }
  if (cur.season.phase !== 'active') {
    deps.addToast(
      cur.season.phase === 'preparation'
        ? '準備フェーズ中はマスを塗れません'
        : '盤面が凍結されているため操作できません',
      'error'
    );
    return;
  }
  if (cur.actionMode === 1 && !cur.user.permissions.can_recolor) {
    deps.addToast('所属勢力でマス色変更権限がありません', 'error');
    return;
  }
  const sameCoordInfo = info && info.x === x && info.y === y ? info : null;
  const expectedConditionKey = computeInspectConditionKey(cur);
  if (
    sameCoordInfo &&
    ((sameCoordInfo.inspectMode !== undefined && sameCoordInfo.inspectMode !== cur.actionMode) ||
      (sameCoordInfo.inspectConditionKey !== undefined &&
        sameCoordInfo.inspectConditionKey !== expectedConditionKey))
  ) {
    // モード切替・ルール/AP上限変更直後の旧 inspect 結果は流用せず、現条件の再照合完了を安全に待つ
    deps.addToast('操作条件の変更を反映中です。少し待ってから再度お試しください', 'info');
    return;
  }
  if (cur.actionMode === 2 && deps.developmentGenRef &&
      (!sameCoordInfo?.developmentGeneration ||
       sameCoordInfo.developmentGeneration !== deps.developmentGenRef.current)) {
    deps.addToast('開発度を同期中です。同期完了後に再度お試しください', 'info');
    return;
  }
  const matchedInfo = sameCoordInfo;
  let expectedOwner = matchedInfo?.supportOwner ?? undefined;
  let alliedReinforce = !!matchedInfo?.supportOwner && matchedInfo.supportOwner === matchedInfo.factionId;
  if (matchedInfo) {
    if (!matchedInfo.canExecute) {
      if (matchedInfo.blockedReason) {
        deps.addToast(matchedInfo.blockedReason, 'error');
      }
      return;
    }
    if ((cur.actionMode === 0 || cur.actionMode === 2) && matchedInfo.costAp > cur.user.ap) {
      deps.addToast(
        `APが不足しています（必要: ${formatAp(matchedInfo.costAp)} AP / 保有: ${formatAp(cur.user.ap)} AP）`,
        'error'
      );
      return;
    }
  } else {
    const live = deps.readLiveCellForBatch(x, y, cur.user.faction_id);
    if (live) {
      if (live.terrain === 0) {
        deps.addToast('海マスは塗れません', 'error');
        return;
      }
      if (cur.actionMode === 1) {
        if (live.factionId !== cur.user.faction_id) {
          deps.addToast('自勢力のマスのみ色変更できます', 'error');
          return;
        }
        if (live.colorId === cur.selectedColorId) {
          deps.addToast('現在と同じ色です', 'error');
          return;
        }
      } else if (cur.actionMode === 2) {
        if (live.factionId !== cur.user.faction_id) {
          deps.addToast('自勢力のマスのみ開発できます', 'error');
          return;
        }
        const maxDevCfg = cur.season.game_rules?.max_development ?? DEFAULT_MAX_DEVELOPMENT;
        if (maxDevCfg <= 1) {
          deps.addToast('現在マス開発は無効になっています', 'error');
          return;
        }
        deps.addToast('このマスの開発情報を確認中です。少し待ってから再度お試しください', 'info');
        return;
      } else {
        if (cur.user.ap <= 0) {
          deps.addToast(`APが不足しています（保有: ${formatAp(cur.user.ap)} AP）`, 'error');
          return;
        }
        const maxLayersCfg = cur.season.game_rules?.max_layers ?? MAX_LAYERS;
        alliedReinforce = !!cur.diplomacy && !!resolveSupport(
          cur.diplomacy, cur.user.faction_id, cur.singleSupport
        )?.reinforceAllies?.includes(live.factionId);
        if (alliedReinforce) expectedOwner = live.factionId;
        if ((live.factionId === cur.user.faction_id || alliedReinforce) && live.layers >= maxLayersCfg) {
          deps.addToast(`重ね塗りは最大${maxLayersCfg}層までです`, 'error');
          return;
        }
        if (
          live.factionId > 0 &&
          live.factionId !== cur.user.faction_id &&
          !alliedReinforce &&
          !live.adjacent &&
          deps.checkLiveOverseasCoastalAccess(x, y, cur.user.faction_id, live.factionId) === false
        ) {
          deps.addToast(ENEMY_REQUIRES_ADJACENCY_REASON, 'error');
          return;
        }
      }
    }
    if (cur.actionMode === 2) {
      deps.addToast('このマスの開発情報を確認中です。少し待ってから再度お試しください', 'info');
      return;
    }
  }
  const { wireMode, wireColorId } = resolveWireAction(
    cur.actionMode,
    cur.user.permissions.can_recolor,
    cur.selectedColorId,
    cur.paintColorId
  );
  if (
    matchedInfo &&
    matchedInfo.needsWarConfirm &&
    !isAtWarInDiplomacy(cur.diplomacy, cur.user.faction_id, matchedInfo.factionId)
  ) {
    deps.setPendingWar({
      x,
      y,
      mode: wireMode,
      colorId: wireColorId,
      ...(expectedOwner ? { expectedOwner } : {}),
      targetFactionId: matchedInfo.factionId,
      actorFactionId: cur.user.faction_id ?? undefined,
      costAp: matchedInfo.costAp,
      ...(deps.liveViewGenRef ? { liveViewGen: deps.liveViewGenRef.current } : {}),
    });
    return;
  }
  const hasMatchedInfo = Boolean(matchedInfo);
  sendSingleAction(deps, {
    x,
    y,
    mode: wireMode,
    colorId: wireColorId,
    costAp: hasMatchedInfo ? matchedInfo!.costAp : 1,
    costKnown: hasMatchedInfo,
    confirmWar: false,
    ...(hasMatchedInfo && (wireMode === 0 || wireMode === 2 || wireMode === 3)
      ? { warMaxCostAp: matchedInfo!.costAp }
      : {}),
    expectedOwner,
    reinforceOnly: alliedReinforce,
    disableAllianceSupport: cur.singleSupport === false,
    expectedFactionId: cur.user.faction_id,
    expectedUserId: cur.user.id,
    ...(cur.user.logout_id !== undefined ? { expectedLogoutId: cur.user.logout_id } : {}),
  });
}

/** エディタ外の通常盤面クリック（スポイト・勢力設立位置選択・2タップ確認・PC即時実行）を処理する */
export function handleNormalBoardClick(
  deps: NormalBoardClickDeps,
  pos: { x: number; y: number },
  isTouch: boolean,
  executeActionAt: (x: number, y: number, info: HoverInfo | null) => void
): void {
  if (deps.cessionPreviewRef.current !== null || deps.ceasefirePreviewRef?.current) {
    return;
  }

  const cur = deps.stateRef.current;
  if (
    cur.eyedropperActive &&
    (cur.actionMode === 1 || (cur.actionMode === 0 && Boolean(cur.user?.permissions.can_recolor))) &&
    !deps.multiSelectRunningRef.current
  ) {
    deps.pickColorAt(pos.x, pos.y);
    return;
  }

  if (deps.multiSelectActiveRef.current) {
    return;
  }

  if (deps.factionSpawnPickActiveRef.current) {
    const cellMeta = deps.readCellOwnerAndTerrain(pos.x, pos.y);
    if (!cellMeta) {
      deps.addToast('盤面更新中のため位置を取得できませんでした。再度お試しください', 'info');
      return;
    }
    if (cellMeta.terrain !== 1) {
      deps.addToast('海マスには勢力を設立できません。空き地（陸地）を選択してください', 'info');
      return;
    }
    if (cellMeta.factionId !== 0) {
      deps.addToast('すでに他勢力が占領しているマスです。空き地を選択してください', 'info');
      return;
    }
    if (cellMeta.hasOldCore) {
      deps.addToast(
        '他勢力の旧中核履歴が残っているマスには勢力を設立できません。別の空き地を選択してください',
        'info'
      );
      return;
    }
    deps.setFactionSpawnCell({ x: pos.x, y: pos.y });
    deps.selectedInfoRef.current = null;
    deps.setSelectedCell({ x: pos.x, y: pos.y });
    deps.setPinnedFactionId(0);
    deps.factionSpawnPickActiveRef.current = false;
    deps.setFactionSpawnPickActive(false);
    deps.notifyInspectListeners();
    playSelectSound();
    deps.openFactionModal();
    return;
  }

  // タッチ端末または「確認クリック」ON時: 1タップ目で選択＆点滅ハイライト、同じマス再タップで実行
  if (isTouch || cur.confirmTapMode) {
    if (cur.selectedCell && cur.selectedCell.x === pos.x && cur.selectedCell.y === pos.y) {
      executeActionAt(pos.x, pos.y, deps.selectedInfoRef.current ?? deps.hoverInfoRef.current);
    } else {
      deps.selectedInfoRef.current = null;
      deps.setSelectedCell({ x: pos.x, y: pos.y });
      deps.setPinnedFactionId(0);
      deps.notifyInspectListeners();
      playSelectSound();
      // モバイル等で下部HUD展開により選択マスが隠れる場合のみ、最小限上にパンして視認性を確保する
      if (isTouch) {
        const panSeq = ++latestHudClearancePanSeq;
        const targetCellX = pos.x;
        const targetCellY = pos.y;
        const startLiveViewGen = deps.liveViewGenRef?.current;
        const startBoardW = cur.boardWidth;
        const startBoardH = cur.boardHeight;
        const startRenderer = deps.rendererRef.current;
        const startCameraVersion = startRenderer?.cameraVersion;
        const startCx = startRenderer?.camera.cx;
        const startCy = startRenderer?.camera.cy;
        const startZoom = startRenderer?.camera.zoom;
        window.requestAnimationFrame(() => {
          window.requestAnimationFrame(() => {
            if (panSeq !== latestHudClearancePanSeq) return;
            const latest = deps.stateRef.current;
            if (latest.timelapseMode) return;
            if (
              !latest.selectedCell ||
              latest.selectedCell.x !== targetCellX ||
              latest.selectedCell.y !== targetCellY
            ) {
              return;
            }
            if (deps.liveViewGenRef?.current !== startLiveViewGen) return;
            if (latest.boardWidth !== startBoardW || latest.boardHeight !== startBoardH) return;
            const r = deps.rendererRef.current;
            const canvas = deps.canvasRef.current;
            if (!r || !canvas || r !== startRenderer) return;
            if (
              r.cameraVersion !== startCameraVersion ||
              r.camera.cx !== startCx ||
              r.camera.cy !== startCy ||
              r.camera.zoom !== startZoom
            ) {
              return;
            }
            const hudEl = document.querySelector('.bottom-hud');
            if (!hudEl) return;
            const hudRect = hudEl.getBoundingClientRect();
            const canvasRect = canvas.getBoundingClientRect();
            const topBarEl = document.querySelector('.top-bar');
            const shift = computeHudClearanceShift({
              canvasTop: canvasRect.top,
              canvasHeight: canvasRect.height,
              cameraCy: r.camera.cy,
              cameraZoom: r.camera.zoom,
              targetCellY,
              hudTop: hudRect.top,
              topBarBottom: topBarEl ? topBarEl.getBoundingClientRect().bottom : 0,
            });
            if (shift > 0) {
              r.panBy(0, -shift);
            }
          });
        });
      }
    }
    return;
  }

  // PC 通常クリック: 即座に実行
  executeActionAt(pos.x, pos.y, deps.hoverInfoRef.current);
}
