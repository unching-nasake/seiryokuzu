import { useCallback, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { CELL_BYTES, PALETTE_RGBA_U8 } from '../../shared/protocol';
import { MAX_BOARD_SIZE } from '../../shared/sab';

export type MapPreviewDrawResult = 'ok' | 'aborted' | 'failed';

export function useAdminMapPreview(entityGeneration?: string) {
  const [actualLandPct, setActualLandPct] = useState<string>('--');
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewCleared, setPreviewCleared] = useState(false);
  const previewCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const previewAbortRef = useRef<AbortController | null>(null);
  const previewGenRef = useRef(0);
  const boardGenerationRef = useRef(entityGeneration);

  const cancelPreview = useCallback(() => {
    previewAbortRef.current?.abort();
    previewAbortRef.current = null;
    previewGenRef.current += 1;
  }, []);

  /** 進行中のプレビュー取得を中断し、旧盤面のキャンバス描画と実測値を消去する */
  const clearPreview = useCallback(() => {
    previewAbortRef.current?.abort();
    previewAbortRef.current = null;
    previewGenRef.current += 1;
    const canvas = previewCanvasRef.current;
    if (canvas) {
      const ctx = canvas.getContext('2d');
      if (ctx && canvas.width > 0 && canvas.height > 0) {
        ctx.clearRect(0, 0, canvas.width, canvas.height);
      }
      canvas.width = 0;
      canvas.height = 0;
    }
    setActualLandPct('--');
    setPreviewError(null);
    setPreviewCleared(true);
  }, []);

  const drawPreview = useCallback(async (generation?: string): Promise<MapPreviewDrawResult> => {
    if (generation) boardGenerationRef.current = generation;
    const canvas = previewCanvasRef.current;
    if (!canvas) return 'aborted';
    // 進行中のプレビュー取得をキャンセルし、世代を進めて古い応答による上書きを防止する
    previewAbortRef.current?.abort();
    const controller = new AbortController();
    previewAbortRef.current = controller;
    const gen = ++previewGenRef.current;
    setPreviewError(null);

    const isStale = () => controller.signal.aborted || gen !== previewGenRef.current;
    const failPreview = (message: string): MapPreviewDrawResult => {
      if (isStale()) return 'aborted';
      setPreviewError(message);
      return 'failed';
    };

    // ヘッダーと本文に共通の期限を設ける。中断を無視する読み取りも待ち続けない。
    let timer: ReturnType<typeof setTimeout>;
    const deadline = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error('preview timeout')), 15000);
    });
    try {
      const res = await Promise.race([deadline, fetch('/api/board/snapshot', {
        cache: 'no-store',
        signal: controller.signal,
      })]);
      if (isStale()) return 'aborted';
      if (!res.ok) {
        return failPreview('マッププレビューの取得に失敗しました。再取得をお試しください。');
      }
      const buf = await Promise.race([deadline, res.arrayBuffer()]);
      if (isStale()) return 'aborted';

      const bytes = new Uint8Array(buf);
      const bw = Number(res.headers.get('x-board-width'));
      const bh = Number(res.headers.get('x-board-height'));
      if (
        !Number.isInteger(bw) ||
        !Number.isInteger(bh) ||
        bw <= 0 ||
        bh <= 0 ||
        bw > MAX_BOARD_SIZE ||
        bh > MAX_BOARD_SIZE ||
        bw * bh * CELL_BYTES !== bytes.byteLength
      ) {
        return failPreview('マッププレビューのデータ形式が不正です。再取得をお試しください。');
      }

      const currentCanvas = previewCanvasRef.current;
      if (!currentCanvas || !currentCanvas.isConnected) return 'aborted';

      currentCanvas.width = bw;
      currentCanvas.height = bh;
      currentCanvas.style.aspectRatio = `${bw} / ${bh}`;
      const ctx = currentCanvas.getContext('2d');
      if (!ctx) {
        return failPreview('マッププレビューを描画できませんでした。再取得をお試しください。');
      }

      const img = ctx.createImageData(bw, bh);
      const data = img.data;
      const total = bw * bh;
      let landCells = 0;

      for (let i = 0; i < total; i++) {
        const rOff = i * 8;
        const pOff = i * 4;
        const terrain = bytes[rOff] & 1;
        if (terrain === 0) {
          // 海色 #122338
          data[pOff] = 0x12;
          data[pOff + 1] = 0x23;
          data[pOff + 2] = 0x38;
          data[pOff + 3] = 255;
        } else {
          landCells++;
          const fid = bytes[rOff + 4] | (bytes[rOff + 5] << 8);
          if (fid > 0) {
            const cOff = (bytes[rOff + 1] & 0xff) * 4;
            data[pOff] = PALETTE_RGBA_U8[cOff];
            data[pOff + 1] = PALETTE_RGBA_U8[cOff + 1];
            data[pOff + 2] = PALETTE_RGBA_U8[cOff + 2];
            data[pOff + 3] = 255;
          } else {
            // 中立陸地
            data[pOff] = 0xd1;
            data[pOff + 1] = 0xcb;
            data[pOff + 2] = 0xbb;
            data[pOff + 3] = 255;
          }
        }
      }
      if (isStale()) return 'aborted';
      ctx.putImageData(img, 0, 0);
      setActualLandPct(((landCells / total) * 100).toFixed(1));
      setPreviewError(null);
      setPreviewCleared(false);
      return 'ok';
    } catch {
      if (isStale()) return 'aborted';
      return failPreview('マッププレビューの取得に失敗しました。再取得をお試しください。');
    } finally {
      clearTimeout(timer!);
      controller.abort();
      if (previewAbortRef.current === controller) {
        previewAbortRef.current = null;
      }
    }
  }, []);

  // 他の画面での再生成やシーズン切替を検知したら、旧盤面の実測値と描画を残さない。
  useLayoutEffect(() => {
    if (!entityGeneration) return;
    const previous = boardGenerationRef.current;
    boardGenerationRef.current = entityGeneration;
    if (previous && previous !== entityGeneration) {
      clearPreview();
      void drawPreview();
    }
  }, [entityGeneration, clearPreview, drawPreview]);

  return {
    previewCanvasRef,
    drawPreview,
    cancelPreview,
    clearPreview,
    actualLandPct,
    setActualLandPct,
    previewError,
    previewCleared,
  };
}
