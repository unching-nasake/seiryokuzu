import { planMultiSelectChunks } from '../shared/multiPaint/planner';
import { unpackSelection } from '../shared/multiPaint/selectionTransfer';
import { captureAutoPaint, resetClusterSnapshot, type CaptureRequest } from './captureAutoPaint';
import {
  applyAttackDiscount,
  buildEncirclementTicksMap,
  buildWarAdjacencyMap,
  clearEncirclementFactionCache,
  clearEncirclementFactionCaches,
  computeEffectiveEncirclementDiscountPct,
  createEncirclementScanCache,
  EncirclementScanCache,
  EncirclementTicksMap,
  findNearestOverseasCoastalCells,
  getCellEncirclementTicks,
  hasOwnCoreConnectedSeaSupply,
  supplyDependenciesFor,
  hasSuppliedAdjacentFaction,
  isCellEncircled,
  isCellSupplied,
  pruneEncirclementTicksOnCellBytes,
} from '../shared/encirclement';
import {
  AllianceSupport,
  nonAggressionBlockReason,
  SeaSupplySupport,
  supportedDistance,
} from '../shared/diplomacy';
import { computeFactionLabelAnchors } from '../shared/factionLabels';

// 同一版の要求は同じ交戦ペア配列を参照する。包囲判定が必要なときだけ索引を作る。
const warIndexes = new WeakMap<Array<[number, number]>, Map<number, Set<number>>>();

function getCachedWarAdjacencyMap(pairs: Array<[number, number]>): Map<number, Set<number>> {
  let index = warIndexes.get(pairs);
  if (!index) {
    index = buildWarAdjacencyMap(pairs);
    warIndexes.set(pairs, index);
  }
  return index;
}
import {
  computeActionCost,
  computeCoreDistanceAddedAp,
  computeEnemyCaptureCost,
  computeOverseasCoastalCoreDistance,
  DEFAULT_COST_CONFIG,
  ENEMY_REQUIRES_ADJACENCY_REASON,
  MultiSelectCell,
  MultiSelectPlan,
} from '../shared/multiPaint';
import {
  ActionMode,
  CELL_BYTES,
  computeCellTickIncome,
  computeDevelopApCost,
  CostConfig,
  DEFAULT_BOARD_SIZE,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  DEFAULT_MAX_DEVELOPMENT,
  FactionClusterAnchor,
  FALLBACK_DEV_PATCH_STRIDE,
  FALLBACK_PATCH_STRIDE,
  HoverInfo,
  MAX_LAYERS,
  PALETTE_SIZE,
  readCellAssimilationTicks,
  readCellOldCoreTtl,
} from '../shared/protocol';
import { developmentSequence } from '../shared/developmentSequence';
import { MAX_BOARD_SIZE, sabLoadSeq, sabTrySnapshotRead, sabTrySnapshotReadWithSeq } from '../shared/sab';
import {
  CHUNK_SIZE,
  findNearestOwnedDistanceInChunks,
  LogicChunkIndex,
  planDistances,
} from './logicChunkIndex';

interface InitMsg {
  captureId?: number;
  type: 'init';
  boardWidth: number;
  boardHeight: number;
  rawCellsBuffer?: SharedArrayBuffer | ArrayBuffer;
  devCellsBuffer?: SharedArrayBuffer | ArrayBuffer;
  ctrlBuffer?: SharedArrayBuffer;
  skipInitialLabels?: boolean;
  labelGen?: number;
}

interface PatchFallbackMsg {
  type: 'patchFallback';
  boardWidth: number;
  boardHeight: number;
  count: number;
  patchBytes: ArrayBuffer;
  boardVersion?: number;
  preserveEncirclementTicks?: boolean;
}

interface PatchSabDirtyMsg {
  type: 'patchSabDirty';
  boardWidth: number;
  boardHeight: number;
  dirtyCells: ArrayBuffer;
  writtenSeq?: number;
  boardVersion?: number;
  preserveEncirclementTicks?: boolean;
}

type InspectContext = Pick<InspectMsg,
  'myFactionId' | 'isLoggedIn' | 'support' | 'warFactionIds' | 'allWarPairs' |
  'truceFactions' | 'protectedFactions' | 'canDeclareWar' | 'canRecolor'
>;
let inspectContext: { revision: number; context: InspectContext } | undefined;

interface InspectMsg {
  revision?: number;
  type: 'inspect';
  requestId: number;
  slot?: 'hover' | 'selected' | 'pendingWar';
  x: number;
  y: number;
  myFactionId: number;
  isLoggedIn?: boolean;
  mode: ActionMode;
  selectedColorId: number;
  support?: AllianceSupport;
  seaSupplySupport?: SeaSupplySupport;
  allianceGroups?: number[][];
  protectorates?: Array<{ suzerain_faction_id: number; protectorate_faction_id: number }>;
  warFactionIds: number[];
  allWarPairs?: Array<[number, number]>;
  encirclementCaptureTicks?: number;
  truceFactions?: Array<{ factionId: number; remainingTicks: number }>;
  protectedFactions?: Array<{ factionId: number; remainingTicks: number }>;
  canDeclareWar: boolean;
  canRecolor: boolean;
  phase: 'preparation' | 'active' | 'frozen';
  costConfig?: CostConfig;
  maxLayers?: number;
  maxDevelopment?: number;
  conditionKey?: string;
}

interface RecomputeLabelsMsg {
  type: 'recomputeLabels';
  labelGen?: number;
}

interface ComputeLabelsFromSnapshotMsg {
  type: 'computeLabelsFromSnapshot';
  owners?: Uint16Array;
  boardWidth: number;
  boardHeight: number;
  rawCellsBuffer?: ArrayBuffer;
  labelGen?: number;
}

interface PlanMultiSelectMsg {
  supplyCutAbandonTicks?: number;
  type: 'planMultiSelect';
  requestId: number;
  cells: MultiSelectCell[] | Int32Array;
  myFactionId: number;
  isLoggedIn?: boolean;
  mode: ActionMode;
  selectedColorId: number;
  support?: AllianceSupport;
  seaSupplySupport?: SeaSupplySupport;
  allianceGroups?: number[][];
  protectorates?: Array<{ suzerain_faction_id: number; protectorate_faction_id: number }>;
  warFactionIds: number[];
  allWarPairs?: Array<[number, number]>;
  encirclementCaptureTicks?: number;
  truceFactions?: Array<{ factionId: number; remainingTicks: number }>;
  protectedFactions?: Array<{ factionId: number; remainingTicks: number }>;
  canDeclareWar: boolean;
  canRecolor: boolean;
  phase: 'preparation' | 'active' | 'frozen';
  costConfig?: CostConfig;
  maxLayers?: number;
  maxDevelopment?: number;
  targetLayers?: number | null;
  initialCoreRemaining?: number;
  allyInitialCoreRemaining?: Readonly<Record<number, number>>;
  oldCoreTtlTicks?: number;
  availableAp: number;
  initialDiscountDebtX100?: number;
  discountDebtKnown?: boolean;
}

interface InvalidateSabCacheMsg {
  type: 'invalidateSabCache';
  resetTerrain?: boolean;
  clearEncirclementTicks?: boolean;
}

interface SetEncirclementTicksMsg {
  type: 'setEncirclementTicks';
  contentId?: number;
  cells: Array<[number, number, number]>;
  boardVersion?: number;
}

type LogicInbound =
  | { type: 'cancelMultiSelectPlan' }
  | { type: 'captureAutoPaint'; params: CaptureRequest; reply: MessagePort }
  | { type: 'devReady'; ready: boolean; generation?: number }
  | { type: 'devSnapshot'; boardWidth: number; boardHeight: number; devBytes: ArrayBuffer }
  | { type: 'patchDevFallback'; boardWidth: number; boardHeight: number; count: number; patchBytes: ArrayBuffer }
  | InitMsg
  | { type: 'setSeaSupplySupport'; support: SeaSupplySupport | undefined }
  | PatchFallbackMsg
  | { type: 'repackOnly'; writtenSeq: number }
  | PatchSabDirtyMsg
  | InvalidateSabCacheMsg
  | { type: 'advanceEncirclementTicks'; contentId: number; boardVersion: number }
  | SetEncirclementTicksMsg
  | { type: 'setInspectContext'; revision: number; context: InspectContext }
  | (Omit<InspectMsg, keyof InspectContext> & { revision: number })
  | InspectMsg
  | RecomputeLabelsMsg
  | ComputeLabelsFromSnapshotMsg
  | PlanMultiSelectMsg;

// 送信側は Worker 単位で同期するため、盤面の再初期化でも維持する。
let seaSupplySupport: SeaSupplySupport | undefined;
let boardWidth = DEFAULT_BOARD_SIZE;
let boardHeight = DEFAULT_BOARD_SIZE;
let rawCells: Uint8Array<ArrayBufferLike> | null = null;
let devReady = false;
let developmentGeneration = 0;
let devCells: Uint8Array<ArrayBufferLike> | null = null;
let ctrl: Int32Array | undefined;
let captureId: number | undefined;
let captureTerrain = 0;
let cachedSnapshot = new Uint8Array(0);
let spareSnapshot = new Uint8Array(0);
let lastSnapshotSeq = -1;
const chunkIndex = new LogicChunkIndex(CHUNK_SIZE);
let encirclementCache: EncirclementScanCache | null = null;
let encirclementTicksMap: EncirclementTicksMap = new Map();
// 全量受信後の Map は枝刈りで縮むだけ。全破棄時には空 Map でも版を失効する。
let retainedTicks: { contentId: number; size: number } | null = null;
let encirclementTicksBoardVersion: number | null = null;
let cachedVisited = new Uint8Array(0);
let cachedQueue = new Int32Array(0);

