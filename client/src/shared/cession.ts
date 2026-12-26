import { isCellCoastal4, labelSeaRegionsInto } from './encirclement';
import { CELL_BYTES, CessionDirection, CessionMode, CessionSpan } from './protocol';

export const MAX_CESSION_SPANS = 4_000;

type Count = number | null | undefined;

export function formatAnnexationMembers({
  member_count: incoming,
  to_member_count: receiving,
  faction_max_members: limit,
}: {
  member_count: Count;
  to_member_count?: Count;
  faction_max_members?: Count;
}): string {
  const people = (count: Count) => count == null ? '未確認' : `${count}人`;
  const total = receiving == null || incoming == null ? null : receiving + incoming;
  const excess = total != null && limit != null && limit > 0 && total > limit
    ? `（${total - limit}人超過）` : '';
  return `受取${people(receiving)}＋移籍${people(incoming)}＝${people(total)}／上限${limit === 0 ? '無制限' : people(limit)}${excess}`;
}

export function formatDraftAnnexationMembers(
  direction: CessionDirection, own: Count, target: Count, limit: Count
): string {
  return formatAnnexationMembers({
    member_count: direction === 'request' ? target : own,
    to_member_count: direction === 'request' ? own : target,
    faction_max_members: limit,
  });
}

export function normalizeCessionDirection(dir?: string | null): CessionDirection {
  return dir === 'request' ? 'request' : 'offer';
}

/** 指定勢力にとって「受信（応答待ち）」の割譲提案・要求か判定する */
export function isIncomingCessionForFaction(
  p: { from_faction_id: number; to_faction_id: number; direction?: CessionDirection },
  myFactionId: number
): boolean {
  if (myFactionId <= 0) return false;
  return normalizeCessionDirection(p.direction) === 'request'
    ? p.from_faction_id === myFactionId
    : p.to_faction_id === myFactionId;
}

/** 指定勢力にとって「送信中（取り下げ可能側）」の割譲提案・要求か判定する */
export function isOutgoingCessionForFaction(
  p: { from_faction_id: number; to_faction_id: number; direction?: CessionDirection },
  myFactionId: number
): boolean {
  if (myFactionId <= 0) return false;
  return normalizeCessionDirection(p.direction) === 'request'
    ? p.to_faction_id === myFactionId
    : p.from_faction_id === myFactionId;
}

/** 受信した割譲提案・要求を承認する権限があるか判定する（併合要求の承認は勢力主のみ） */
export function canAcceptCession(
  p: { mode: CessionMode; direction?: CessionDirection },
  isLeader: boolean,
  isViceLeader: boolean
): boolean {
  if (normalizeCessionDirection(p.direction) === 'request' && p.mode === 'all') {
    return isLeader;
  }
  return isLeader || isViceLeader;
}

/** 割譲提案・要求を送信または取り下げする権限があるか判定する（自勢力の併合提案のみ勢力主限定） */
export function canManageOutgoingCession(
  p: { mode: CessionMode; direction?: CessionDirection },
  isLeader: boolean,
  isViceLeader: boolean
): boolean {
  if (normalizeCessionDirection(p.direction) === 'offer' && p.mode === 'all') {
    return isLeader;
  }
  return isLeader || isViceLeader;
}

export type CessionEditTool = 'cluster' | 'rect' | 'cell' | 'erase' | 'pan';

export interface CessionSelectionSummary {
  selectedCount: number;
  selectedCoreCount: number;
  totalTerritory: number;
  totalCores: number;
  isAnnexation: boolean;
  wouldLoseAllCoresOnPartial: boolean;
  bbox: [number, number, number, number] | null;
  /** 選択された有効マスと8近傍隣接または同一海域沿岸で接続されている他勢力 ID 一覧（昇順） */
  adjacentFactionIds: number[];
}

/** 海越え沿岸判定用の海域ラベリングおよび海域別沿岸勢力キャッシュ */
export interface CessionSeaCache {
  seaRegionIds: Uint32Array | null;
  coastalFactionsBySea: Map<number, Set<number>>;
}

/** 盤面の海マス（4近傍連結成分）に海域ID（1..N）を採番して返す。海が1マスもなければ null */
export function computeSeaRegionIds(
  rawCells: Uint8Array,
  boardWidth: number,
  boardHeight: number = boardWidth
): Uint32Array | null {
  if (boardWidth <= 0 || boardHeight <= 0) return null;
  const total = boardWidth * boardHeight;
  if (rawCells.byteLength < total * CELL_BYTES) return null;

  const seaRegionIds = new Uint32Array(total);
  return labelSeaRegionsInto(rawCells, boardWidth, seaRegionIds, boardHeight) ? seaRegionIds : null;
}

