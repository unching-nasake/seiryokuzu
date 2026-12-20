import { computeFactionLabelAnchors, type ClusterScanScratch } from '../shared/factionLabels';

let scratch: ClusterScanScratch | undefined;
self.onmessage = ({ data }: MessageEvent<{ owners: Uint16Array; width: number; height: number }>) => {
  const { owners, width, height } = data;
  const total = width * height;
  if (scratch?.visited.length !== total) {
    scratch = { visited: new Uint8Array(total), queue: new Int32Array(total) };
  }
  self.postMessage(computeFactionLabelAnchors(owners, width, scratch, undefined, height));
};