function shouldPreserveEncirclementTicks(
  preserveFlag?: boolean,
  diffBoardVersion?: number
): boolean {
  if (preserveFlag) return true;
  if (
    encirclementTicksBoardVersion !== null &&
    typeof diffBoardVersion === 'number' &&
    Number.isFinite(diffBoardVersion) &&
    diffBoardVersion <= encirclementTicksBoardVersion
  ) {
    return true;
  }
  return false;
}

function getEncirclementCache(bw: number, bh: number = bw): EncirclementScanCache {
  if (
    !encirclementCache ||
    encirclementCache.boardWidth !== bw ||
    encirclementCache.boardHeight !== bh
  ) {
    encirclementCache = createEncirclementScanCache(bw, bh);
    encirclementCache.resolveChunkIndex = (cells, width, height) => {
      chunkIndex.ensure(cells, width, height);
      return {
        chunkSize: CHUNK_SIZE,
        chunksX: Math.ceil(width / CHUNK_SIZE),
        factionChunks: chunkIndex.factionChunks,
        factionCoreChunks: chunkIndex.factionCoreChunks,
      };
    };
  }
  return encirclementCache;
}

/** 盤面座標が有効な整数範囲内か判定 */
function isValidCoord(
  x: number,
  y: number,
  bw: number = boardWidth,
  bh: number = boardHeight
): boolean {
  return Number.isInteger(x) && Number.isInteger(y) && x >= 0 && y >= 0 && x < bw && y < bh;
}

/** SAB モード時は SeqLock 下でローカルバッファへスナップショットコピーを取得する（更新がなければキャッシュ再利用、失敗時は null） */
function acquireReadableCells(
  targetCells: Uint8Array<ArrayBufferLike>,
  expectedBytes: number,
  allowRecentCache = false
): Uint8Array<ArrayBufferLike> | null {
  if (targetCells.length < expectedBytes) return null;
  if (!ctrl || targetCells !== rawCells) {
    return targetCells;
  }
  const curSeq = sabLoadSeq(ctrl);
  if ((curSeq & 1) === 0 && curSeq === lastSnapshotSeq && cachedSnapshot.length === targetCells.length) {
    return cachedSnapshot;
  }
  // 高頻度差分下の inspect では直近のキャッシュ（patchSabDirty で逐次同期中）を再利用し、8MB全コピーと索引全再構築の連発を防ぐ
  if (
    allowRecentCache &&
    lastSnapshotSeq >= 0 &&
    cachedSnapshot.length === targetCells.length &&
    curSeq >= lastSnapshotSeq &&
    curSeq - lastSnapshotSeq <= 16
  ) {
    return cachedSnapshot;
  }
  if (spareSnapshot.length !== targetCells.length) {
    spareSnapshot = new Uint8Array(targetCells.length);
  }
  const res = sabTrySnapshotRead(ctrl, () => {
    const seq = sabLoadSeq(ctrl);
    spareSnapshot.set(targetCells);
    return seq;
  }, 4);
  if (!res.ok) return null;
  const previous = cachedSnapshot;
  cachedSnapshot = spareSnapshot;
  spareSnapshot = previous;
  lastSnapshotSeq = res.value;
  chunkIndex.valid = false;
  clearEncirclementFactionCaches(encirclementCache);
  return cachedSnapshot;
}

interface CellSnapshot {
  terrain: number;
  colorId: number;
  layers: number;
  isCore: boolean;
  assimilationTicks: number;
  oldCoreTtl: number;
  factionId: number;
  oldCoreFaction: number;
  adjacent: boolean;
  adjacentCore: boolean;
  /** 自勢力が陸上隣接せず、同盟国のみが陸上隣接している場合の最小同盟国ID */
  adjacentSupportOwner?: number;
}

/** 対象セルと8近傍のみを軽量に読み取る（SeqLock 内での呼び出し用） */
function readCellSnapshot(
  cells: Uint8Array<ArrayBufferLike>,
  bw: number,
  bh: number,
  x: number,
  y: number,
  myFactionId: number,
  support?: AllianceSupport
): CellSnapshot | null {
  if (!isValidCoord(x, y, bw, bh)) return null;
  const off = (y * bw + x) * CELL_BYTES;
  if (off < 0 || off + CELL_BYTES > cells.length) return null;

  const terrain = cells[off] & 0x01;
  const colorId = cells[off + 1];
  const layers = cells[off + 2];
  const flags = cells[off + 3];
  const isCore = (flags & 0x01) !== 0;
  const assimilationTicks = readCellAssimilationTicks(cells, off);
  const oldCoreTtl = readCellOldCoreTtl(cells, off);
  const factionId = cells[off + 4] | (cells[off + 5] << 8);
  const oldCoreFaction = cells[off + 6] | (cells[off + 7] << 8);

  let adjacent = false;
  let adjacentCore = false;
  let hasSelfAdjacent = false;
  let bestAllyOwner = 0;
  const allyList = factionId !== 0 ? support?.allies[factionId] : undefined;
  if (myFactionId > 0) {
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        const nx = x + dx;
        const ny = y + dy;
        if (!isValidCoord(nx, ny, bw, bh)) continue;
        const nOff = (ny * bw + nx) * CELL_BYTES;
        if (nOff < 0 || nOff + CELL_BYTES > cells.length) continue;
        const owner = cells[nOff + 4] | (cells[nOff + 5] << 8);
        const isSelf = owner === myFactionId;
        const isAlly = !isSelf && Boolean(allyList?.includes(owner));
        if (isSelf || isAlly) {
          adjacent = true;
          if (isSelf) {
            hasSelfAdjacent = true;
          } else if (bestAllyOwner === 0 || owner < bestAllyOwner) {
            bestAllyOwner = owner;
          }
          if ((cells[nOff] & 0x01) === 1 && (cells[nOff + 3] & 0x01) !== 0) {
            adjacentCore = true;
          }
        }
      }
      if (adjacentCore && (hasSelfAdjacent || !allyList?.length)) break;
    }
  }
  const adjacentSupportOwner =
    !hasSelfAdjacent && bestAllyOwner > 0 ? bestAllyOwner : undefined;

  return {
    terrain,
    colorId,
    layers,
    isCore,
    assimilationTicks,
    oldCoreTtl,
    factionId,
    oldCoreFaction,
    adjacent,
    adjacentCore,
    ...(adjacentSupportOwner !== undefined ? { adjacentSupportOwner } : {}),
  };
}

/** 対象勢力が盤面上に1マス以上の領土を保有しているか (O(1)) */
function hasAnyFactionCell(
  cells: Uint8Array<ArrayBufferLike>,
  bw: number,
  bh: number,
  fid: number
): boolean {
  if (fid <= 0 || cells.length < bw * bh * CELL_BYTES) return false;
  chunkIndex.ensure(cells, bw, bh);
  const ownedChunks = chunkIndex.factionChunks.get(fid);
  return Boolean(ownedChunks && ownedChunks.size > 0);
}

/** 指定セルから最も近い自勢力マス／中核マスまでのチェビシェフ距離（保有チャンクのみ距離順走査＋枝刈り、なしは -1） */
function nearestOwnedDistance(
  cells: Uint8Array<ArrayBufferLike>,
  bw: number,
  bh: number,
  x: number,
  y: number,
  fid: number,
  coreOnly: boolean,
  cutoff?: number
): number {
  if (fid <= 0 || cells.length < bw * bh * CELL_BYTES) return -1;
  chunkIndex.ensure(cells, bw, bh);
  const ownedChunks = coreOnly
    ? chunkIndex.factionCoreChunks.get(fid)
    : chunkIndex.factionChunks.get(fid);
  return findNearestOwnedDistanceInChunks(
    cells,
    bw,
    x,
    y,
    fid,
    ownedChunks,
    coreOnly,
    CHUNK_SIZE,
    cutoff,
    bh
  );
}

/** 指定セルから最も近い自勢力中核マスまでのチェビシェフ距離 */
function nearestCoreDistance(
  cells: Uint8Array<ArrayBufferLike>,
  bw: number,
  bh: number,
  x: number,
  y: number,
  fid: number,
  cutoff?: number
): number {
  return nearestOwnedDistance(cells, bw, bh, x, y, fid, true, cutoff);
}

function computeCoreDistancePenalty(
  cells: Uint8Array<ArrayBufferLike>,
  bw: number,
  bh: number,
  x: number,
  y: number,
  fid: number,
  cfg: CostConfig,
  allies?: number[]
): { addedAp: number; distance: number } {
  const rate = cfg.core_distance_rate ?? DEFAULT_COST_CONFIG.core_distance_rate;
  const threshold = cfg.core_distance_threshold ?? DEFAULT_COST_CONFIG.core_distance_threshold;
  if (rate <= 0) {
    return { addedAp: 0, distance: 0 };
  }
  const nearest = supportedDistance(fid, allies, id => nearestCoreDistance(cells, bw, bh, x, y, id, threshold));
  return computeCoreDistanceAddedAp(nearest, cfg);
}

type InspectCellResult =
  | { status: 'ok'; info: HoverInfo | null }
  | { status: 'busy' };

function inspectUnsuppliedKeys(cache: EncirclementScanCache, factionId: number): Set<number> {
  if (cache.inspectIsolation?.factionId !== factionId) {
    // 隣接敵の増減と共同参戦勢力の港の開閉も補給可否を変える。
    const dependencies = supplyDependenciesFor(seaSupplySupport, factionId) ?? new Set([factionId]);
    cache.inspectIsolation = { factionId, dependencies, keys: new Set() };
  }
  return cache.inspectIsolation.keys;
}

