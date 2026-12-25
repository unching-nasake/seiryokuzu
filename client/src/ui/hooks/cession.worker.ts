import { analyzeCession, type AnalysisInput } from './cessionAnalysis';

// Worker の寿命は同一地形に限定する。海域 ID は初回だけ UI に渡す。
let terrain: number | undefined;
let regions: Uint32Array | null | undefined;
self.onmessage = ({ data }: MessageEvent<AnalysisInput>) => {
  if (terrain !== data.terrain) {
    terrain = data.terrain;
    regions = undefined;
  }
  const result = analyzeCession(data, regions);
  if (!result) {
    self.postMessage(null);
    return;
  }
  if (regions === undefined) regions = result.seaCache.seaRegionIds;
  else result.seaCache.seaRegionIds = null;
  self.postMessage(result, { transfer: [result.cells.buffer] });
};
