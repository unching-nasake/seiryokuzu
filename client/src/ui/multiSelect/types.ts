import { EncirclementTicksMap } from '../../shared/encirclement';
import { MultiSelectCell } from '../../shared/multiPaint';
import {
  ActionMode,
  CostConfig,
  DiplomacyState,
  FactionSummary,
  HoverInfo,
  SeasonPhase,
  SeasonStatus,
  UserProfile,
  WireActionMode,
} from '../../shared/protocol';
import { SharedBoardBuffers } from '../../shared/sab';
import { GlContextStatus } from '../hooks/glContextGuard';

export function batchWarTargetIds(targets: readonly { factionId: number }[]): ReadonlySet<number> {
  return new Set(targets.map(target => target.factionId));
}

export function sameBatchWarTargets(ids: ReadonlySet<number>, targets: readonly { factionId: number }[]): boolean {
  const latest = batchWarTargetIds(targets);
  return ids.size === latest.size && [...latest].every(id => ids.has(id));
}

export interface BatchWarActor {
  userId: number;
  logoutId?: string;
  factionId: number;
}

export function sameBatchWarActor(
  actor: BatchWarActor,
  user: UserProfile | null | undefined
): boolean {
  return Boolean(
    user &&
      user.id === actor.userId &&
      user.logout_id === actor.logoutId &&
      user.faction_id === actor.factionId
  );
}

export interface PendingBatchWar {
  factionIds: ReadonlySet<number>;
  revision: number;
  mode: ActionMode;
  colorId: number;
  userId: number;
  logoutId?: string;
  factionId: number;
}

export interface UnknownOutcomeBatchCell {
  // 成功応答後は、同じ操作の再試行ではなく残りの層だけを判定する。
  recheck?: 'snapshot' | 'success';
  /** 成功応答受信時点で開始済みの全盤面取得世代（これより後の全盤面なら成功後の状態と保証できる） */
  successSnapshotGen?: number;
  /** 成功応答の操作確定盤面版（これ以上の盤面版なら成功後の状態と保証できる） */
  successBoardVersion?: number;
  /** 操作確定盤面版を照合する物理接続世代 */
  successWsConnSeq?: number;
  actionId: number;
  wsGen: number;
  /** 送信時の本人・セッション・所属勢力（ユーザー切替後の誤復元を防ぐ） */
  userId?: number;
  logoutId?: string;
  factionId?: number;
  expectedOwner?: number;
  x: number;
  y: number;
  colorId?: number | null;
  selectionGen?: number;
  targetLayer?: number | null;
  expectedNextLayer?: number;
  maxLayers?: number;
  /** true の場合は塗り層ではなく開発度 (devCells) で再照合する */
  isDevelop?: boolean;
}

export interface SentBatchActionQueueItem {
  id: number;
  x: number;
  y: number;
  mode: WireActionMode;
  colorId: number;
  costAp: number;
  costKnown: boolean;
  expectedOwner?: number;
  warTargetFactionId?: number;
  warActorFactionId?: number;
  warScopeVersion?: bigint;
  // 外交状態は不変更新される。送信後に差し替わった一覧に旧ACKを適用しない。
  warDiplomacy?: DiplomacyState;
  batchActionId?: number;
  wasBatch?: boolean;
  timedOut?: boolean;
  /** 送信時の WebGL コンテキスト世代（描画喪失前の遅延 WAR_CONFIRM で確認モーダルを復活させないため） */
  glLossSeq?: number;
  /** 送信時のライブ表示世代（タイムラプス切替前の遅延 WAR_CONFIRM で確認モーダルを復活させないため） */
  liveViewGen?: number;
  /** 応答待機中に Tick 同期・完了イベントをまたいだか（旧 AP での上書きを防ぐ） */
  crossedTick?: boolean;
  /** 応答待機中に AP 付与通知等を受信し、応答内 AP を採用せず最新 /me 再照合が必要か */
  needsApRefresh?: boolean;
  /** 送信時にメインが受理していた Worker 物理接続番号（同一 wsGen 自動再接続での応答取り違え防止） */
  wsConnSeq?: number;
  batchActor?: Pick<UnknownOutcomeBatchCell, 'wsGen' | 'userId' | 'logoutId' | 'factionId'>;
  batchExpectedOwner?: number;
  batchSelectionGen?: number;
  batchTargetLayer?: number | null;
  batchExpectedNextLayer?: number;
  batchMaxLayers?: number;
}

export interface MultiSelectControllerStateSnapshot {
  singleSupport?: boolean;
  multiSupport?: boolean;
  boardWidth: number;
  boardHeight: number;
  user: UserProfile | null;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  myWarSet: ReadonlySet<number>;
  season: SeasonStatus;
  actionMode: ActionMode;
  selectedColorId: number;
  paintColorId: number | null;
}

