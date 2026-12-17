import {
  buildOwnedColorGridFromClusterScan,
  captureAutoPaintTargetsFromSnapshot,
  scanOwnedClusterCells,
  type CaptureAutoPaintTargetsFromSnapshotParams,
} from '../shared/autoPaint';
import { readCachedRawSnapshot, type SharedBoardBuffers } from '../shared/sab';

export type ClusterSource = Pick<SharedBoardBuffers, 'rawCells' | 'ctrl' | 'boardWidth' | 'boardHeight'> & {
  x: number;
  y: number;
  factionId: number;
};

export type CaptureRequest = CaptureAutoPaintTargetsFromSnapshotParams & { cluster?: ClusterSource };

export function captureAutoPaint(params: CaptureRequest) {
  if (!params.cluster) return captureAutoPaintTargetsFromSnapshot(params);
  const { boardWidth, boardHeight, x, y, factionId } = params.cluster;
  // 更新との競合で広域探索をやり直さないよう、コピーだけを世代検証する。
  const read = readCachedRawSnapshot(params.cluster, { current: null });
  if (!read.ok) return '盤面更新中のためキャプチャできませんでした。もう一度お試しください';
  const scan = scanOwnedClusterCells(
    read.value, boardWidth, factionId, x, y, params.colorMode, undefined, boardHeight
  );
  if (scan?.truncated) return '陸続きの領土が広すぎるため、矩形ドラッグで範囲を絞ってキャプチャしてください';
  const snapshot = scan && buildOwnedColorGridFromClusterScan(scan);
  if (!snapshot) return '自勢力の領土マスをクリックすると陸続きの領域をキャプチャできます';
  return captureAutoPaintTargetsFromSnapshot({ ...params, snapshot });
}
