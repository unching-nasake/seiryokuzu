import { expect, it } from 'vitest';
import { packAllCellsToRgba8ui } from '../protocol';
import { prepareFrame } from './prepare';
import { computeTimelapseLeaderboardFromGpu } from './leaderboard';
import { labelOwners } from '../../timelapse-standalone/playback';

it('旧録画の海・中立・旧中核・多層・予約IDでも各走査の結果と一致する', () => {
  const raw = Uint8Array.from({ length: 81 * 43 * 8 }, (_, i) => (i * 113 + (i >> 3)) % 256);
  raw.set([1, 2, 30, 1, 255, 255, 0, 3, 1, 2, 0, 0, 0, 0], 0);
  const gpu = new Uint8Array(81 * 43 * 4);
  const hasOldCore = packAllCellsToRgba8ui(raw, gpu, 81, 17, 32, 43);
  const expected = {
    gpu, hasOldCore, owners: labelOwners(raw),
    leaderboard: computeTimelapseLeaderboardFromGpu(gpu, 81, 43),
  };
  expect(prepareFrame(raw, 17, 32, true, true)).toEqual(expected);
  expect(prepareFrame(raw, 17, 32, false, false)).toEqual({
    gpu, hasOldCore, owners: undefined, leaderboard: undefined,
  });
});