/** 盤面の海域ごとの沿岸勢力キャッシュを構築する（existingSeaRegionIds を渡せば海域BFSを省略） */
export function buildCessionSeaCache(
  rawCells: Uint8Array,
  boardWidth: number,
  existingSeaRegionIds?: Uint32Array | null,
  boardHeight: number = boardWidth
): CessionSeaCache {
  const seaRegionIds =
    existingSeaRegionIds !== undefined
      ? existingSeaRegionIds
      : computeSeaRegionIds(rawCells, boardWidth, boardHeight);
  const coastalFactionsBySea = new Map<number, Set<number>>();
  if (!seaRegionIds || boardWidth <= 0 || boardHeight <= 0) {
    return { seaRegionIds: null, coastalFactionsBySea };
  }
  const total = boardWidth * boardHeight;
  if (rawCells.byteLength < total * CELL_BYTES || seaRegionIds.length < total) {
    return { seaRegionIds: null, coastalFactionsBySea };
  }

  const addCoastal = (sid: number, fid: number) => {
    if (sid === 0) return;
    let set = coastalFactionsBySea.get(sid);
    if (!set) {
      set = new Set<number>();
      coastalFactionsBySea.set(sid, set);
    }
    set.add(fid);
  };

  for (let y = 0; y < boardHeight; y++) {
    const rowBase = y * boardWidth;
    for (let x = 0; x < boardWidth; x++) {
      const idx = rowBase + x;
      const off = idx * CELL_BYTES;
      if ((rawCells[off] & 1) === 0) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid <= 0) continue;

      if (x > 0) addCoastal(seaRegionIds[idx - 1], fid);
      if (x + 1 < boardWidth) addCoastal(seaRegionIds[idx + 1], fid);
      if (y > 0) addCoastal(seaRegionIds[idx - boardWidth], fid);
      if (y + 1 < boardHeight) addCoastal(seaRegionIds[idx + boardWidth], fid);
    }
  }
  return { seaRegionIds, coastalFactionsBySea };
}

/** セルキー集合（y * boardWidth + x）を水平ランレングス圧縮形式 [y, x1, x2] へ変換する */
export function compressCellKeysToSpans(
  cellKeys: ReadonlySet<number>,
  boardWidth: number,
  boardHeight: number = boardWidth
): CessionSpan[] {
  if (cellKeys.size === 0 || boardWidth <= 0 || boardHeight <= 0) return [];
  const total = boardWidth * boardHeight;
  const sorted = new Uint32Array(cellKeys.size);
  let count = 0;
  for (const key of cellKeys) {
    if (Number.isInteger(key) && key >= 0 && key < total) {
      sorted[count++] = key;
    }
  }
  if (count === 0) return [];
  sorted.subarray(0, count).sort();

  const spans: CessionSpan[] = [];
  let curY = Math.floor(sorted[0] / boardWidth);
  let curX1 = sorted[0] - curY * boardWidth;
  let curX2 = curX1;

  for (let i = 1; i < count; i++) {
    const k = sorted[i];
    const y = Math.floor(k / boardWidth);
    const x = k - y * boardWidth;
    if (y === curY && x === curX2 + 1) {
      curX2 = x;
    } else if (y === curY && x === curX2) {
      continue;
    } else {
      spans.push([curY, curX1, curX2]);
      curY = y;
      curX1 = x;
      curX2 = x;
    }
  }
  spans.push([curY, curX1, curX2]);
  return spans;
}

/**
 * 編集した行だけを再圧縮する。未変更行のスパンは読み取り専用で再利用し、
 * 送信済みのプレビューと同じ配列・タプルを上書きしない。
 */
export function updateCellSpanRows(
  previous: readonly CessionSpan[],
  cellKeys: ReadonlySet<number>,
  changedRows: ReadonlySet<number>,
  boardWidth: number,
  boardHeight: number
): CessionSpan[] {
  if (!cellKeys.size || boardWidth <= 0 || boardHeight <= 0) return [];
  const spans: CessionSpan[] = [];
  let i = 0;
  for (let y = 0; y < boardHeight; y++) {
    const changed = changedRows.has(y);
    while (i < previous.length && previous[i][0] === y) {
      if (!changed) spans.push(previous[i]);
      i++;
    }
    if (!changed) continue;
    const row = y * boardWidth;
    let start = -1;
    for (let x = 0; x < boardWidth; x++) {
      if (cellKeys.has(row + x)) {
        if (start < 0) start = x;
      } else if (start >= 0) {
        spans.push([y, start, x - 1]);
        start = -1;
      }
    }
    if (start >= 0) spans.push([y, start, boardWidth - 1]);
  }
  return spans;
}