function inspectCell(msg: InspectMsg): InspectCellResult {
  if (!rawCells) return { status: 'ok', info: null };
  const { x, y, myFactionId, isLoggedIn, mode, selectedColorId, warFactionIds, canDeclareWar, canRecolor, phase } = msg;
  const bw = boardWidth;
  const bh = boardHeight;
  if (!Number.isInteger(bw) || bw < 1 || !Number.isInteger(bh) || bh < 1 || !isValidCoord(x, y, bw, bh)) {
    return { status: 'ok', info: null };
  }
  const expectedBoardBytes = bw * bh * CELL_BYTES;

  const cellsRef = rawCells;
  // 対象セルと8近傍のみを軽量に SeqLock 下で読み取る
  const snapRes = sabTrySnapshotReadWithSeq(ctrl, () =>
    readCellSnapshot(cellsRef, bw, bh, x, y, myFactionId, msg.support)
  );
  // SeqLock 競合時は前回表示を維持するため busy として通知する
  if (!snapRes.ok) return { status: 'busy' };
  if (!snapRes.value) return { status: 'ok', info: null };

  let snap = snapRes.value;
  const allies = msg.support?.allies[snap.factionId];
  const cfg: CostConfig = { ...DEFAULT_COST_CONFIG, ...(msg.costConfig ?? {}) };
  let isEnclave = myFactionId > 0 && snap.factionId !== myFactionId && !snap.adjacent;

  let canExecute = false;
  let actionLabel = '閲覧のみ';
  let costAp = 0;
  let coreDistance = 0;
  let coreDistanceAddedAp = 0;
  let encirclementBonusPct = 0;
  let costBeforeDiscount = 0;
  let needsWarConfirm = false;
  let blockedReason = '';
  let blockedHelp: HoverInfo['blockedHelp'];
  let supportOwner: number | undefined;
  const maxDev = msg.maxDevelopment ?? DEFAULT_MAX_DEVELOPMENT;
  const cellDev =
    devCells && y * bw + x < devCells.length ? devCells[y * bw + x] : 0;
  const incomePerTick =
    snap.terrain === 1 && snap.factionId > 0 ? computeCellTickIncome(snap.isCore, cellDev) : 0;
  const nextDevApCost =
    snap.terrain === 1 && snap.factionId > 0 && snap.isCore && maxDev > 1 && cellDev < maxDev
      ? computeDevelopApCost(Math.max(1, cellDev), cfg)
      : null;

  if (snap.terrain === 0) {
    actionLabel = '海域';
    blockedHelp = 'supply';
    blockedReason = '海マスは塗れません';
  } else if (phase !== 'active') {
    actionLabel = phase === 'preparation' ? '準備フェーズ' : '凍結フェーズ';
    blockedHelp = 'season';
    blockedReason = phase === 'preparation' ? '開催開始まで塗れません' : 'シーズン終了・閲覧専用';
  } else if (myFactionId <= 0) {
    if (isLoggedIn === false) {
      actionLabel = 'ログインが必要です';
      blockedHelp = 'start';
      blockedReason = 'ログインして勢力を設立または参加してください';
    } else if (snap.factionId === 0) {
      if (snap.oldCoreFaction > 0 && snap.oldCoreTtl > 0) {
        actionLabel = '他勢力の旧中核跡';
        blockedHelp = 'start';
        blockedReason = '旧中核履歴が残っている空き地には勢力を設立できません';
        isEnclave = false;
        canExecute = false;
      } else {
        // 勢力設立時の最初の1マス目は飛び地判定せず通常の塗り基本コストで塗れる
        actionLabel = '空き地に勢力を設立';
        costAp = cfg.claim_cost;
        isEnclave = false;
        canExecute = true;
      }
    } else {
      actionLabel = '既存勢力の領土';
      blockedHelp = 'start';
      blockedReason = 'この勢力に参加、または空き地を選んで勢力を設立できます';
    }
  } else if (mode === 1) {
    actionLabel = 'マス色変更';
    if (!canRecolor) {
      blockedHelp = 'colors';
      blockedReason = '所属勢力でマス色変更権限がありません';
    } else if (!Number.isInteger(selectedColorId) || selectedColorId < 0 || selectedColorId >= PALETTE_SIZE) {
      blockedHelp = 'colors';
      blockedReason = '無効な色が選択されています';
    } else if (snap.factionId !== myFactionId) {
      blockedHelp = 'colors';
      blockedReason = '自勢力のマスのみ色変更可能です';
    } else if (snap.colorId === selectedColorId) {
      blockedHelp = 'colors';
      blockedReason = '現在と同じ色です';
    } else {
      canExecute = true;
      costAp = 0;
    }
  } else if (mode === 2) {
    actionLabel = 'マス開発';
    if (!devReady) {
      blockedHelp = 'develop';
      blockedReason = '開発度を同期中です';
    } else if (snap.factionId !== myFactionId) {
      blockedHelp = 'develop';
      blockedReason = '自勢力のマスのみ開発できます';
    } else if (!snap.isCore) {
      blockedHelp = 'core';
      blockedReason = '中核マスのみ開発できます（先に中核化してください）';
    } else if (maxDev <= 1) {
      blockedHelp = 'develop';
      blockedReason = '現在マス開発は無効になっています';
    } else if (cellDev >= maxDev) {
      blockedHelp = 'develop';
      blockedReason = `開発度は上限（${maxDev}）に到達しています`;
    } else {
      costAp = nextDevApCost ?? computeDevelopApCost(Math.max(1, cellDev), cfg);
      canExecute = true;
    }
  } else {
    if (snap.factionId === 0) {
      actionLabel = isEnclave ? '空き地を塗る（海上補給）' : '空き地を塗る';
      let canClaimNeutral = true;
      const needsCoreScan =
        cfg.core_distance_rate > 0 && !(cfg.core_distance_threshold >= 1 && snap.adjacentCore);
      // 距離加算OFFでも、中核直隣でない隣接空き地は孤立自領起点の可能性があるため必ず補給確認する
      const needsSupplyCheck = isEnclave || (snap.adjacent && !snap.adjacentCore);
      if (needsSupplyCheck || needsCoreScan) {
        // 領土0勢力判定・海上補給・中核距離計算は SeqLock 外のローカルスナップショット上で実行する
        let scanCells = acquireReadableCells(cellsRef, expectedBoardBytes, true);
        if (!scanCells) {
          return cellsRef.length < expectedBoardBytes
            ? { status: 'ok', info: null }
            : { status: 'busy' };
        }
        let snap2 = readCellSnapshot(scanCells, bw, bh, x, y, myFactionId, msg.support);
        if (
          !snap2 ||
          snap2.terrain === 0 ||
          snap2.factionId !== 0 ||
          snap2.adjacent !== snap.adjacent ||
          snap2.oldCoreFaction !== snap.oldCoreFaction ||
          snap2.oldCoreTtl !== snap.oldCoreTtl
        ) {
          // 直近キャッシュが古い可能性があるため、1回だけ強制再読込して再検証する
          scanCells = acquireReadableCells(cellsRef, expectedBoardBytes, false);
          if (!scanCells) {
            return cellsRef.length < expectedBoardBytes
              ? { status: 'ok', info: null }
              : { status: 'busy' };
          }
          snap2 = readCellSnapshot(scanCells, bw, bh, x, y, myFactionId, msg.support);
          if (
            !snap2 ||
            snap2.terrain === 0 ||
            snap2.factionId !== 0 ||
            snap2.adjacent !== snap.adjacent ||
            snap2.oldCoreFaction !== snap.oldCoreFaction ||
            snap2.oldCoreTtl !== snap.oldCoreTtl
          ) {
            return { status: 'busy' };
          }
        }
        snap = snap2;
        const encCache = getEncirclementCache(bw, bh);
        const supportMap = msg.seaSupplySupport ?? seaSupplySupport;
        let isSuppliedAdj =
          snap.adjacent &&
          hasSuppliedAdjacentFaction(
            scanCells,
            bw,
            x,
            y,
            myFactionId,
            encCache,
            bh,
            undefined,
            undefined,
            supportMap
          );
        if (!isSuppliedAdj && allies?.length) {
          for (const aid of allies) {
            if (
              aid > 0 &&
              hasSuppliedAdjacentFaction(
                scanCells,
                bw,
                x,
                y,
                aid,
                encCache,
                bh,
                undefined,
                undefined,
                supportMap
              )
            ) {
              isSuppliedAdj = true;
              break;
            }
          }
        }
        isEnclave = !isSuppliedAdj && hasAnyFactionCell(scanCells, bw, bh, myFactionId);
        if (!isEnclave) {
          actionLabel = '空き地を塗る';
        } else {
          // 飛び地塗りは自勢力または支援対象同盟の中核連結港と同じ海域に接する沿岸のみ許可
          let hasSeaSupply = hasOwnCoreConnectedSeaSupply(
            scanCells,
            bw,
            x,
            y,
            myFactionId,
            encCache,
            bh
          );
          if (!hasSeaSupply && allies?.length) {
            for (const aid of allies) {
              if (
                aid > 0 &&
                hasOwnCoreConnectedSeaSupply(scanCells, bw, x, y, aid, encCache, bh)
              ) {
                hasSeaSupply = true;
                break;
              }
            }
          }
          if (!hasSeaSupply) {
            canClaimNeutral = false;
            blockedHelp = 'supply';
            blockedReason = '自領・同盟領に隣接または発進港からの海上補給が必要です';
          } else {
            actionLabel = '空き地を塗る（海上補給）';
          }
        }
        if (cfg.core_distance_rate > 0) {
          const coreRes = computeCoreDistancePenalty(scanCells, bw, bh, x, y, myFactionId, cfg, allies);
          coreDistance = coreRes.distance;
          const costWithoutCore = computeActionCost(cfg.claim_cost, 0);
          costAp = computeActionCost(cfg.claim_cost, coreRes.addedAp);
          coreDistanceAddedAp = Math.max(0, costAp - costWithoutCore);
        } else {
          costAp = cfg.claim_cost;
        }
      } else {
        costAp = cfg.claim_cost;
      }
      canExecute = canClaimNeutral;
    } else if (snap.factionId === myFactionId || msg.support?.reinforceAllies?.includes(snap.factionId)) {
      isEnclave = false;
      const owner = snap.factionId;
      if (owner !== myFactionId) supportOwner = owner;
      const maxLayers = msg.maxLayers ?? MAX_LAYERS;
      actionLabel = supportOwner ? '同盟国領の重ね塗り' : '重ね塗り';
      if (snap.layers >= maxLayers) {
        blockedHelp = 'layers';
        blockedReason = `最大${maxLayers}層に到達しています`;
      } else if (snap.isCore) {
        costAp = cfg.reinforce_cost;
        canExecute = true;
      } else {
        // 遠隔の補給橋も対象セルと同じ確定版で確認する。
        const scanCells = acquireReadableCells(cellsRef, expectedBoardBytes);
        if (!scanCells || (ctrl && lastSnapshotSeq !== snapRes.seq)) return { status: 'busy' };
        const cache = getEncirclementCache(bw, bh);
        if (
          !isCellSupplied(
            scanCells,
            bw,
            x,
            y,
            owner,
            cache,
            bh,
            undefined,
            undefined,
            inspectUnsuppliedKeys(cache, owner),
            undefined,
            msg.seaSupplySupport ?? seaSupplySupport
          )
        ) {
          blockedHelp = 'supply';
          blockedReason =
            '補給が届いていないため塗れません（中核からの陸路または発進港からの海上補給が必要です）';
        } else {
          costAp = cfg.reinforce_cost;
          canExecute = true;
        }
      }
    } else if ((msg.support?.members ?? msg.support?.allies[0])?.includes(snap.factionId)) {
      blockedHelp = 'alliance';
      blockedReason = nonAggressionBlockReason(msg.support, snap.factionId);
    } else if (
      !warFactionIds.includes(snap.factionId) &&
      (() => {
        const truce = (msg.truceFactions ?? []).find((t) => t.factionId === snap.factionId);
        if (truce && truce.remainingTicks > 0) {
          blockedHelp = 'war';
          blockedReason = `停戦期間中（残り ${truce.remainingTicks} Tick）`;
          return true;
        }
        const prot = (msg.protectedFactions ?? []).find((p) => p.factionId === snap.factionId);
        if (prot && prot.remainingTicks > 0) {
          blockedHelp = 'war';
          blockedReason = `設立後保護期間中（残り ${prot.remainingTicks} Tick）`;
          return true;
        }
        return false;
      })()
    ) {
      canExecute = false;
      needsWarConfirm = false;
    } else if (msg.support?.invitations.includes(snap.factionId) && !warFactionIds.includes(snap.factionId)) {
      blockedHelp = 'alliance';
      blockedReason = '勢力主・副主が「戦争・停戦」から参戦できます';
    } else {
      actionLabel = snap.isCore ? '相手の中核を奪う' : '相手の占領地を奪う';
      const slot = resolveInspectSlot(msg);
      const requireFreshOverseas = slot === 'selected' || slot === 'pendingWar';
      let preloadedScanCells: Uint8Array | null = null;
      let canCaptureEnemy = snap.adjacent;
      let suppliedAdjacentOwner: number | undefined;
      if (canCaptureEnemy) {
        const adjScanCells = acquireReadableCells(
          cellsRef,
          expectedBoardBytes,
          !requireFreshOverseas
        );
        if (adjScanCells) {
          const encCache = getEncirclementCache(bw, bh);
          const supportMap = msg.seaSupplySupport ?? seaSupplySupport;
          let hasSuppliedAdj = hasSuppliedAdjacentFaction(
            adjScanCells,
            bw,
            x,
            y,
            myFactionId,
            encCache,
            bh,
            undefined,
            undefined,
            supportMap
          );
          if (hasSuppliedAdj) {
            suppliedAdjacentOwner = myFactionId;
          } else if (allies?.length) {
            let bestAid = 0;
            for (const aid of allies) {
              if (
                aid > 0 &&
                (bestAid === 0 || aid < bestAid) &&
                hasSuppliedAdjacentFaction(
                  adjScanCells,
                  bw,
                  x,
                  y,
                  aid,
                  encCache,
                  bh,
                  undefined,
                  undefined,
                  supportMap
                )
              ) {
                bestAid = aid;
              }
            }
            if (bestAid > 0) {
              hasSuppliedAdj = true;
              suppliedAdjacentOwner = bestAid;
            }
          }
          canCaptureEnemy = hasSuppliedAdj;
        }
      }
      let overseasPortsInfo: { dist: number; ports: Array<{ x: number; y: number }> } | null = null;
      if (!canCaptureEnemy) {
        const scanCells = acquireReadableCells(
          cellsRef,
          expectedBoardBytes,
          !requireFreshOverseas
        );
        if (!scanCells) {
          return cellsRef.length < expectedBoardBytes
            ? { status: 'ok', info: null }
            : { status: 'busy' };
        }
        preloadedScanCells = scanCells;
        overseasPortsInfo = findNearestOverseasCoastalCells(
          scanCells,
          bw,
          x,
          y,
          myFactionId,
          getEncirclementCache(bw, bh),
          undefined,
          bh, allies
        );
        // 直前の港取得が未反映の古いキャッシュで非到達と出た場合は最新スナップショットで 1 回再確認する
        if (
          !requireFreshOverseas &&
          overseasPortsInfo === null &&
          ctrl &&
          sabLoadSeq(ctrl) !== lastSnapshotSeq
        ) {
          const freshCells = acquireReadableCells(cellsRef, expectedBoardBytes, false);
          if (!freshCells) {
            return { status: 'busy' };
          }
          preloadedScanCells = freshCells;
          overseasPortsInfo = findNearestOverseasCoastalCells(
            freshCells,
            bw,
            x,
            y,
            myFactionId,
            getEncirclementCache(bw, bh),
            undefined,
            bh, allies
          );
        }
        // 対象セルと港判定を同一の確定スナップショット上で一致させる
        if (requireFreshOverseas || (ctrl && preloadedScanCells !== null)) {
          const snapFromScan = readCellSnapshot(
            preloadedScanCells,
            bw,
            bh,
            x,
            y,
            myFactionId,
            msg.support
          );
          const snapChanged =
            !snapFromScan ||
            snapFromScan.terrain === 0 ||
            snapFromScan.factionId === 0 ||
            snapFromScan.factionId === myFactionId ||
            snapFromScan.factionId !== snap.factionId ||
            snapFromScan.layers !== snap.layers ||
            snapFromScan.isCore !== snap.isCore ||
            snapFromScan.adjacent !== snap.adjacent;
          if (snapChanged) {
            if (!requireFreshOverseas && ctrl && sabLoadSeq(ctrl) !== lastSnapshotSeq) {
              const freshCells = acquireReadableCells(cellsRef, expectedBoardBytes, false);
              if (!freshCells) {
                return { status: 'busy' };
              }
              preloadedScanCells = freshCells;
              const freshSnap = readCellSnapshot(
                freshCells,
                bw,
                bh,
                x,
                y,
                myFactionId,
                msg.support
              );
              if (
                !freshSnap ||
                freshSnap.terrain === 0 ||
                freshSnap.factionId === 0 ||
                freshSnap.factionId === myFactionId ||
                freshSnap.factionId !== snap.factionId ||
                freshSnap.layers !== snap.layers ||
                freshSnap.isCore !== snap.isCore ||
                freshSnap.adjacent !== snap.adjacent
              ) {
                return { status: 'busy' };
              }
              snap = freshSnap;
              overseasPortsInfo = findNearestOverseasCoastalCells(
                freshCells,
                bw,
                x,
                y,
                myFactionId,
                getEncirclementCache(bw, bh),
                undefined,
                bh, allies
              );
            } else {
              return { status: 'busy' };
            }
          } else {
            snap = snapFromScan;
          }
        }
        canCaptureEnemy = overseasPortsInfo !== null;
      }
      if (!canCaptureEnemy) {
        isEnclave = false;
        costAp = 0;
        needsWarConfirm = false;
        canExecute = false;
        blockedHelp = 'supply';
        blockedReason = ENEMY_REQUIRES_ADJACENCY_REASON;
      } else {
        isEnclave = !snap.adjacent;
        const needsCoreScan =
          cfg.core_distance_rate > 0 && !(cfg.core_distance_threshold >= 1 && snap.adjacentCore);
        const atWar = warFactionIds.includes(snap.factionId);
        const encDiscountPct = Math.max(
          0,
          Math.trunc(cfg.encirclement_attack_discount_pct)
        );
        const encCaptureTicks = msg.encirclementCaptureTicks ?? DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS;
        const preEncPct =
          atWar && !snap.isCore && encDiscountPct > 0 && Boolean(msg.allWarPairs && msg.allWarPairs.length > 0)
            ? computeEffectiveEncirclementDiscountPct(
                encDiscountPct,
                getCellEncirclementTicks(encirclementTicksMap, y * bw + x, snap.factionId),
                encCaptureTicks
              )
            : 0;
        const needsEncirclementScan = preEncPct > 0;
        let appliedEncPct = 0;
        if (needsCoreScan || needsEncirclementScan) {
          // 中核距離計算・包囲判定は SeqLock 外のローカルスナップショット上で実行する
          let scanCells = preloadedScanCells ?? acquireReadableCells(cellsRef, expectedBoardBytes, true);
          if (!scanCells) {
            return cellsRef.length < expectedBoardBytes
              ? { status: 'ok', info: null }
              : { status: 'busy' };
          }
          let snap2 = readCellSnapshot(scanCells, bw, bh, x, y, myFactionId, msg.support);
          if (
            !snap2 ||
            snap2.terrain === 0 ||
            snap2.factionId === 0 ||
            snap2.factionId === myFactionId ||
            snap2.factionId !== snap.factionId ||
            snap2.layers !== snap.layers ||
            snap2.isCore !== snap.isCore ||
            snap2.adjacent !== snap.adjacent
          ) {
            // 直近キャッシュが古い可能性があるため、1回だけ強制再読込して再検証する
            scanCells = acquireReadableCells(cellsRef, expectedBoardBytes, false);
            if (!scanCells) {
              return cellsRef.length < expectedBoardBytes
                ? { status: 'ok', info: null }
                : { status: 'busy' };
            }
            snap2 = readCellSnapshot(scanCells, bw, bh, x, y, myFactionId, msg.support);
            if (
              !snap2 ||
              snap2.terrain === 0 ||
              snap2.factionId === 0 ||
              snap2.factionId === myFactionId ||
              snap2.factionId !== snap.factionId ||
              snap2.layers !== snap.layers ||
              snap2.isCore !== snap.isCore ||
              snap2.adjacent !== snap.adjacent
            ) {
              return { status: 'busy' };
            }
          }
          snap = snap2;
          actionLabel = snap.isCore ? '相手の中核を奪う' : '相手の占領地を奪う';
          const effectiveLayers = Math.max(1, snap.layers);
          const base = snap.isCore
            ? computeEnemyCaptureCost(effectiveLayers, cfg.claim_cost, cfg.enemy_core_multiplier)
            : computeEnemyCaptureCost(effectiveLayers, cfg.claim_cost, cfg.enemy_normal_multiplier);
          if (needsCoreScan) {
            let coreRes: { addedAp: number; distance: number };
            if (overseasPortsInfo) {
              const latestOverseas =
                scanCells === preloadedScanCells
                  ? overseasPortsInfo
                  : findNearestOverseasCoastalCells(
                      scanCells,
                      bw,
                      x,
                      y,
                      myFactionId,
                      getEncirclementCache(bw, bh),
                      undefined,
                      bh, allies
                    );
              if (latestOverseas) {
                const threshold =
                  cfg.core_distance_threshold ?? DEFAULT_COST_CONFIG.core_distance_threshold;
                const portCutoff =
                  latestOverseas.dist <= threshold ? threshold - latestOverseas.dist : 0;
                const totalDist = computeOverseasCoastalCoreDistance(
                  latestOverseas.dist,
                  latestOverseas.ports,
                  (px, py) => supportedDistance(myFactionId, allies, id => nearestCoreDistance(scanCells, bw, bh, px, py, id, portCutoff)),
                  portCutoff
                );
                coreRes = computeCoreDistanceAddedAp(totalDist, cfg);
              } else {
                return { status: 'busy' };
              }
            } else {
              coreRes = computeCoreDistancePenalty(scanCells, bw, bh, x, y, myFactionId, cfg, allies);
            }
            coreDistance = coreRes.distance;
            const costWithoutCore = computeActionCost(base, 0);
            costAp = computeActionCost(base, coreRes.addedAp);
            coreDistanceAddedAp = Math.max(0, costAp - costWithoutCore);
          } else {
            costAp = base;
          }
          if (
            !snap.isCore &&
            warFactionIds.includes(snap.factionId) &&
            encDiscountPct > 0 &&
            msg.allWarPairs &&
            msg.allWarPairs.length > 0
          ) {
            const elapsedTicks = getCellEncirclementTicks(
              encirclementTicksMap,
              y * bw + x,
              snap.factionId
            );
            const candidateEncPct = computeEffectiveEncirclementDiscountPct(
              encDiscountPct,
              elapsedTicks,
              encCaptureTicks
            );
            if (candidateEncPct > 0) {
              const warAdjMap = getCachedWarAdjacencyMap(msg.allWarPairs);
              if (
                isCellEncircled(
                  scanCells,
                  bw,
                  x,
                  y,
                  warAdjMap,
                  getEncirclementCache(bw, bh),
                  undefined,
                  bh,
                  msg.seaSupplySupport
                )
              ) {
                appliedEncPct = candidateEncPct;
              }
            }
          }
        } else {
          const effectiveLayers = Math.max(1, snap.layers);
          costAp = snap.isCore
            ? computeEnemyCaptureCost(effectiveLayers, cfg.claim_cost, cfg.enemy_core_multiplier)
            : computeEnemyCaptureCost(effectiveLayers, cfg.claim_cost, cfg.enemy_normal_multiplier);
        }
        const atWarFinal = warFactionIds.includes(snap.factionId);
        if (appliedEncPct > 0) {
          costBeforeDiscount = costAp;
          costAp = applyAttackDiscount(costAp, appliedEncPct);
          encirclementBonusPct = appliedEncPct;
        }
        if (!atWarFinal) {
          const prot = (msg.protectedFactions ?? []).find((p) => p.factionId === snap.factionId);
          const truce = (msg.truceFactions ?? []).find((t) => t.factionId === snap.factionId);
          if (prot && prot.remainingTicks > 0) {
            blockedHelp = 'war';
            blockedReason = `設立後保護期間中（残り ${prot.remainingTicks} Tick）`;
            canExecute = false;
            needsWarConfirm = false;
          } else if (truce && truce.remainingTicks > 0) {
            blockedHelp = 'war';
            blockedReason = `停戦期間中（残り ${truce.remainingTicks} Tick）`;
            canExecute = false;
            needsWarConfirm = false;
          } else if (!canDeclareWar) {
            blockedHelp = 'war';
            blockedReason = '非戦争勢力（開戦権限がありません）';
            canExecute = false;
          } else {
            needsWarConfirm = true;
            canExecute = true;
          }
        } else {
          canExecute = true;
        }
        if (canExecute && allies && allies.length > 0) {
          if (suppliedAdjacentOwner !== undefined) {
            supportOwner =
              suppliedAdjacentOwner !== myFactionId ? suppliedAdjacentOwner : undefined;
          } else if (overseasPortsInfo && overseasPortsInfo.ports.length > 0 && cellsRef) {
            let hasSelfPort = false;
            let bestAllyPort = 0;
            for (const port of overseasPortsInfo.ports) {
              const pOff = (port.y * bw + port.x) * CELL_BYTES;
              if (pOff < 0 || pOff + CELL_BYTES > cellsRef.length) continue;
              if ((cellsRef[pOff] & 1) !== 1) continue;
              const pFid = cellsRef[pOff + 4] | (cellsRef[pOff + 5] << 8);
              if (pFid === myFactionId) {
                hasSelfPort = true;
                break;
              }
              if (allies.includes(pFid) && (bestAllyPort === 0 || pFid < bestAllyPort)) {
                bestAllyPort = pFid;
              }
            }
            if (!hasSelfPort && bestAllyPort > 0) {
              supportOwner = bestAllyPort;
            }
          }
        }
      }
    }
  }

  return {
    status: 'ok',
    info: {
      x,
      y,
      terrain: snap.terrain,
      colorId: snap.colorId,
      layers: snap.layers,
      isCore: snap.isCore,
      assimilationTicks: snap.assimilationTicks,
      oldCoreFaction: snap.oldCoreFaction,
      oldCoreTtl: snap.oldCoreTtl,
      factionId: snap.factionId,
      ...(supportOwner !== undefined ? { supportOwner } : {}),
      isEnclave,
      adjacent: snap.adjacent,
      adjacentCore: snap.adjacentCore,
      coreDistance,
      coreDistanceAddedAp,
      ...(encirclementBonusPct > 0 ? { encirclementBonusPct } : {}),
      ...(encirclementBonusPct > 0
        ? { costBeforeDiscount }
        : {}),
      canExecute,
      actionLabel,
      costAp,
      needsWarConfirm,
      blockedReason,
      blockedHelp,
      ...(devReady && mode === 2 ? { developmentGeneration } : {}),
      ...(devReady && cellDev > 0 ? { development: cellDev, incomePerTick, nextDevApCost } : {}),
      inspectMode: mode,
      ...(typeof msg.conditionKey === 'string' ? { inspectConditionKey: msg.conditionKey } : {}),
    },
  };
}

