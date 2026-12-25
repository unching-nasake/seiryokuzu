import {
  buildOwnedColorGridFromClusterScan,
  captureAutoPaintTargetsFromSnapshot,
  scanOwnedClusterCells,
  type CaptureAutoPaintTargetsFromSnapshotParams,
} from '../shared/autoPaint';
import { readCachedRawSnapshot, type RawSnapshot, type SharedBoardBuffers } from '../shared/sab';

const clusterSnapshotCache: { current: RawSnapshot | null } = { current: null };

export type ClusterSource = Pick<SharedBoardBuffers, 'rawCells' | 'ctrl' | 'boardWidth' | 'boardHeight'> & {
  captureId?: number;
  terrainRev?: number;
  x: number;
  y: number;
  factionId: number;
};

export type CaptureRequest = CaptureAutoPaintTargetsFromSnapshotParams & { cluster?: ClusterSource };

export type CaptureBoard = Omit<ClusterSource, 'x' | 'y' | 'factionId'>;

export function resetClusterSnapshot() {
  clusterSnapshotCache.current = null;
}

export function captureAutoPaint(params: CaptureRequest, board?: CaptureBoard, readCommitted?: () => Uint8Array | null) {
  if (!params.cluster) return captureAutoPaintTargetsFromSnapshot(params);
  const { boardWidth, boardHeight, x, y, factionId } = params.cluster;
  // 更新との競合で広域探索をやり直さないよう、コピーだけを世代検証して同じ盤面では再利用する。
  const useWorker = params.cluster.ctrl && params.cluster.captureId !== undefined;
  if (useWorker && (!board?.ctrl || board.captureId !== params.cluster.captureId ||
      board.terrainRev !== params.cluster.terrainRev ||
      board.boardWidth !== boardWidth || board.boardHeight !== boardHeight)) return null;
  // Worker の確定コピーは同期探索の間だけ借り、取込用キャッシュには保存しない。
  const read = useWorker && readCommitted
    ? { ok: true, value: readCommitted() }
    : readCachedRawSnapshot(useWorker && board ? board : params.cluster, clusterSnapshotCache);
  if (!read.ok || !read.value) return '盤面更新中のためキャプチャできませんでした。もう一度お試しください';
  const scan = scanOwnedClusterCells(
    read.value, boardWidth, factionId, x, y, params.colorMode, undefined, boardHeight
  );
  if (scan?.truncated) return '陸続きの領土が広すぎるため、矩形ドラッグで範囲を絞ってキャプチャしてください';
  const snapshot = scan && buildOwnedColorGridFromClusterScan(scan);
  if (!snapshot) return '自勢力の領土マスをクリックすると陸続きの領域をキャプチャできます';
  return captureAutoPaintTargetsFromSnapshot({ ...params, snapshot });
}
