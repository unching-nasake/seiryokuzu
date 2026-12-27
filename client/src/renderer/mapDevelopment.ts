// 同サイズの再接続でも初期値・前回値の GPU 転送と正本の受理を区別する。
export interface MapDevelopment {
  cells: Uint8Array;
  bufferGen: number;
  wsGen: number;
  conn: number | null;
}

interface Source {
  snapshotGen: number;
  bufferGen: number;
  wsGen: number;
  wsConnSeq: number;
}
const snapshots = new WeakMap<Uint8Array, Source & { ready: boolean }>();

export function beginMapDevelopment(cells: Uint8Array, source: Source) {
  snapshots.set(cells, { ...source, ready: false });
}

export function noteMapDevelopment(cells: Uint8Array, source: Source, ready: boolean) {
  const current = snapshots.get(cells);
  if (current && current.snapshotGen === source.snapshotGen &&
      current.bufferGen === source.bufferGen && current.wsGen === source.wsGen &&
      current.wsConnSeq === source.wsConnSeq) {
    if (!ready) snapshots.set(cells, { ...current, ready: false });
    else current.ready = true;
  }
}

// タイムラプスなどライブ同期の管理外にある配列には適用しない。
export function developmentInvalidated(cells: Uint8Array | null) {
  return !!cells && snapshots.get(cells)?.ready === false;
}

// 同じ接続・配列で失効後に再受理しても撮影時の正本とは区別する。
export function mapDevelopmentToken(source: MapDevelopment) {
  return mapDevelopmentReady(source) ? snapshots.get(source.cells) : undefined;
}

export function mapDevelopmentReady({ cells, bufferGen, wsGen, conn }: MapDevelopment) {
  const current = snapshots.get(cells);
  return conn !== null && current?.ready && current.bufferGen === bufferGen &&
    current.wsGen === wsGen && current.wsConnSeq === conn;
}

/** 同じ配列の再利用時も beginMapDevelopment で旧スナップショットを失効させる。 */
export function developmentSynced(cells: Uint8Array | undefined, wsGen: number, conn: number | null | undefined) {
  const current = cells && snapshots.get(cells);
  return !!current?.ready && current.wsGen === wsGen && current.wsConnSeq === conn;
}