/** 各勢力のメイン領土および大きめの飛び地クラスタの重心とサイズを算出（SeqLock 競合時は null） */
function computeFactionLabels(
  targetCells: Uint8Array<ArrayBufferLike> | null = rawCells,
  targetWidth: number = boardWidth,
  targetHeight: number = boardHeight
): FactionClusterAnchor[] | null {
  if (
    !targetCells ||
    !Number.isFinite(targetWidth) ||
    !Number.isInteger(targetWidth) ||
    targetWidth <= 0 ||
    targetWidth > MAX_BOARD_SIZE ||
    !Number.isFinite(targetHeight) ||
    !Number.isInteger(targetHeight) ||
    targetHeight <= 0 ||
    targetHeight > MAX_BOARD_SIZE
  ) {
    return [];
  }
  const total = targetWidth * targetHeight;
  const cells = acquireReadableCells(targetCells, total * CELL_BYTES, lastSnapshotSeq >= 0);
  // 盤面データが存在する状態で読み取りに失敗した場合は競合として null を返す
  if (!cells) return null;
  if (cachedVisited.length !== total) {
    cachedVisited = new Uint8Array(total);
    cachedQueue = new Int32Array(total);
  }
  if (targetCells === rawCells) {
    return chunkIndex.computeLabels(cells, targetWidth, targetHeight,
      { visited: cachedVisited, queue: cachedQueue });
  }
  return computeFactionLabelAnchors(
    cells,
    targetWidth,
    {
      visited: cachedVisited,
      queue: cachedQueue,
    },
    undefined,
    targetHeight
  );
}

