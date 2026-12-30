import { computeFactionLabelAnchors, sortFactionAnchors, type ClusterScanScratch } from '../shared/factionLabels';
import { CELL_BYTES, type FactionClusterAnchor } from '../shared/protocol';

export const CHUNK_SIZE = 50;

/** 50x50 チャンク単位の勢力領土・中核セル位置インデックス */
export class LogicChunkIndex {
  public valid = false;
  public boardWidth = 0;
  public boardHeight = 0;
  public chunkFactions: Array<Map<number, number>> = [];
  public chunkCores: Array<Map<number, number>> = [];
  public factionChunks = new Map<number, Set<number>>();
  public factionCoreChunks = new Map<number, Set<number>>();

  private labels: FactionClusterAnchor[] | null = null;
  private readonly changedOwners = new Set<number>();

  /** 所有者が変わった全勢力について、飛地も含め現在の全チャンクを探索する。 */
  public computeLabels(cells: Uint8Array, width: number, height: number, scratch: ClusterScanScratch) {
    this.ensure(cells, width, height);
    if (this.labels && this.changedOwners.size === 0) return this.labels;
    const chunks = new Set<number>();
    const columns = Math.ceil(width / this.chunkSize);
    if (this.labels) {
      for (const fid of this.changedOwners) {
        for (const id of this.factionChunks.get(fid) ?? []) chunks.add(id);
      }
    }
    if (!this.labels || chunks.size * 2 >= this.chunkFactions.length) {
      this.labels = computeFactionLabelAnchors(cells, width, scratch, undefined, height);
    } else {
      const ranges: [number, number][] = [];
      for (const id of chunks) {
        const x = (id % columns) * this.chunkSize;
        const top = Math.floor(id / columns) * this.chunkSize;
        for (let y = top; y < Math.min(height, top + this.chunkSize); y++) {
          ranges.push([y * width + x, y * width + Math.min(width, x + this.chunkSize)]);
        }
      }
      // 全量と同じ行優先順で BFS を開始し、同点時の選択を保つ。
      ranges.sort((a, b) => a[0] - b[0]);
      const next = computeFactionLabelAnchors(cells, width, scratch, undefined, height,
        { factions: this.changedOwners, ranges });
      this.labels = sortFactionAnchors([
        ...this.labels.filter(a => !this.changedOwners.has(a.factionId)), ...next,
      ]);
    }
    this.changedOwners.clear();
    return this.labels;
  }

  constructor(public readonly chunkSize: number = CHUNK_SIZE) {}

  /** インデックスを無効化して内部マップを解放する */
  public invalidate(): void {
    this.labels = null;
    this.changedOwners.clear();
    this.valid = false;
    this.boardWidth = 0;
    this.boardHeight = 0;
    this.chunkFactions = [];
    this.chunkCores = [];
    this.factionChunks.clear();
    this.factionCoreChunks.clear();
  }

  /** チャンク単位の勢力領土カウントを差分更新する (O(1)) */
  public adjustFactionCount(chunkId: number, fid: number, delta: number): void {
    if (fid <= 0 || chunkId < 0 || chunkId >= this.chunkFactions.length) return;
    const map = this.chunkFactions[chunkId];
    const prev = map.get(fid) ?? 0;
    const next = prev + delta;
    if (next <= 0) {
      if (prev > 0) {
        map.delete(fid);
        const set = this.factionChunks.get(fid);
        if (set) {
          set.delete(chunkId);
          if (set.size === 0) {
            this.factionChunks.delete(fid);
          }
        }
      }
    } else {
      map.set(fid, next);
      let set = this.factionChunks.get(fid);
      if (!set) {
        set = new Set<number>();
        this.factionChunks.set(fid, set);
      }
      set.add(chunkId);
    }
  }

  /** チャンク単位の勢力中核カウントを差分更新する (O(1)) */
  public adjustCoreCount(chunkId: number, fid: number, delta: number): void {
    if (fid <= 0 || chunkId < 0 || chunkId >= this.chunkCores.length) return;
    const map = this.chunkCores[chunkId];
    const prev = map.get(fid) ?? 0;
    const next = prev + delta;
    if (next <= 0) {
      if (prev > 0) {
        map.delete(fid);
        const set = this.factionCoreChunks.get(fid);
        if (set) {
          set.delete(chunkId);
          if (set.size === 0) {
            this.factionCoreChunks.delete(fid);
          }
        }
      }
    } else {
      map.set(fid, next);
      let set = this.factionCoreChunks.get(fid);
      if (!set) {
        set = new Set<number>();
        this.factionCoreChunks.set(fid, set);
      }
      set.add(chunkId);
    }
  }