/** 選択セル集合のうち、盤面上で現在対象勢力が所有する有効陸地マスのみを水平スパンへ圧縮する */
export function filterActiveFactionSpans(
  rawCells: Uint8Array,
  boardWidth: number,
  selectedKeys: ReadonlySet<number>,
  factionId: number,
  boardHeight: number = boardWidth
): CessionSpan[] {
  if (factionId <= 0 || boardWidth <= 0 || boardHeight <= 0 || selectedKeys.size === 0) return [];
  const total = boardWidth * boardHeight;
  const activeKeys = new Set<number>();
  for (const key of selectedKeys) {
    if (!Number.isInteger(key) || key < 0 || key >= total) continue;
    const off = key * CELL_BYTES;
    if ((rawCells[off] & 1) === 0) continue;
    const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
    if (fid === factionId) {
      activeKeys.add(key);
    }
  }
  return compressCellKeysToSpans(activeKeys, boardWidth, boardHeight);
}

/** スパン配列の総セル数とバウンディングボックス [minX, minY, maxX, maxY] を算出する */
export function computeSpansBoundsAndCount(
  spans: readonly CessionSpan[],
  boardWidth: number,
  boardHeight: number = boardWidth
): { cellCount: number; bbox: [number, number, number, number] | null } {
  if (spans.length === 0 || boardWidth <= 0 || boardHeight <= 0) {
    return { cellCount: 0, bbox: null };
  }
  let cellCount = 0;
  let minX = boardWidth;
  let minY = boardHeight;
  let maxX = -1;
  let maxY = -1;
  for (const [y, rawX1, rawX2] of spans) {
    if (!Number.isInteger(y) || y < 0 || y >= boardHeight) continue;
    const x1 = Math.max(0, Math.min(rawX1, rawX2));
    const x2 = Math.min(boardWidth - 1, Math.max(rawX1, rawX2));
    if (x1 > x2) continue;
    cellCount += x2 - x1 + 1;
    if (x1 < minX) minX = x1;
    if (x2 > maxX) maxX = x2;
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  }
  if (cellCount === 0 || maxX < minX || maxY < minY) {
    return { cellCount: 0, bbox: null };
  }
  return { cellCount, bbox: [minX, minY, maxX, maxY] };
}

/** 8近傍の陸続き領土を近い順に返す。勢力が未指定なら起点の所有者を使う */
export function collectConnectedFactionCluster(
  rawCells: Uint8Array,
  boardWidth: number,
  startX: number,
  startY: number,
  factionId: number | null,
  boardHeight: number = boardWidth,
  limit = Infinity
): number[] {
  if (
    limit <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    startX < 0 ||
    startY < 0 ||
    startX >= boardWidth ||
    startY >= boardHeight
  ) {
    return [];
  }
  const total = boardWidth * boardHeight;
  if (rawCells.byteLength < total * CELL_BYTES) return [];
  const startKey = startY * boardWidth + startX;
  const startOff = startKey * CELL_BYTES;
  if ((rawCells[startOff] & 1) === 0) return [];
  const startFid = rawCells[startOff + 4] | (rawCells[startOff + 5] << 8);
  if (!startFid || (factionId !== null && startFid !== factionId)) return [];

  const visited = new Uint8Array(total);
  visited[startKey] = 1;
  const queue: number[] = [startKey];
  let head = 0;

  while (head < queue.length) {
    const key = queue[head++];
    const y = Math.floor(key / boardWidth);
    const x = key - y * boardWidth;
    const minX = Math.max(0, x - 1);
    const maxX = Math.min(boardWidth - 1, x + 1);
    const minY = Math.max(0, y - 1);
    const maxY = Math.min(boardHeight - 1, y + 1);
    for (let ny = minY; ny <= maxY; ny++) {
      const rowBase = ny * boardWidth;
      for (let nx = minX; nx <= maxX; nx++) {
        const nKey = rowBase + nx;
        if (visited[nKey] !== 0) continue;
        const off = nKey * CELL_BYTES;
        if ((rawCells[off] & 1) === 0) continue;
        const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
        if (fid === startFid) {
          if (queue.length >= limit) return queue;
          visited[nKey] = 1;
          queue.push(nKey);
        }
      }
    }
  }
  return queue;
}

/**
 * 8近傍の陸続き領土のうち `targetKeys` に含まれるマスだけを返す。
 * `targetKeys` の全要素が見つかった時点で即座に走査を打ち切る（解除時の不要な全域走査を防ぐ）。
 */