type InspectSlot = 'hover' | 'selected' | 'pendingWar';
let labelRetryTimer: number | null = null;
let pendingLabelGen: number | undefined;
const pendingInspectRetries = new Map<
  InspectSlot,
  { msg: InspectMsg; timer: number }
>();
let multiPlanRetryTimer: number | null = null;
let pendingMultiPlanMsg: Extract<LogicInbound, { type: 'planMultiSelect' }> | null = null;
const MAX_SEQLOCK_RETRIES = 6;

function resolveInspectSlot(msg: InspectMsg): InspectSlot {
  return msg.slot ?? 'hover';
}

function clearLabelRetry(): void {
  if (labelRetryTimer !== null) {
    clearTimeout(labelRetryTimer);
    labelRetryTimer = null;
  }
  pendingLabelGen = undefined;
}

function scheduleLabelRetry(labelGen: number | undefined, attempt = 1): void {
  clearLabelRetry();
  if (attempt > MAX_SEQLOCK_RETRIES) {
    self.postMessage({
      type: 'factionLabelsFailed',
      labelGen,
    });
    return;
  }
  pendingLabelGen = labelGen;
  const delay = 16 * Math.min(4, attempt);
  labelRetryTimer = setTimeout(() => {
    labelRetryTimer = null;
    const targetGen = pendingLabelGen;
    pendingLabelGen = undefined;
    const labels = computeFactionLabels();
    if (labels !== null) {
      self.postMessage({
        type: 'factionLabels',
        labels,
        labelGen: targetGen,
      });
    } else {
      scheduleLabelRetry(targetGen, attempt + 1);
    }
  }, delay) as unknown as number;
}