  /** 未構築または盤面サイズ変化時のみ 1 パスで全チャンクの勢力領土・中核インデックスを構築する */
  public ensure(cells: Uint8Array<ArrayBufferLike>, bw: number, bh: number = bw): void {
    if (this.valid && this.boardWidth === bw && this.boardHeight === bh) return;
    if (
      !Number.isInteger(bw) ||
      bw <= 0 ||
      !Number.isInteger(bh) ||
      bh <= 0 ||
      cells.length < bw * bh * CELL_BYTES
    ) {
      this.invalidate();
      return;
    }
    this.labels = null;
    this.changedOwners.clear();
    const chunksX = Math.ceil(bw / this.chunkSize);
    const chunksY = Math.ceil(bh / this.chunkSize);
    const totalChunks = chunksX * chunksY;
    this.chunkFactions = Array.from({ length: totalChunks }, () => new Map<number, number>());
    this.chunkCores = Array.from({ length: totalChunks }, () => new Map<number, number>());
    this.factionChunks.clear();
    this.factionCoreChunks.clear();

    for (let y = 0; y < bh; y++) {
      const cy = Math.floor(y / this.chunkSize);
      const rowStart = y * bw;
      for (let x = 0; x < bw; x++) {
        const off = (rowStart + x) * CELL_BYTES;
        if ((cells[off] & 1) === 0) continue;
        const fid = cells[off + 4] | (cells[off + 5] << 8);
        if (fid === 0) continue;
        const chunkId = cy * chunksX + Math.floor(x / this.chunkSize);
        const map = this.chunkFactions[chunkId];
        map.set(fid, (map.get(fid) ?? 0) + 1);
        let set = this.factionChunks.get(fid);
        if (!set) {
          set = new Set<number>();
          this.factionChunks.set(fid, set);
        }
        set.add(chunkId);

        if ((cells[off + 3] & 0x01) !== 0) {
          const coreMap = this.chunkCores[chunkId];
          coreMap.set(fid, (coreMap.get(fid) ?? 0) + 1);
          let coreSet = this.factionCoreChunks.get(fid);
          if (!coreSet) {
            coreSet = new Set<number>();
            this.factionCoreChunks.set(fid, coreSet);
          }
          coreSet.add(chunkId);
        }
      }
    }
    this.boardWidth = bw;
    this.boardHeight = bh;
    this.valid = true;
  }

  /** 指定セルの旧バイトと新バイトを比較してチャンクインデックスを差分更新する */
  public applyCellDelta(
    x: number,
    y: number,
    cps: number,
    oldCells: Uint8Array<ArrayBufferLike>,
    oldOff: number,
    newBytes: Uint8Array<ArrayBufferLike>,
    newOff: number
  ): void {
    const chunkId = Math.floor(y / this.chunkSize) * cps + Math.floor(x / this.chunkSize);
    const oldLand = (oldCells[oldOff] & 1) === 1;
    const oldFid = oldLand ? oldCells[oldOff + 4] | (oldCells[oldOff + 5] << 8) : 0;
    const oldCoreFid = oldFid > 0 && (oldCells[oldOff + 3] & 1) !== 0 ? oldFid : 0;
    const newLand = (newBytes[newOff] & 1) === 1;
    const newFid = newLand ? newBytes[newOff + 4] | (newBytes[newOff + 5] << 8) : 0;
    const newCoreFid = newFid > 0 && (newBytes[newOff + 3] & 1) !== 0 ? newFid : 0;
    if (oldFid !== newFid) {
      if (oldFid) this.changedOwners.add(oldFid);
      if (newFid) this.changedOwners.add(newFid);
      if (oldFid > 0) this.adjustFactionCount(chunkId, oldFid, -1);
      if (newFid > 0) this.adjustFactionCount(chunkId, newFid, 1);
    }
    if (oldCoreFid !== newCoreFid) {
      if (oldCoreFid > 0) this.adjustCoreCount(chunkId, oldCoreFid, -1);
      if (newCoreFid > 0) this.adjustCoreCount(chunkId, newCoreFid, 1);
    }
  }
}