export function collectConnectedFactionClusterTargets(
  rawCells: Uint8Array,
  boardWidth: number,
  startX: number,
  startY: number,
  factionId: number | null,
  targetKeys: ReadonlySet<number>,
  boardHeight: number = boardWidth
): number[] {
  if (
    targetKeys.size === 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    startX < 0 ||
    startY < 0 ||
    startX >= boardWidth ||
    startY >= boardHeight
  ) {
    return [];
  }
  const total = boardWidth * boardHeight;
  if (rawCells.byteLength < total * CELL_BYTES) return [];
  const startKey = startY * boardWidth + startX;
  const startOff = startKey * CELL_BYTES;
  if ((rawCells[startOff] & 1) === 0) return [];
  const startFid = rawCells[startOff + 4] | (rawCells[startOff + 5] << 8);
  if (!startFid || (factionId !== null && startFid !== factionId)) return [];

  const found: number[] = [];
  let remaining = targetKeys.size;
  if (targetKeys.has(startKey)) {
    found.push(startKey);
    remaining -= 1;
    if (remaining === 0) return found;
  }

  // まず targetKeys 内だけの 8近傍連結を辿り、全対象が見つかれば盤面全体の visited 確保と走査を省略する。
  const directVisited = new Set<number>([startKey]);
  const directQueue: number[] = [startKey];
  let directHead = 0;
  while (directHead < directQueue.length) {
    const key = directQueue[directHead++];
    const y = Math.floor(key / boardWidth);
    const x = key - y * boardWidth;
    const minX = Math.max(0, x - 1);
    const maxX = Math.min(boardWidth - 1, x + 1);
    const minY = Math.max(0, y - 1);
    const maxY = Math.min(boardHeight - 1, y + 1);
    for (let ny = minY; ny <= maxY; ny++) {
      const rowBase = ny * boardWidth;
      for (let nx = minX; nx <= maxX; nx++) {
        const nKey = rowBase + nx;
        if (directVisited.has(nKey) || !targetKeys.has(nKey)) continue;
        const off = nKey * CELL_BYTES;
        if ((rawCells[off] & 1) === 0) continue;
        const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
        if (fid !== startFid) continue;
        directVisited.add(nKey);
        directQueue.push(nKey);
        found.push(nKey);
        remaining -= 1;
        if (remaining === 0) return found;
      }
    }
  }

  // 非選択の同一勢力領土を経由して別位置の targetKeys に繋がり得る場合だけ全域 BFS（全対象発見で即打ち切り）
  const visited = new Uint8Array(total);
  const queue: number[] = [];
  for (const key of directVisited) {
    visited[key] = 1;
    queue.push(key);
  }
  let head = 0;
  while (head < queue.length) {
    const key = queue[head++];
    const y = Math.floor(key / boardWidth);
    const x = key - y * boardWidth;
    const minX = Math.max(0, x - 1);
    const maxX = Math.min(boardWidth - 1, x + 1);
    const minY = Math.max(0, y - 1);
    const maxY = Math.min(boardHeight - 1, y + 1);
    for (let ny = minY; ny <= maxY; ny++) {
      const rowBase = ny * boardWidth;
      for (let nx = minX; nx <= maxX; nx++) {
        const nKey = rowBase + nx;
        if (visited[nKey] !== 0) continue;
        const off = nKey * CELL_BYTES;
        if ((rawCells[off] & 1) === 0) continue;
        const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
        if (fid !== startFid) continue;
        visited[nKey] = 1;
        queue.push(nKey);
        if (targetKeys.has(nKey)) {
          found.push(nKey);
          remaining -= 1;
          if (remaining === 0) return found;
        }
      }
    }
  }
  return found;
}

/** 盤面全体から指定勢力の全領土セルキー集合を収集する */
export function collectAllFactionCellKeys(
  rawCells: Uint8Array,
  boardWidth: number,
  factionId: number,
  boardHeight: number = boardWidth
): Set<number> {
  const keys = new Set<number>();
  if (factionId <= 0 || boardWidth <= 0 || boardHeight <= 0) return keys;
  const total = boardWidth * boardHeight;
  for (let i = 0; i < total; i++) {
    const off = i * CELL_BYTES;
    if ((rawCells[off] & 1) === 0) continue;
    const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
    if (fid === factionId) {
      keys.add(i);
    }
  }
  return keys;
}