function clearInspectRetry(slot?: InspectSlot): void {
  if (slot === undefined) {
    for (const entry of pendingInspectRetries.values()) {
      clearTimeout(entry.timer);
    }
    pendingInspectRetries.clear();
    return;
  }
  const entry = pendingInspectRetries.get(slot);
  if (entry) {
    clearTimeout(entry.timer);
    pendingInspectRetries.delete(slot);
  }
}

// 分割ごとに別タスクへ制御を返す。初回の要求集約と SeqLock の再試行はタイマーのまま。
let planChannel: MessageChannel | null = null;
let planChannelDisabled = false;

function closePlanChannel(): void {
  if (!planChannel) return;
  planChannel.port1.onmessage = null;
  planChannel.port1.close();
  planChannel.port2.close();
  planChannel = null;
}

function schedulePlanResume(resume: () => void): void {
  if (!planChannelDisabled && typeof self.MessageChannel === 'function') {
    try {
      if (!planChannel) {
        const channel = new self.MessageChannel();
        planChannel = channel;
        channel.port1.onmessage = () => {
          // 取消前に取り出された通知で旧計画や次の計画を進めない。
          if (planChannel === channel) resume();
        };
      }
      planChannel.port2.postMessage(null);
      return;
    } catch (error) {
      closePlanChannel();
      planChannelDisabled = true;
      console.warn('分割見積もりをタイマーで再開します', error);
    }
  }
  multiPlanRetryTimer = setTimeout(resume, 0) as unknown as number;
}

function clearMultiPlanRetry(): void {
  closePlanChannel();
  if (multiPlanRetryTimer !== null) {
    clearTimeout(multiPlanRetryTimer);
    multiPlanRetryTimer = null;
  }
  pendingMultiPlanMsg = null;
}

function buildEmptyMultiPlan(): MultiSelectPlan {
  return {
    executable: [],
    alreadySatisfied: [],
    skipped: [],
    totalCostAp: 0,
    totalActionCount: 0,
    targetLayers: null,
    insufficientAp: false,
    counts: { claim: 0, reinforce: 0, capture: 0, recolor: 0 },
    warTargets: [],
    enclaveCount: 0,
    coreDistancePenaltyCount: 0,
    reorderedForAdjacency: false,
  };
}

// 選択セルだけをコピーし、同寸の作業領域を再利用する。
let planDevCells = new Uint8Array(0);

function* executePlanMultiSelect(
  msg: Extract<LogicInbound, { type: 'planMultiSelect' }>
): Generator<void, { status: 'ok'; plan: MultiSelectPlan } | { status: 'busy' }> {
  if (!rawCells) return { status: 'ok', plan: buildEmptyMultiPlan() };
  const bw = boardWidth;
  const bh = boardHeight;
  if (!Number.isInteger(bw) || bw < 1 || !Number.isInteger(bh) || bh < 1) {
    return { status: 'ok', plan: buildEmptyMultiPlan() };
  }
  const expectedBytes = bw * bh * CELL_BYTES;
  const readable = acquireReadableCells(rawCells, expectedBytes);
  if (!readable) {
    return rawCells.length < expectedBytes
      ? { status: 'ok', plan: buildEmptyMultiPlan() }
      : { status: 'busy' };
  }
  // 分割間の盤面差分や inspect が進行中の見積に混ざらないよう独立させる。
  const split = msg.cells instanceof Int32Array && msg.mode === 0;
  const scanCells = split ? readable.slice() : readable;
  const planIndex = split ? new LogicChunkIndex() : chunkIndex;
  const warSet = new Set<number>(msg.warFactionIds);
  const truceMap = new Map<number, number>();
  for (const t of msg.truceFactions ?? []) {
    if (t.remainingTicks > 0) {
      truceMap.set(t.factionId, t.remainingTicks);
    }
  }
  const protectedMap = new Map<number, number>();
  for (const p of msg.protectedFactions ?? []) {
    if (p.remainingTicks > 0) {
      protectedMap.set(p.factionId, p.remainingTicks);
    }
  }
  const cells = msg.cells instanceof Int32Array ? unpackSelection(msg.cells) : msg.cells;
  const sequence = msg.mode === 2 && devCells ? developmentSequence(devCells) : null;
  const before = sequence ? Atomics.load(sequence, 0) : undefined;
  if (sequence && devCells && before !== undefined) {
    if (before & 1) return { status: 'busy' };
    if (planDevCells.length !== devCells.length) planDevCells = new Uint8Array(devCells.length);
    for (const { x, y } of cells) {
      const key = y * bw + x;
      planDevCells[key] = devCells[key];
    }
    if (Atomics.add(sequence, 0, 0) !== before) return { status: 'busy' };
  }
  const distances = planDistances(scanCells, bw, bh, planIndex, cells.length);
  const plan = yield* planMultiSelectChunks(
    scanCells,
    bw,
    cells,
    {
      myFactionId: msg.myFactionId,
      isLoggedIn: msg.isLoggedIn,
      mode: msg.mode,
      selectedColorId: msg.selectedColorId,
      support: msg.support,
      seaSupplySupport: msg.seaSupplySupport,
      allianceGroups: msg.allianceGroups,
      protectorates: msg.protectorates,
      warFactionIds: warSet,
      allWarPairs: msg.allWarPairs,
      encirclementCaptureTicks: msg.encirclementCaptureTicks,
      supplyCutAbandonTicks: msg.supplyCutAbandonTicks,
      truceFactionTicks: truceMap,
      protectedFactionTicks: protectedMap,
      canDeclareWar: msg.canDeclareWar,
      canRecolor: msg.canRecolor,
      phase: msg.phase,
      costConfig: msg.costConfig,
      maxLayers: msg.maxLayers,
      maxDevelopment: msg.maxDevelopment,
      devCells: sequence ? planDevCells : devCells ?? undefined,
      targetLayers: msg.targetLayers,
      initialCoreRemaining: msg.initialCoreRemaining,
      allyInitialCoreRemaining: msg.allyInitialCoreRemaining,
      oldCoreTtlTicks: msg.oldCoreTtlTicks,
      getFactionCounts: (fid) => {
        planIndex.ensure(scanCells, bw, bh);
        let territory = 0;
        let cores = 0;
        for (const cid of planIndex.factionChunks.get(fid) ?? []) {
          territory += planIndex.chunkFactions[cid].get(fid) ?? 0;
          cores += planIndex.chunkCores[cid].get(fid) ?? 0;
        }
        return { territory, cores };
      },
      availableAp: msg.availableAp,
      initialDiscountDebtX100: msg.initialDiscountDebtX100,
      discountDebtKnown: msg.discountDebtKnown,
      encirclementCache: split ? undefined : getEncirclementCache(bw, bh),
      encirclementTicksMap: split ? new Map(encirclementTicksMap) : encirclementTicksMap,
    },
    distances.owned, distances.core,
    bh
  );
  if (before !== undefined) plan.developmentSeq = before;
  return { status: 'ok', plan };
}