/** 指定勢力が保有するチャンク集合のみを距離順に走査し、最も近い所有セル（または中核セル）までのチェビシェフ距離を返す */
export function findNearestOwnedDistanceInChunks(
  cells: Uint8Array<ArrayBufferLike>,
  bw: number,
  x: number,
  y: number,
  fid: number,
  ownedChunks: ReadonlySet<number> | undefined,
  coreOnly: boolean,
  chunkSize: number = CHUNK_SIZE,
  cutoff?: number,
  bh: number = bw,
  stats?: { scanned: number }
): number {
  if (
    fid <= 0 ||
    !ownedChunks ||
    ownedChunks.size === 0 ||
    bw <= 0 ||
    bh <= 0 ||
    cells.length < bw * bh * CELL_BYTES
  ) {
    return -1;
  }
  if (stats) stats.scanned++;
  const selfOff = (y * bw + x) * CELL_BYTES;
  if (
    (cells[selfOff] & 1) === 1 &&
    (cells[selfOff + 4] | (cells[selfOff + 5] << 8)) === fid &&
    (!coreOnly || (cells[selfOff + 3] & 1) !== 0)
  ) {
    return 0;
  }

  const chunksX = Math.ceil(bw / chunkSize);
  const chunks: Array<{ x0: number; x1: number; y0: number; y1: number; minDist: number }> = [];
  for (const cid of ownedChunks) {
    const cyc = Math.floor(cid / chunksX);
    const cxc = cid % chunksX;
    const y0 = cyc * chunkSize;
    const y1 = Math.min(bh, y0 + chunkSize);
    const minDy = y < y0 ? y0 - y : y >= y1 ? y - (y1 - 1) : 0;
    const x0 = cxc * chunkSize;
    const x1 = Math.min(bw, x0 + chunkSize);
    const minDx = x < x0 ? x0 - x : x >= x1 ? x - (x1 - 1) : 0;
    chunks.push({ x0, x1, y0, y1, minDist: Math.max(minDx, minDy) });
  }
  chunks.sort((a, b) => a.minDist - b.minDist);

  let best = Number.MAX_SAFE_INTEGER;
  for (let i = 0; i < chunks.length; i++) {
    const chunk = chunks[i];
    if (chunk.minDist >= best) break;

    for (let cy = chunk.y0; cy < chunk.y1; cy++) {
      const dy = Math.abs(cy - y);
      if (dy >= best) continue;
      const rowStart = cy * bw;
      for (let cx = chunk.x0; cx < chunk.x1; cx++) {
        if (stats) stats.scanned++;
        const off = (rowStart + cx) * CELL_BYTES;
        if (
          (cells[off] & 1) === 1 &&
          (cells[off + 4] | (cells[off + 5] << 8)) === fid &&
          (!coreOnly || (cells[off + 3] & 1) !== 0)
        ) {
          const d = Math.max(Math.abs(cx - x), dy);
          if (d < best) {
            best = d;
            if (d <= 1 || (cutoff !== undefined && d <= cutoff)) {
              return d;
            }
          }
        }
      }
    }
  }
  return best === Number.MAX_SAFE_INTEGER ? -1 : best;
}