/** 指定矩形範囲内に含まれる自勢力領土のセルキー一覧を返す */
export function collectFactionCellKeysInRect(
  rawCells: Uint8Array,
  boardWidth: number,
  rawX1: number,
  rawY1: number,
  rawX2: number,
  rawY2: number,
  factionId: number,
  boardHeight: number = boardWidth,
  targets?: ReadonlySet<number>,
  occupiedOnly = false
): number[] {
  if (factionId <= 0 || boardWidth <= 0 || boardHeight <= 0 || targets?.size === 0) return [];
  const x1 = Math.max(0, Math.min(rawX1, rawX2));
  const x2 = Math.min(boardWidth - 1, Math.max(rawX1, rawX2));
  const y1 = Math.max(0, Math.min(rawY1, rawY2));
  const y2 = Math.min(boardHeight - 1, Math.max(rawY1, rawY2));
  if (x1 > x2 || y1 > y2) return [];
  const keys: number[] = [];
  const visit = (k: number) => {
    const off = k * CELL_BYTES;
    if (!(rawCells[off] & 1) || (occupiedOnly && (rawCells[off+3] & 1))) return;
    if ((rawCells[off+4] | (rawCells[off+5] << 8)) === factionId) keys.push(k);
  };
  if (targets && targets.size < (x2-x1+1)*(y2-y1+1)) {
    for (const k of targets) {
      const x = k % boardWidth, y = Math.floor(k / boardWidth);
      if (x >= x1 && x <= x2 && y >= y1 && y <= y2) visit(k);
    }
  } else {
    for (let y = y1; y <= y2; y++) {
      for (let x = x1; x <= x2; x++) {
        const k = y * boardWidth + x;
        if (!targets || targets.has(k)) visit(k);
      }
    }
  }
  return keys;
}

/** 選択セル集合の中に指定勢力所有の沿岸陸地マス（4近傍に海あり）が含まれるか判定する */
export function hasCoastalCellInKeys(
  rawCells: Uint8Array,
  boardWidth: number,
  selectedKeys: ReadonlySet<number>,
  factionId: number,
  seaRegionIds?: Uint32Array | null,
  boardHeight: number = boardWidth
): boolean {
  if (
    factionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    selectedKeys.size === 0 ||
    seaRegionIds === null
  ) {
    return false;
  }
  const total = boardWidth * boardHeight;
  if (rawCells.byteLength < total * CELL_BYTES) return false;
  for (const key of selectedKeys) {
    if (!Number.isInteger(key) || key < 0 || key >= total) continue;
    const off = key * CELL_BYTES;
    if ((rawCells[off] & 1) === 0) continue;
    const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
    if (fid !== factionId) continue;
    const y = Math.floor(key / boardWidth);
    const x = key - y * boardWidth;
    if (isCellCoastal4(rawCells, boardWidth, x, y, boardHeight)) {
      return true;
    }
  }
  return false;
}

/** 指定セル (x, y) の上下左右4近傍にある海域ID（非0）を out へ追加する */
function collectCellSeaIds(
  seaRegionIds: Uint32Array,
  boardWidth: number,
  boardHeight: number,
  x: number,
  y: number,
  out: Set<number>
): void {
  const idx = y * boardWidth + x;
  if (x > 0) {
    const sid = seaRegionIds[idx - 1];
    if (sid !== 0) out.add(sid);
  }
  if (x + 1 < boardWidth) {
    const sid = seaRegionIds[idx + 1];
    if (sid !== 0) out.add(sid);
  }
  if (y > 0) {
    const sid = seaRegionIds[idx - boardWidth];
    if (sid !== 0) out.add(sid);
  }
  if (y + 1 < boardHeight) {
    const sid = seaRegionIds[idx + boardWidth];
    if (sid !== 0) out.add(sid);
  }
}

/** 指定セル (x, y) の8近傍に存在する他勢力の陸地セル勢力IDを out へ追加する */
function addAdjacentFactionsAt(
  rawCells: Uint8Array,
  boardWidth: number,
  boardHeight: number,
  x: number,
  y: number,
  myFactionId: number,
  out: Set<number>
): void {
  const minX = Math.max(0, x - 1);
  const maxX = Math.min(boardWidth - 1, x + 1);
  const minY = Math.max(0, y - 1);
  const maxY = Math.min(boardHeight - 1, y + 1);
  for (let ny = minY; ny <= maxY; ny++) {
    const rowBase = ny * boardWidth;
    for (let nx = minX; nx <= maxX; nx++) {
      if (nx === x && ny === y) continue;
      const nOff = (rowBase + nx) * CELL_BYTES;
      if ((rawCells[nOff] & 1) === 0) continue;
      const nFid = rawCells[nOff + 4] | (rawCells[nOff + 5] << 8);
      if (nFid > 0 && nFid !== myFactionId) {
        out.add(nFid);
      }
    }
  }
}