function runPlan(msg: PlanMultiSelectMsg, attempt: number) {
  const job = executePlanMultiSelect(msg);
  const resume = () => {
    multiPlanRetryTimer = null;
    let next = job.next();
    if (!(msg.cells instanceof Int32Array)) {
      while (!next.done) next = job.next();
    }
    if (!next.done) {
      schedulePlanResume(resume);
    } else if (next.value.status === 'ok') {
      closePlanChannel();
      self.postMessage({ type: 'multiSelectPlanResult', requestId: msg.requestId, plan: next.value.plan });
    } else {
      scheduleMultiPlanRetry(msg, attempt + 1);
    }
  };
  resume();
}

function scheduleMultiPlanRetry(
  msg: Extract<LogicInbound, { type: 'planMultiSelect' }>,
  attempt = 1
): void {
  clearMultiPlanRetry();
  if (attempt > MAX_SEQLOCK_RETRIES) {
    self.postMessage({
      type: 'multiSelectPlanFailed',
      requestId: msg.requestId,
    });
    return;
  }
  pendingMultiPlanMsg = msg;
  const delay = 16 * Math.min(4, attempt);
  multiPlanRetryTimer = setTimeout(() => {
    multiPlanRetryTimer = null;
    const targetMsg = pendingMultiPlanMsg;
    pendingMultiPlanMsg = null;
    if (!targetMsg) return;
    runPlan(targetMsg, attempt);
  }, delay) as unknown as number;
}

function scheduleInspectRetry(
  msg: InspectMsg,
  attempt = 1
): void {
  const slot = resolveInspectSlot(msg);
  clearInspectRetry(slot);
  if (attempt > MAX_SEQLOCK_RETRIES) {
    self.postMessage({ type: 'inspectFailed', requestId: msg.requestId, revision: msg.revision, slot });
    return;
  }
  const delay = 16 * Math.min(4, attempt);
  const timer = setTimeout(() => {
    pendingInspectRetries.delete(slot);
    const res = inspectCell(msg);
    if (res.status === 'ok') {
      self.postMessage({
        type: 'inspectResult',
        revision: msg.revision,
        requestId: msg.requestId,
        info: res.info,
      });
    } else {
      scheduleInspectRetry(msg, attempt + 1);
    }
  }, delay) as unknown as number;
  pendingInspectRetries.set(slot, { msg, timer });
}