/** 一つの見積スナップショット内だけで共有する8近傍距離場。仮取得分は planner が別途合成する。 */
export function planDistances(
  cells: Uint8Array, width: number, height: number, index: LogicChunkIndex, count: number
) {
  const fields = new Map<number, Uint16Array>();
  const stats = { scanned: 0, comparisons: 0 };
  // 距離場4枚分のうち1枚分をチャンク内の位置に充てる。各マスは一勢力だけに
  // 属するので、中核を先頭に詰めれば領土用と中核用を合わせても盤面1枚に収まる。
  const size = index.chunkSize;
  const columns = Math.ceil(width / size);
  const positions = new Map<number, Map<number, Uint16Array>>();
  function chunkPositions(cid: number, x0: number, y0: number) {
    let result = positions.get(cid);
    if (result) return result;
    result = new Map();
    const cursors = new Map<number, { front: number; back: number }>();
    for (const [owner, length] of index.chunkFactions[cid]) {
      result.set(owner, new Uint16Array(length));
      cursors.set(owner, { front: 0, back: length });
    }
    for (let y = y0; y < Math.min(height, y0 + size); y++) {
      for (let x = x0; x < Math.min(width, x0 + size); x++) {
        stats.scanned++;
        const off = (y * width + x) * CELL_BYTES;
        if (!(cells[off] & 1)) continue;
        const owner = cells[off+4] | (cells[off+5] << 8);
        if (!owner) continue;
        const list = result.get(owner)!;
        const next = cursors.get(owner)!;
        const pos = (y-y0) * size + x-x0;
        list[(cells[off+3] & 1) ? next.front++ : --next.back] = pos;
      }
    }
    positions.set(cid, result);
    return result;
  }
  // 中核は領土リストの先頭部分。対象ごとに実際の外接矩形を求め、チャンクの
  // 端に空白があっても、同距離の密集地を座標ごとに調べ直さない。
  type Bounds = { minX: number; maxX: number; minY: number; maxY: number };
  const coreBounds = new Map<Uint16Array, Bounds>();
  const ownedBounds = new Map<Uint16Array, Bounds>();
  function boundsFor(list: Uint16Array, length: number) {
    const cache = length === list.length ? ownedBounds : coreBounds;
    let bounds = cache.get(list);
    if (bounds) return bounds;
    let minX = size, minY = size, maxX = -1, maxY = -1;
    for (let i = 0; i < length; i++) {
      stats.comparisons++;
      const x = list[i] % size, y = Math.floor(list[i] / size);
      minX = Math.min(minX, x);
      maxX = Math.max(maxX, x);
      minY = Math.min(minY, y);
      maxY = Math.max(maxY, y);
    }
    bounds = { minX, maxX, minY, maxY };
    cache.set(list, bounds);
    return bounds;
  }
  function nearestPosition(x: number, y: number, fid: number, core: boolean, chunks: Set<number>) {
    // 最も近いチャンクで上界を決め、遠方の密集地を走査しない。
    let nearest = -1, lower = Infinity;
    for (const cid of chunks) {
      const dx = x - (cid % columns) * size, dy = y - Math.floor(cid / columns) * size;
      const bound = Math.max(0, -dx, -dy, dx-size+1, dy-size+1);
      if (bound < lower) {
        nearest = cid;
        lower = bound;
        if (!lower) break;
      }
    }
    let best = Infinity;
    const visit = (cid: number) => {
      const x0 = (cid % columns) * size, y0 = Math.floor(cid / columns) * size;
      const dx = x-x0, dy = y-y0;
      if (Math.max(-dx, -dy, dx-size+1, dy-size+1) >= best) return;
      const list = chunkPositions(cid, x0, y0).get(fid)!;
      const length = core ? index.chunkCores[cid].get(fid)! : list.length;
      let localLower = lower;
      // 少数なら矩形の保存を省き、直接比較する。
      if (length >= 32) {
        const { minX, maxX, minY, maxY } = boundsFor(list, length);
        localLower = Math.max(0, minX - dx, dx - maxX, minY - dy, dy - maxY);
        if (localLower >= best) return;
        // 矩形が埋まっていれば下界そのものが最短距離。
        if (length === (maxX - minX + 1) * (maxY - minY + 1)) {
          best = localLower;
          return;
        }
      }
      for (let i = 0; i < length; i++) {
        stats.comparisons++;
        const pos = list[i];
        best = Math.min(best, Math.max(Math.abs(dx - pos % size), Math.abs(dy - Math.floor(pos / size))));
        if (best === localLower) return;
      }
    };
    visit(nearest);
    if (best > lower) for (const cid of chunks) {
      if (cid !== nearest) visit(cid);
      if (best === lower) break;
    }
    return best;
  }
  function distance(x: number, y: number, fid: number, core: boolean) {
    index.ensure(cells, width, height);
    const chunks = (core ? index.factionCoreChunks : index.factionChunks).get(fid);
    if (!chunks?.size || fid <= 0) return -1;
    const id = core ? fid : -fid;
    let field = fields.get(id);
    if (!field) {
      // 小規模選択とチャンク内位置が16ビットを超える場合は直接探索する。
      if (count < 4096 || size * size > 65536) {
        return findNearestOwnedDistanceInChunks(cells, width, x, y, fid, chunks, core, index.chunkSize, undefined, height, stats);
      }
      if (fields.size >= 3) return nearestPosition(x, y, fid, core, chunks);
      field = new Uint16Array(width * height);
      fields.set(id, field);
      const far = Math.max(width, height) + 1;
      stats.scanned += field.length;
      for (let k = 0; k < field.length; k++) {
        const off = k * CELL_BYTES;
        const source = (cells[off] & 1) && (!core || (cells[off+3] & 1)) &&
          (cells[off+4] | (cells[off+5] << 8)) === fid;
        field[k] = source ? 0 : far;
      }
      // 正逆二方向の走査で直前行の斜め二方向と縦、同行の横から緩和する。
      for (const delta of [1, -1]) {
        for (let k = delta === 1 ? 0 : field.length-1; k >= 0 && k < field.length; k += delta) {
          const prev = k - width * delta;
          const col = k % width;
          let best = field[k];
          if (delta === 1 ? col > 0 : col < width-1) best = Math.min(best, field[k-delta]+1);
          if (prev >= 0 && prev < field.length) {
            best = Math.min(best, field[prev]+1);
            if (col > 0) best = Math.min(best, field[prev-1]+1);
            if (col < width-1) best = Math.min(best, field[prev+1]+1);
          }
          field[k] = best;
        }
      }
    }
    return field[y * width + x];
  }
  return {
    owned: (x:number, y:number, fid:number) => distance(x, y, fid, false),
    core: (x:number, y:number, fid:number) => distance(x, y, fid, true),
    get positionComparisons() { return stats.comparisons; },
    get scannedCells() { return stats.scanned; },
  };
}