/** 盤面全体から自勢力と8近傍隣接または同一海域の沿岸で接続している他勢力 ID 一覧を昇順で返す */
export function collectFactionsAdjacentToFaction(
  rawCells: Uint8Array,
  boardWidth: number,
  myFactionId: number,
  seaCache?: CessionSeaCache,
  boardHeight: number = boardWidth,
  totalsByFaction?: Map<number, { totalTerritory: number; totalCores: number }>
): number[] {
  if (myFactionId <= 0 || boardWidth <= 0 || boardHeight <= 0) return [];
  const total = boardWidth * boardHeight;
  if (rawCells.byteLength < total * CELL_BYTES) return [];

  const adjacent = new Set<number>();
  const mySeaIds = new Set<number>();
  let hasCoastal = false;

  for (let y = 0; y < boardHeight; y++) {
    const rowBase = y * boardWidth;
    for (let x = 0; x < boardWidth; x++) {
      const off = (rowBase + x) * CELL_BYTES;
      if ((rawCells[off] & 1) === 0) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      // 要求先の切替だけで盤面を再走査しないよう、隣接判定と同時に集計する。
      if (totalsByFaction && fid > 0 && fid !== myFactionId) {
        let totals = totalsByFaction.get(fid);
        if (!totals) {
          totals = { totalTerritory: 0, totalCores: 0 };
          totalsByFaction.set(fid, totals);
        }
        totals.totalTerritory++;
        totals.totalCores += rawCells[off + 3] & 1;
      }
      if (fid !== myFactionId) continue;
      addAdjacentFactionsAt(rawCells, boardWidth, boardHeight, x, y, myFactionId, adjacent);
      if (seaCache) {
        if (seaCache.seaRegionIds) {
          collectCellSeaIds(seaCache.seaRegionIds, boardWidth, boardHeight, x, y, mySeaIds);
        }
      } else if (!hasCoastal && isCellCoastal4(rawCells, boardWidth, x, y, boardHeight)) {
        hasCoastal = true;
      }
    }
  }

  let resolvedSeaCache = seaCache;
  if (!resolvedSeaCache && hasCoastal) {
    resolvedSeaCache = buildCessionSeaCache(rawCells, boardWidth, undefined, boardHeight);
    if (resolvedSeaCache.seaRegionIds) {
      for (let y = 0; y < boardHeight; y++) {
        const rowBase = y * boardWidth;
        for (let x = 0; x < boardWidth; x++) {
          const off = (rowBase + x) * CELL_BYTES;
          if ((rawCells[off] & 1) === 0) continue;
          const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
          if (fid !== myFactionId) continue;
          collectCellSeaIds(resolvedSeaCache.seaRegionIds, boardWidth, boardHeight, x, y, mySeaIds);
        }
      }
    }
  }

  if (resolvedSeaCache && mySeaIds.size > 0) {
    for (const sid of mySeaIds) {
      const fids = resolvedSeaCache.coastalFactionsBySea.get(sid);
      if (!fids) continue;
      for (const fid of fids) {
        if (fid > 0 && fid !== myFactionId) {
          adjacent.add(fid);
        }
      }
    }
  }

  return Array.from(adjacent).sort((a, b) => a - b);
}

/** 盤面全体から指定勢力の現在の総領土数・総中核数を直接集計する */
export function countFactionTerritoryAndCores(
  rawCells: Uint8Array,
  boardWidth: number,
  factionId: number,
  boardHeight: number = boardWidth
): { totalTerritory: number; totalCores: number } {
  if (factionId <= 0 || boardWidth <= 0 || boardHeight <= 0) {
    return { totalTerritory: 0, totalCores: 0 };
  }
  const total = boardWidth * boardHeight;
  if (rawCells.byteLength < total * CELL_BYTES) {
    return { totalTerritory: 0, totalCores: 0 };
  }
  let totalTerritory = 0;
  let totalCores = 0;
  for (let i = 0; i < total; i++) {
    const off = i * CELL_BYTES;
    if ((rawCells[off] & 1) === 0) continue;
    const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
    if (fid !== factionId) continue;
    totalTerritory++;
    if ((rawCells[off + 3] & 1) !== 0) {
      totalCores++;
    }
  }
  return { totalTerritory, totalCores };
}

/**
 * 同一地理スナップショットでの編集用。所有変更時は新しい索引に交換する。
 * 各マスが寄与した隣接・接触海域を参照数で管理し、境界の除去にも対応する。
 */