if (typeof self !== 'undefined') {
  self.onmessage = (ev: MessageEvent<LogicInbound>) => {
  const msg = ev.data;
  switch (msg.type) {
    case 'captureAutoPaint': {
      try {
        msg.reply.postMessage(captureAutoPaint(msg.params, rawCells && ctrl ? {
          rawCells, ctrl, boardWidth, boardHeight, captureId, terrainRev: captureTerrain,
        } : undefined, () => rawCells && acquireReadableCells(rawCells, boardWidth * boardHeight * CELL_BYTES)));
      } catch {
        msg.reply.postMessage(null);
      } finally {
        msg.reply.close();
      }
      break;
    }
    case 'setSeaSupplySupport':
      seaSupplySupport = msg.support;
      if (encirclementCache) {
        encirclementCache.inspectIsolation = undefined;
        encirclementCache.alliedSupply = undefined;
      }
      break;
    case 'setInspectContext':
      clearInspectRetry();
      inspectContext = msg;
      break;
    case 'init': {
      captureId = msg.captureId;
      captureTerrain = 0;
      resetClusterSnapshot();
      inspectContext = undefined;
      clearLabelRetry();
      clearInspectRetry();
      clearMultiPlanRetry();
      lastSnapshotSeq = -1;
      chunkIndex.invalidate();
      encirclementCache = null;
      retainedTicks = null;
      encirclementTicksMap.clear();
      encirclementTicksBoardVersion = null;
      const nextWidth = msg.boardWidth;
      const nextHeight = msg.boardHeight;
      if (
        !Number.isFinite(nextWidth) ||
        !Number.isInteger(nextWidth) ||
        nextWidth < 1 ||
        nextWidth > MAX_BOARD_SIZE ||
        !Number.isFinite(nextHeight) ||
        !Number.isInteger(nextHeight) ||
        nextHeight < 1 ||
        nextHeight > MAX_BOARD_SIZE
      ) {
        rawCells = null;
        ctrl = undefined;
        break;
      }
      if (
        msg.ctrlBuffer !== undefined &&
        (msg.ctrlBuffer.byteLength < 4 || msg.ctrlBuffer.byteLength % 4 !== 0)
      ) {
        rawCells = null;
        ctrl = undefined;
        break;
      }
      if (msg.rawCellsBuffer !== undefined) {
        const expectedCellsLen = nextWidth * nextHeight;
        const expectedBytes = expectedCellsLen * CELL_BYTES;
        if (msg.rawCellsBuffer.byteLength < expectedBytes) {
          rawCells = null;
          ctrl = undefined;
          break;
        }
        boardWidth = nextWidth;
        boardHeight = nextHeight;
        ctrl = msg.ctrlBuffer ? new Int32Array(msg.ctrlBuffer) : undefined;
        rawCells = new Uint8Array(msg.rawCellsBuffer);
        devCells =
          msg.devCellsBuffer && msg.devCellsBuffer.byteLength >= expectedCellsLen
            ? new Uint8Array(msg.devCellsBuffer, 0, expectedCellsLen)
            : devCells && devCells.length === expectedCellsLen
              ? devCells
              : new Uint8Array(expectedCellsLen);
        // 盤面サイズ縮小時は古いキャッシュバッファを解放する
        if (spareSnapshot.length > rawCells.length) spareSnapshot = new Uint8Array(0);
        if (cachedSnapshot.length > rawCells.length) {
          cachedSnapshot = new Uint8Array(0);
        }
        if (cachedVisited.length > expectedCellsLen) {
          cachedVisited = new Uint8Array(0);
        }
        if (cachedQueue.length > expectedCellsLen) {
          cachedQueue = new Int32Array(0);
        }
        if (!msg.skipInitialLabels) {
          clearLabelRetry();
          const labels = computeFactionLabels();
          if (labels !== null) {
            self.postMessage({
              type: 'factionLabels',
              labels,
              labelGen: msg.labelGen,
            });
          } else {
            scheduleLabelRetry(msg.labelGen);
          }
        }
      } else {
        // 非 SAB モードの再確保時などバッファ未指定の場合は旧盤面参照とキャッシュを破棄する
        clearLabelRetry();
        clearInspectRetry();
        clearMultiPlanRetry();
        boardWidth = nextWidth;
        boardHeight = nextHeight;
        ctrl = msg.ctrlBuffer ? new Int32Array(msg.ctrlBuffer) : undefined;
        rawCells = null;
        devCells = null;
        spareSnapshot = new Uint8Array(0);
        cachedSnapshot = new Uint8Array(0);
        cachedVisited = new Uint8Array(0);
        cachedQueue = new Int32Array(0);
      }
      break;
    }
    case 'devReady':
      devReady = msg.ready;
      developmentGeneration = msg.generation ?? 0;
      break;
    case 'devSnapshot': {
      if (msg.boardWidth !== boardWidth || msg.boardHeight !== boardHeight) break;
      const arr = new Uint8Array(msg.devBytes);
      if (arr.byteLength !== boardWidth * boardHeight) break;
      devCells = arr;
      break;
    }
    case 'patchDevFallback': {
      if (!devCells || msg.boardWidth !== boardWidth || msg.boardHeight !== boardHeight) break;
      if (!Number.isInteger(msg.count) || msg.count <= 0) break;
      const view = new DataView(msg.patchBytes);
      const u8 = new Uint8Array(msg.patchBytes);
      const maxCount = Math.min(msg.count, Math.floor(msg.patchBytes.byteLength / FALLBACK_DEV_PATCH_STRIDE));
      for (let i = 0; i < maxCount; i++) {
        const pOff = i * FALLBACK_DEV_PATCH_STRIDE;
        const x = view.getUint16(pOff, true);
        const y = view.getUint16(pOff + 2, true);
        if (!isValidCoord(x, y, boardWidth, boardHeight)) continue;
        devCells[y * boardWidth + x] = u8[pOff + 4];
      }
      break;
    }
    case 'patchFallback': {
      const msgW = msg.boardWidth;
      const msgH = msg.boardHeight;
      if (!rawCells || msgW !== boardWidth || msgH !== boardHeight) break;
      if (!Number.isInteger(msg.count) || msg.count <= 0) break;
      const view = new DataView(msg.patchBytes);
      const patchU8 = new Uint8Array(msg.patchBytes);
      const maxCount = Math.min(
        msg.count,
        Math.floor(msg.patchBytes.byteLength / FALLBACK_PATCH_STRIDE)
      );
      const chunksX = Math.ceil(boardWidth / CHUNK_SIZE);
      const canUpdateIndex =
        chunkIndex.valid &&
        chunkIndex.boardWidth === boardWidth &&
        chunkIndex.boardHeight === boardHeight;
      const dirtyFactions = new Set<number>();
      for (let i = 0; i < maxCount; i++) {
        const pOff = i * FALLBACK_PATCH_STRIDE;
        const x = view.getUint16(pOff, true);
        const y = view.getUint16(pOff + 2, true);
        if (!isValidCoord(x, y, boardWidth, boardHeight)) continue;
        const cellIdx = y * boardWidth + x;
        const off = cellIdx * CELL_BYTES;
        if (off + CELL_BYTES > rawCells.length) continue;
        const oldLand = rawCells[off] & 0x01;
        const oldCore = rawCells[off + 3] & 0x01;
        const oldFid = rawCells[off + 4] | (rawCells[off + 5] << 8);
        const newLand = patchU8[pOff + 4] & 0x01;
        const newCore = patchU8[pOff + 7] & 0x01;
        const newFid = patchU8[pOff + 8] | (patchU8[pOff + 9] << 8);
        if (oldLand !== newLand) encirclementCache = null;
        if (oldLand !== newLand || oldCore !== newCore || oldFid !== newFid) {
          if (oldFid > 0) dirtyFactions.add(oldFid);
          if (newFid > 0) dirtyFactions.add(newFid);
        }
        if (canUpdateIndex) {
          chunkIndex.applyCellDelta(x, y, chunksX, rawCells, off, patchU8, pOff + 4);
        }
        for (let j = 0; j < CELL_BYTES; j++) rawCells[off + j] = patchU8[pOff + 4 + j];
        if (!shouldPreserveEncirclementTicks(msg.preserveEncirclementTicks, msg.boardVersion)) {
          pruneEncirclementTicksOnCellBytes(encirclementTicksMap, cellIdx, patchU8, pOff + 4);
        }
      }
      for (const fid of dirtyFactions) {
        clearEncirclementFactionCache(encirclementCache, fid);
      }
      break;
    }
    case 'repackOnly':
      // 連続している場合だけ進める。欠落した盤面差分は次の読み取りで再同期する。
      if (lastSnapshotSeq >= 0 && msg.writtenSeq === lastSnapshotSeq + 2) {
        lastSnapshotSeq = msg.writtenSeq;
      }
      break;
    case 'patchSabDirty': {
      const msgW = msg.boardWidth;
      const msgH = msg.boardHeight;
      if (msgW !== boardWidth || msgH !== boardHeight) break;
      const bytes = new Uint8Array(msg.dirtyCells);
      const count = Math.floor(bytes.byteLength / 12);
      const view = count > 0 ? new DataView(msg.dirtyCells) : null;
      const preserveTicks = shouldPreserveEncirclementTicks(
        msg.preserveEncirclementTicks,
        msg.boardVersion
      );
      if (!preserveTicks && encirclementTicksMap.size > 0) {
        if (view) {
          for (let i = 0; i < count; i++) {
            const recOff = i * 12;
            const x = view.getUint16(recOff, true);
            const y = view.getUint16(recOff + 2, true);
            if (!isValidCoord(x, y, boardWidth, boardHeight)) continue;
            pruneEncirclementTicksOnCellBytes(
              encirclementTicksMap,
              y * boardWidth + x,
              bytes,
              recOff + 4
            );
          }
        } else {
          // 4,096 マス超の SAB 大差分（空バッファ通知）時は個別セルの枝刈りができないため古い包囲経過 Tick を破棄する
          retainedTicks = null;
          encirclementTicksMap.clear();
          encirclementTicksBoardVersion = null;
        }
      }
      const expectedBytes = boardWidth * boardHeight * CELL_BYTES;
      if (
        lastSnapshotSeq < 0 ||
        cachedSnapshot.length !== expectedBytes ||
        typeof msg.writtenSeq !== 'number' ||
        count === 0 || count > 4096 || bytes.byteLength !== count * 12 || !view
      ) {
        lastSnapshotSeq = -1;
        chunkIndex.invalidate();
        clearEncirclementFactionCaches(encirclementCache);
        break;
      }
      if (msg.writtenSeq <= lastSnapshotSeq) break;
      if (msg.writtenSeq !== lastSnapshotSeq + 2) {
        lastSnapshotSeq = -1;
        chunkIndex.invalidate();
        clearEncirclementFactionCaches(encirclementCache);
        break;
      }
      const chunksX = Math.ceil(boardWidth / CHUNK_SIZE);
      const canUpdateIndex =
        chunkIndex.valid &&
        chunkIndex.boardWidth === boardWidth &&
        chunkIndex.boardHeight === boardHeight;
      const dirtyFactions = new Set<number>();
      for (let i = 0; i < count; i++) {
        const recOff = i * 12;
        const x = view.getUint16(recOff, true);
        const y = view.getUint16(recOff + 2, true);
        if (!isValidCoord(x, y, boardWidth, boardHeight)) {
          lastSnapshotSeq = -1;
          chunkIndex.invalidate();
          clearEncirclementFactionCaches(encirclementCache);
          return;
        }
        const off = (y * boardWidth + x) * CELL_BYTES;
        const cellOff = recOff + 4;
        const oldLand = cachedSnapshot[off] & 0x01;
        const oldCore = cachedSnapshot[off + 3] & 0x01;
        const oldFid = cachedSnapshot[off + 4] | (cachedSnapshot[off + 5] << 8);
        const newLand = bytes[cellOff] & 0x01;
        const newCore = bytes[cellOff + 3] & 0x01;
        const newFid = bytes[cellOff + 4] | (bytes[cellOff + 5] << 8);
        if (oldLand !== newLand) encirclementCache = null;
        if (oldLand !== newLand || oldCore !== newCore || oldFid !== newFid) {
          if (oldFid > 0) dirtyFactions.add(oldFid);
          if (newFid > 0) dirtyFactions.add(newFid);
          if (canUpdateIndex) {
            chunkIndex.applyCellDelta(x, y, chunksX, cachedSnapshot, off, bytes, cellOff);
          }
        }
        for (let j = 0; j < CELL_BYTES; j++) cachedSnapshot[off + j] = bytes[cellOff + j];
      }
      lastSnapshotSeq = msg.writtenSeq;
      for (const fid of dirtyFactions) {
        clearEncirclementFactionCache(encirclementCache, fid);
      }
      break;
    }
    case 'advanceEncirclementTicks': {
      if (retainedTicks?.contentId === msg.contentId && retainedTicks.size === encirclementTicksMap.size) {
        encirclementTicksBoardVersion = msg.boardVersion;
      } else {
        self.postMessage({ type: 'encirclementTicksMissing', contentId: msg.contentId });
      }
      break;
    }
    case 'setEncirclementTicks': {
      encirclementTicksMap = buildEncirclementTicksMap(msg.cells);
      retainedTicks = msg.contentId === undefined
        ? null
        : { contentId: msg.contentId, size: encirclementTicksMap.size };
      if (retainedTicks) {
        self.postMessage({ type: 'encirclementTicksReady', contentId: retainedTicks.contentId });
      }
      encirclementTicksBoardVersion =
        typeof msg.boardVersion === 'number' && Number.isFinite(msg.boardVersion)
          ? msg.boardVersion
          : null;
      break;
    }
    case 'invalidateSabCache': {
      lastSnapshotSeq = -1;
      chunkIndex.invalidate();
      if (msg.resetTerrain) {
        captureTerrain++;
        resetClusterSnapshot();
        inspectContext = undefined;
        clearInspectRetry();
        encirclementCache = null;
        retainedTicks = null;
        encirclementTicksMap.clear();
        encirclementTicksBoardVersion = null;
      } else {
        clearEncirclementFactionCaches(encirclementCache);
        if (msg.clearEncirclementTicks) {
          retainedTicks = null;
          encirclementTicksMap.clear();
          encirclementTicksBoardVersion = null;
        }
      }
      break;
    }
    case 'recomputeLabels': {
      clearLabelRetry();
      const labels = computeFactionLabels();
      if (labels !== null) {
        self.postMessage({
          type: 'factionLabels',
          labels,
          labelGen: msg.labelGen,
        });
      } else {
        scheduleLabelRetry(msg.labelGen);
      }
      break;
    }
    case 'computeLabelsFromSnapshot': {
      const snapW = msg.boardWidth;
      const snapH = msg.boardHeight;
      if (
        (!msg.rawCellsBuffer && !msg.owners) ||
        !Number.isFinite(snapW) ||
        !Number.isInteger(snapW) ||
        snapW < 1 ||
        snapW > MAX_BOARD_SIZE ||
        !Number.isFinite(snapH) ||
        !Number.isInteger(snapH) ||
        snapH < 1 ||
        snapH > MAX_BOARD_SIZE
      ) {
        self.postMessage({
          type: 'factionLabels',
          labels: [],
          labelGen: msg.labelGen,
        });
        break;
      }
      const labels = msg.owners instanceof Uint16Array && msg.owners.length === snapW * snapH
        ? computeFactionLabelAnchors(msg.owners, snapW, undefined, undefined, snapH)
        : msg.rawCellsBuffer ? computeFactionLabels(new Uint8Array(msg.rawCellsBuffer), snapW, snapH) : [];
      self.postMessage({
        type: 'factionLabels',
        labels: labels ?? [],
        labelGen: msg.labelGen,
      });
      break;
    }
    case 'inspect': {
      // 旧形式の直接要求も受理する。再試行中は要求時点の条件を保持する。
      let request: InspectMsg;
      if ('myFactionId' in msg) {
        request = msg;
      } else {
        if (!inspectContext || msg.revision !== inspectContext.revision) break;
        request = { ...inspectContext.context, ...msg };
      }
      request.seaSupplySupport = seaSupplySupport;
      clearInspectRetry(resolveInspectSlot(request));
      const res = inspectCell(request);
      if (res.status === 'ok') {
        self.postMessage({
          type: 'inspectResult', requestId: request.requestId, revision: request.revision, info: res.info,
        });
      } else {
        scheduleInspectRetry(request);
      }
      break;
    }
    case 'cancelMultiSelectPlan':
      clearMultiPlanRetry();
      break;
    case 'planMultiSelect': {
      msg.seaSupplySupport = seaSupplySupport;
      clearMultiPlanRetry();
      // 大量選択の計算中に届いた更新は次のタスクで最新の一件だけ計画する。
      if (msg.cells instanceof Int32Array) {
        scheduleMultiPlanRetry(msg, 0);
        break;
      }
      runPlan(msg, 0);
      break;
    }
  }
  };
}
