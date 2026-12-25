import { afterEach, expect, it, vi } from 'vitest';
import type { BoardGLRenderer } from '../renderer/glRenderer';
import { downloadBlob } from '../shared/logExport';
import { saveLiveMapImage } from './liveMapImage';

vi.mock('../shared/logExport', () => ({ downloadBlob: vi.fn() }));
afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it('同期待ち・キャンバス失敗・変換失敗・変換中の変更は保存せず再試行成功時だけ保存する', async () => {
  let finish!: BlobCallback;
  const canvas = {
    getContext: vi.fn((): object | null => ({ putImageData: vi.fn() })),
    toBlob: (cb: BlobCallback) => { finish = cb; },
  };
  vi.stubGlobal('document', { createElement: () => canvas });
  const renderer = {
    overlayMode: 1, boardRevision: 1,
    captureNeutralMap: vi.fn(() => ({ image: { width: 1, height: 1 }, overlayMode: 1 })),
  };
  let current = true;
  const save = () => saveLiveMapImage(renderer as unknown as BoardGLRenderer,
    [], new Map(), [], false, () => current);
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
  const retry = save();
  finish(blob);
  await retry;
  expect(downloadBlob).toHaveBeenCalledExactlyOnceWith(expect.stringMatching(/\.png$/), blob);
});