export class CessionSelectionIndex {
  private readonly rows = new Map<number, CessionSpan[]>();
  private readonly adjacent = new Map<number, number>();
  private readonly seas = new Map<number, number>();
  private readonly columns = new Map<number, number>();
  private readonly active = new Set<number>();
  private cores = 0;
  private spans: CessionSpan[] = [];

  constructor(readonly cells: Uint8Array, readonly width: number, readonly height: number,
    readonly owner: number, private readonly sea: CessionSeaCache) {}

  update(selected: ReadonlySet<number>, changed: Iterable<number>) {
    const dirty = new Set<number>();
    const shift = (counts: Map<number, number>, id: number, amount: number) => {
      const next = (counts.get(id) ?? 0) + amount;
      if (next) counts.set(id, next);
      else counts.delete(id);
    };
    const ids = new Set<number>();
    const { cells, width, height, owner } = this;
    for (const key of changed) {
      if (!Number.isInteger(key) || key < 0 || key >= width * height) continue;
      const off = key * CELL_BYTES;
      if (!(cells[off] & 1) || (cells[off + 4] | (cells[off + 5] << 8)) !== owner) continue;
      const add = selected.has(key);
      if (this.active.has(key) === add) continue;
      if (add) this.active.add(key);
      else this.active.delete(key);
      const delta = add ? 1 : -1;
      if (cells[off + 3] & 1) this.cores += delta;
      const x = key % width, y = (key - x) / width;
      shift(this.columns, x, delta);
      dirty.add(y);
      ids.clear();
      addAdjacentFactionsAt(cells, width, height, x, y, owner, ids);
      for (const id of ids) shift(this.adjacent, id, delta);
      if (this.sea.seaRegionIds) {
        ids.clear();
        collectCellSeaIds(this.sea.seaRegionIds, width, height, x, y, ids);
        for (const id of ids) shift(this.seas, id, delta);
      }
    }
    for (const y of dirty) {
      const row: CessionSpan[] = [];
      for (let x = 0; x < width; x++) {
        if (!this.active.has(y * width + x)) continue;
        const start = x;
        while (x + 1 < width && this.active.has(y * width + x + 1)) x++;
        row.push([y, start, x]);
      }
      if (row.length) this.rows.set(y, row);
      else this.rows.delete(y);
    }
    if (dirty.size) {
      const spans: CessionSpan[] = [];
      for (let y = 0; y < height; y++) {
        const row = this.rows.get(y);
        if (row) spans.push(...row);
      }
      this.spans = spans;
    }
    return this.spans;
  }

  summary(totals: { totalTerritory: number; totalCores: number }): CessionSelectionSummary {
    const selectedCount = this.active.size;
    const totalTerritory = Math.max(selectedCount, totals.totalTerritory);
    const totalCores = Math.max(this.cores, totals.totalCores);
    const isAnnexation = totalTerritory > 0 && selectedCount >= totalTerritory;
    const ids = new Set(this.adjacent.keys());
    for (const sid of this.seas.keys()) {
      for (const fid of this.sea.coastalFactionsBySea.get(sid) ?? []) {
        if (fid > 0 && fid !== this.owner) ids.add(fid);
      }
    }
    return {
      selectedCount, selectedCoreCount: this.cores, totalTerritory, totalCores, isAnnexation,
      wouldLoseAllCoresOnPartial: !isAnnexation && selectedCount > 0 && this.cores >= totalCores,
      bbox: selectedCount ? [Math.min(...this.columns.keys()), this.spans[0][0],
        Math.max(...this.columns.keys()), this.spans[this.spans.length - 1][0]] : null,
      adjacentFactionIds: Array.from(ids).sort((a, b) => a - b),
    };
  }
}