export interface MultiSelectRectDragState {
  cameraVersion?: number;
  active: boolean;
  pointerId: number;
  mode: 'add' | 'remove';
  startX: number;
  startY: number;
  curX: number;
  curY: number;
  selectionGen?: number;
}

export interface MultiSelectCellStrokeState {
  active: boolean;
  pointerId: number;
  pointerType: string;
  mode: 'add' | 'remove';
  visited: Set<number>;
  cameraVersion?: number;
  lastX: number;
  lastY: number;
  snapshotBefore: Map<number, MultiSelectCell>;
  startedAt: number;
  movedCell: boolean;
  lastSoundAt: number;
  limitNotified: boolean;
  selectionGen?: number;
}

export interface BatchDiscountDebtMeta {
  source: 'ws' | 'profile';
  userId?: number;
  factionId?: number;
  seasonId?: number;
  mapGeneration?: number;
  /** 通知を受信した WS 接続世代（旧接続の遅延応答を拒否するため） */
  wsGen?: number;
  /** 送信元接続限定のバッチ終了確認に付与されるバッチID */
  batchId?: number;
  /** 残高・期限の更新順序を識別するサーバー側単調増加版 */
  debtVersion?: number;
  /** `/me` 時点でサーバー上の WS 接続に未終了で残っている `[conn_id, batch_id]` 一覧 */
  activeBatches?: ReadonlyArray<readonly [number, number]>;
  /** profile 取得開始時の更新版。飛行中に新しい更新が入っていたら古い profile を無視する */
  versionAtStart?: number;
}

export interface BatchDiscountDebtState {
  debtX100: number;
  expiresAtMs: number;
  known: boolean;
  userId?: number;
  factionId?: number;
  seasonId?: number;
  mapGeneration?: number;
  /** 適用済みのサーバー側残高版（より古い版での上書きを防ぐ） */
  debtVersion?: number;
  /** 送信元バッチ終了の確定確認待ち（一致する wsGen + batchId の ACK または接続別の未終了一覧で確定確認した回復 /me で解除） */
  pendingBatchEnd?: {
    wsGen: number;
    batchId: number;
    wsConnId?: number | null;
    versionAtEnd?: number;
    endedAtMs?: number;
  } | null;
}

export interface UseMultiSelectControllerDeps {
  buffersRef: { current: SharedBoardBuffers | null };
  encirclementTicksMapRef?: { current: EncirclementTicksMap };
  logicWorkerRef: { current: Worker | null };
  netWorkerRef: { current: Worker | null };
  glContextStatusRef?: { current: GlContextStatus };
  glContextLossSeqRef?: { current: number };
  discountDebtVersionRef?: { current: number };
  scheduleUserRefreshRef?: { current: () => void };
  refreshUserOnlyRef?: { current: () => Promise<UserProfile | null> };
  stateRef: { current: MultiSelectControllerStateSnapshot };
  wsConnectedRef: { current: boolean };
  boardSyncedRef?: { current: boolean };
  boardSyncConnSeqRef?: { current: number | null };
  wsGenRef: { current: number };
  wsConnIdRef?: { current: number | null };
  wsSessionIdentityRef?: { current: import('../hooks/gameWorkers/types').WsSessionIdentityState | null };
  sentActionQueueRef: { current: SentBatchActionQueueItem[] };
  nextActionIdRef: { current: number };
  timelapseModeRef: { current: boolean };
  autoPaintEditActiveRef: { current: boolean };
  unmountedRef: { current: boolean };
  selectedInfoRef: { current: HoverInfo | null };
  addToast: (
    text: string,
    kind?: 'info' | 'success' | 'error' | 'war',
    opts?: { title?: string; clickable?: boolean; sound?: boolean }
  ) => void;
  notifyInspectListeners: () => void;
  requestOverlayRedraw: () => void;
  resetAutoPaintEditSession: () => void;
  refreshFactionsNow: () => void;
  setModal: (next: 'auth' | 'faction') => void;
  setSelectedCell: (cell: null) => void;
  setPaintPaletteOpen: (open: boolean) => void;
  setEyedropperActive: (active: boolean) => void;
  actionMode: ActionMode;
  selectedColorId: number;
  user: UserProfile | null;
  factions: FactionSummary[];
  diplomacyWars: DiplomacyState['wars'];
  diplomacyAlliances?: DiplomacyState['alliances'];
  campaigns?: DiplomacyState['campaigns'];
  diplomacyTruces: DiplomacyState['truces'];
  seasonPhase: SeasonPhase;
  seasonCostConfig: CostConfig | undefined;
  maxLayers: number | undefined;
  oldCoreTtlTicks: number | undefined;
  encirclementCaptureTicks: number | undefined;
  initialCoreQuota: number | undefined;
  timelapseMode: boolean;
}
