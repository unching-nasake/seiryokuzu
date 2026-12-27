import { afterEach, expect, it, vi } from 'vitest';
import { beginMapDevelopment, noteMapDevelopment } from '../renderer/mapDevelopment';
import type { BoardGLRenderer } from '../renderer/glRenderer';
import { downloadBlob } from '../shared/logExport';
import { renderFactionLabels2d } from '../shared/factionLabels';
import { mapAnchorsReady, mapDiplomacyReady, saveLiveMapImage } from './liveMapImage';

vi.mock('../shared/factionLabels', () => ({ renderFactionLabels2d: vi.fn() }));
vi.mock('../shared/logExport', () => ({ downloadBlob: vi.fn() }));
afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it('遠隔の領有更新後は旧Blobを捨て、アンカー応答後の全景だけを保存する', async () => {
  let finish!: BlobCallback;
  const putImageData = vi.fn();
  vi.stubGlobal('document', { createElement: () => ({
    getContext: () => ({ putImageData }), toBlob: (cb: BlobCallback) => { finish = cb; },
  }) });
  let version = 1;
  let accepted = 1;
  const renderer = { boardRevision: 1, overlayMode: 1,
    captureNeutralMap: () => ({ image: { width: 1000, height: 500, remoteColor: version },
      overlayMode: 1, cam: { zoom: 1, cx: 500, cy: 250 } }) };
  const save = () => {
    const at = version;
    if (!mapAnchorsReady(true, 1, 0, at, accepted)) return null;
    return saveLiveMapImage(renderer as unknown as BoardGLRenderer,
      [{ centerX: 999, factionId: accepted, centerY: 200, cellCount: 1, spanW: 1, spanH: 1, isPrimary: true }],
      new Map(), [], true, () => at === version);
  };
  const old = save();
  version++;
  expect(save()).toBeNull();
  finish(new Blob(['old']));
  await expect(old).rejects.toThrow('盤面が変わりました');
  expect(downloadBlob).not.toHaveBeenCalled();
  accepted = version;
  const fresh = save();
  const blob = new Blob(['fresh']);
  finish(blob);
  await fresh;
  expect(putImageData).toHaveBeenLastCalledWith(expect.objectContaining({ remoteColor: 2 }), 0, 0);
  expect(renderFactionLabels2d).toHaveBeenLastCalledWith(expect.objectContaining({
    anchors: [expect.objectContaining({ centerX: 999, factionId: 2 })],
  }));
  expect(downloadBlob).toHaveBeenCalledExactlyOnceWith(expect.any(String), blob);
});

it('同期待ち・キャンバス失敗・変換失敗・変換中の変更は保存せず再試行成功時だけ保存する', async () => {
  let finish!: BlobCallback;
  const canvas = {
    getContext: vi.fn((): object | null => ({ putImageData: vi.fn() })),
    toBlob: (cb: BlobCallback) => { finish = cb; },
  };
  vi.stubGlobal('document', { createElement: () => canvas });
  const renderer = {
    overlayMode: 1, boardRevision: 1, hasPendingDevelopmentUpload: false,
    captureNeutralMap: vi.fn(() => ({ image: { width: 1, height: 1 }, overlayMode: 1 })),
  };
  const cells = new Uint8Array(1);
  const source = { snapshotGen: 1, bufferGen: 1, wsGen: 1, wsConnSeq: 1 };
  beginMapDevelopment(cells, source);
  noteMapDevelopment(cells, source, true);
  let current = true;
  const save = () => saveLiveMapImage(renderer as unknown as BoardGLRenderer,
    [], new Map(), [], false, () => current, { cells, ...source, conn: 1 });
  renderer.captureNeutralMap.mockImplementationOnce(() => { throw new Error('同期中'); });
  await expect(save()).rejects.toThrow('同期中');
  canvas.getContext.mockReturnValueOnce(null);
  await expect(save()).rejects.toThrow('2Dキャンバス');
  const failed = save();
  finish(null);
  await expect(failed).rejects.toThrow('PNG');
  const blob = new Blob([], { type: 'image/png' });
  for (const change of [() => { current = false; }, () => { renderer.overlayMode++; },
      () => { renderer.boardRevision++; }]) {
    current = true;
    const pending = save();
    change();
    finish(blob);
    await expect(pending).rejects.toThrow('盤面が変わりました');
  }
  expect(downloadBlob).not.toHaveBeenCalled();
  renderer.overlayMode = 7;
  const stale = save();
  renderer.hasPendingDevelopmentUpload = true;
  finish(blob);
  await expect(stale).rejects.toThrow('盤面が変わりました');
  expect(downloadBlob).not.toHaveBeenCalled();
  renderer.hasPendingDevelopmentUpload = false;
  for (const recovered of [false, true]) {
    const pending = save();
    noteMapDevelopment(cells, source, false);
    if (recovered) noteMapDevelopment(cells, source, true);
    finish(blob);
    await expect(pending).rejects.toThrow('盤面が変わりました');
    expect(downloadBlob).not.toHaveBeenCalled();
    noteMapDevelopment(cells, source, true);
  }
  const retry = save();
  finish(blob);
  await retry;
  renderer.overlayMode = 1;
  const regular = save();
  renderer.hasPendingDevelopmentUpload = true;
  finish(blob);
  await regular;
  expect(downloadBlob).toHaveBeenCalledTimes(2);
  expect(downloadBlob).toHaveBeenCalledWith(expect.stringMatching(/\.png$/), blob);
});

it.each([4, 6])('mode %i は同世代の公開外交の取得と配色反映まで保存しない', mode => {
  const diplomacy = { wars: [], ceasefire_proposals: [], truces: [], season_id: 1, map_generation: 2,
    alliances: [], protectorates: [] };
  const renderer = { hasAppliedDiplomacy: () => true };
  expect(mapDiplomacyReady(mode, diplomacy, '1:2', -1, 1, [], renderer)).toBe(false);
  expect(mapDiplomacyReady(mode, diplomacy, '1:2', 1, 2, [], renderer)).toBe(false);
  expect(mapDiplomacyReady(mode, diplomacy, '1:3', 2, 2, [], renderer)).toBe(false);
  expect(mapDiplomacyReady(mode, diplomacy, '1:2', 2, 2, [], { hasAppliedDiplomacy: () => false })).toBe(false);
  expect(mapDiplomacyReady(mode, diplomacy, '1:2', 2, 2, [], renderer)).toBe(true);
  expect(mapDiplomacyReady(1, diplomacy, null, -1, 3, [], renderer)).toBe(true);
});