/** 選択中セル集合と盤面状態から割譲サマリ（選択数・中核数・全領土数・併合判定・bbox・隣接/海越え接続勢力）を集計する */
export function summarizeCessionSelection(
  rawCells: Uint8Array,
  boardWidth: number,
  selectedKeys: ReadonlySet<number>,
  factionId: number,
  knownTotals?: { totalTerritory: number; totalCores: number },
  seaCache?: CessionSeaCache | null,
  boardHeight: number = boardWidth
): CessionSelectionSummary {
  if (factionId <= 0 || boardWidth <= 0 || boardHeight <= 0) {
    return {
      selectedCount: 0,
      selectedCoreCount: 0,
      totalTerritory: 0,
      totalCores: 0,
      isAnnexation: false,
      wouldLoseAllCoresOnPartial: false,
      bbox: null,
      adjacentFactionIds: [],
    };
  }
  const total = boardWidth * boardHeight;
  let totalTerritory = 0;
  let totalCores = 0;
  let selectedCount = 0;
  let selectedCoreCount = 0;
  let minX = boardWidth;
  let minY = boardHeight;
  let maxX = -1;
  let maxY = -1;
  const adjacentSet = new Set<number>();
  const selectedSeaIds = new Set<number>();
  let hasCoastalSelected = false;

  if (knownTotals) {
    // 勢力総数が既知の場合は全盤面走査せず選択セル集合のみを O(|selectedKeys|) で集計する
    totalTerritory = Math.max(0, knownTotals.totalTerritory);
    totalCores = Math.max(0, knownTotals.totalCores);
    for (const key of selectedKeys) {
      if (key < 0 || key >= total) continue;
      const off = key * CELL_BYTES;
      if ((rawCells[off] & 1) === 0) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid !== factionId) continue;

      selectedCount++;
      if ((rawCells[off + 3] & 1) !== 0) {
        selectedCoreCount++;
      }
      const y = Math.floor(key / boardWidth);
      const x = key - y * boardWidth;
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
      addAdjacentFactionsAt(rawCells, boardWidth, boardHeight, x, y, factionId, adjacentSet);
      if (seaCache !== undefined) {
        if (seaCache?.seaRegionIds) {
          collectCellSeaIds(seaCache.seaRegionIds, boardWidth, boardHeight, x, y, selectedSeaIds);
        }
      } else if (!hasCoastalSelected && isCellCoastal4(rawCells, boardWidth, x, y, boardHeight)) {
        hasCoastalSelected = true;
      }
    }
    if (selectedCount > totalTerritory) {
      totalTerritory = selectedCount;
    }
    if (selectedCoreCount > totalCores) {
      totalCores = selectedCoreCount;
    }
  } else {
    for (let i = 0; i < total; i++) {
      const off = i * CELL_BYTES;
      if ((rawCells[off] & 1) === 0) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid !== factionId) continue;

      totalTerritory++;
      const isCore = (rawCells[off + 3] & 1) !== 0;
      if (isCore) totalCores++;

      if (selectedKeys.has(i)) {
        selectedCount++;
        if (isCore) selectedCoreCount++;
        const y = Math.floor(i / boardWidth);
        const x = i - y * boardWidth;
        if (x < minX) minX = x;
        if (x > maxX) maxX = x;
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
        addAdjacentFactionsAt(rawCells, boardWidth, boardHeight, x, y, factionId, adjacentSet);
        if (seaCache !== undefined) {
          if (seaCache?.seaRegionIds) {
            collectCellSeaIds(seaCache.seaRegionIds, boardWidth, boardHeight, x, y, selectedSeaIds);
          }
        } else if (!hasCoastalSelected && isCellCoastal4(rawCells, boardWidth, x, y, boardHeight)) {
          hasCoastalSelected = true;
        }
      }
    }
  }

  let resolvedSeaCache: CessionSeaCache | null | undefined = seaCache;
  if (seaCache === undefined && hasCoastalSelected) {
    resolvedSeaCache = buildCessionSeaCache(rawCells, boardWidth, undefined, boardHeight);
    if (resolvedSeaCache.seaRegionIds) {
      for (const key of selectedKeys) {
        if (key < 0 || key >= total) continue;
        const off = key * CELL_BYTES;
        if ((rawCells[off] & 1) === 0) continue;
        const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
        if (fid !== factionId) continue;
        const y = Math.floor(key / boardWidth);
        const x = key - y * boardWidth;
        collectCellSeaIds(resolvedSeaCache.seaRegionIds, boardWidth, boardHeight, x, y, selectedSeaIds);
      }
    }
  }

  if (resolvedSeaCache && selectedSeaIds.size > 0) {
    for (const sid of selectedSeaIds) {
      const fids = resolvedSeaCache.coastalFactionsBySea.get(sid);
      if (!fids) continue;
      for (const fid of fids) {
        if (fid > 0 && fid !== factionId) {
          adjacentSet.add(fid);
        }
      }
    }
  }

  const isAnnexation = totalTerritory > 0 && selectedCount >= totalTerritory;
  return {
    selectedCount,
    selectedCoreCount,
    totalTerritory,
    totalCores,
    isAnnexation,
    wouldLoseAllCoresOnPartial: !isAnnexation && selectedCount > 0 && selectedCoreCount >= totalCores,
    bbox: selectedCount > 0 && maxX >= minX && maxY >= minY ? [minX, minY, maxX, maxY] : null,
    adjacentFactionIds: Array.from(adjacentSet).sort((a, b) => a - b),
  };
}
