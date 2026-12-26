import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { CELL_BYTES } from '../../shared/protocol';
import { FakeDocument } from '../testFakeDom';
import { type MapPreviewDrawResult, useAdminMapPreview } from './useAdminMapPreview';

interface MockCanvas {
  width: number;
  height: number;
  isConnected: boolean;
  style: { aspectRatio: string };
  clearRect: ReturnType<typeof vi.fn>;
  putImageData: ReturnType<typeof vi.fn>;
  getContext: ReturnType<typeof vi.fn>;
}

function makeMockCanvas(): MockCanvas {
  const clearRect = vi.fn();
  const putImageData = vi.fn();
  const getContext = vi.fn(() => ({
    clearRect,
    createImageData: (w: number, h: number) => ({ data: new Uint8ClampedArray(w * h * 4) }),
    putImageData,
  }));
  return {
    width: 2,
    height: 2,
    isConnected: true,
    style: { aspectRatio: '2 / 2' },
    clearRect,
    putImageData,
    getContext,
  };
}

function makeSnapshotResponse(width: number, height: number, landCount: number): Response {
  const bytes = new Uint8Array(width * height * CELL_BYTES);
  for (let i = 0; i < landCount; i++) {
    bytes[i * CELL_BYTES] = 1; // 陸地
  }
  return {
    ok: true,
    headers: new Headers({
      'x-board-width': String(width),
      'x-board-height': String(height),
    }),
    arrayBuffer: async () => bytes.buffer,
  } as unknown as Response;
}

describe('useAdminMapPreview', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  function mountHook(generation?: string) {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    let latest!: ReturnType<typeof useAdminMapPreview>;
    function Harness(props: { generation?: string }) {
      latest = useAdminMapPreview(props.generation);
      return h('div', null);
    }
    act(() => {
      render(h(Harness, { generation }), root);
    });
    return {
      setGeneration: (generation: string) => render(h(Harness, { generation }), root),
      get current() {
        return latest;
      },
      unmount: () => {
        act(() => {
          render(null, root);
        });
      },
    };
  }

  it('本文停止は期限で失敗し再取得後に旧画像を反映しない', async () => {
    vi.useFakeTimers();
    const harness = mountHook('old');
    const canvas = makeMockCanvas();
    harness.current.previewCanvasRef.current = canvas as unknown as HTMLCanvasElement;
    let deliver!: (buf: ArrayBuffer) => void;
    const pending = new Promise<ArrayBuffer>(resolve => { deliver = resolve; });
    const fetchMock = vi.fn()
      .mockResolvedValueOnce({ ...makeSnapshotResponse(2, 2, 1), arrayBuffer: () => pending })
      .mockResolvedValueOnce(makeSnapshotResponse(4, 2, 6));
    vi.stubGlobal('fetch', fetchMock);
    try {
      await act(async () => {
        const result = harness.current.drawPreview();
        await vi.advanceTimersByTimeAsync(15000);
        expect(await result).toBe('failed');
      });
      expect(harness.current.previewError).toBeTruthy();
      await act(async () => { await harness.current.drawPreview('new'); });
      deliver(new ArrayBuffer(4 * CELL_BYTES));
      await pending;
      expect(canvas.putImageData).toHaveBeenCalledOnce();
      expect(harness.current.actualLandPct).toBe('75.0');
    } finally {
      harness.unmount();
      vi.useRealTimers();
    }
  });

  it('別画面の再生成時だけ古い盤面を消去し、手元で再取得した盤面は二重取得しない', async () => {
    const harness = mountHook('board-1');
    const canvas = makeMockCanvas();
    harness.current.previewCanvasRef.current = canvas as unknown as HTMLCanvasElement;
    let deliver!: (response: Response) => void;
    const pending = new Promise<Response>((resolve) => { deliver = resolve; });
    const fetchMock = vi.fn()
      .mockResolvedValueOnce(makeSnapshotResponse(2, 2, 2))
      .mockReturnValueOnce(pending)
      .mockResolvedValueOnce(makeSnapshotResponse(4, 2, 6));
    vi.stubGlobal('fetch', fetchMock);
    await act(async () => { await harness.current.drawPreview(); });
    act(() => { harness.setGeneration('board-2'); });
    expect(canvas.clearRect).toHaveBeenCalledTimes(1);
    expect(harness.current.actualLandPct).toBe('--');
    await act(async () => {
      deliver(makeSnapshotResponse(4, 2, 2));
      await pending;
    });
    await vi.waitFor(() => expect(canvas.width).toBe(4));
    expect(harness.current.actualLandPct).toBe('25.0');
    await act(async () => {
      await harness.current.drawPreview('board-3');
      harness.setGeneration('board-3');
    });
    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(harness.current.actualLandPct).toBe('75.0');
    harness.unmount();
  });

  it('clearPreviewで旧キャンバスを消去し、取得失敗と中断・旧世代応答を区別して再取得だけで復帰できる', async () => {
    const harness = mountHook();
    const canvas = makeMockCanvas();
    harness.current.previewCanvasRef.current = canvas as unknown as HTMLCanvasElement;

    // 1) 初回描画成功
    const fetchMock = vi.fn();
    vi.stubGlobal('fetch', fetchMock);
    fetchMock.mockResolvedValueOnce(makeSnapshotResponse(2, 2, 2));

    let res!: MapPreviewDrawResult;
    await act(async () => {
      res = await harness.current.drawPreview();
    });
    expect(res).toBe('ok');
    expect(harness.current.actualLandPct).toBe('50.0');
    expect(harness.current.previewError).toBeNull();
    expect(harness.current.previewCleared).toBe(false);
    expect(canvas.putImageData).toHaveBeenCalledTimes(1);

    // 2) 再生成確定時の clearPreview で旧キャンバスが消去・非表示化される
    act(() => {
      harness.current.clearPreview();
    });
    expect(canvas.clearRect).toHaveBeenCalledWith(0, 0, 2, 2);
    expect(canvas.width).toBe(0);
    expect(canvas.height).toBe(0);
    expect(harness.current.actualLandPct).toBe('--');
    expect(harness.current.previewCleared).toBe(true);
    expect(harness.current.previewError).toBeNull();

    // 3) プレビュー取得失敗（HTTP 500）は 'failed' を返し、エラー案内が出て旧キャンバスは非表示のまま
    fetchMock.mockResolvedValueOnce({ ok: false, status: 500 } as unknown as Response);
    await act(async () => {
      res = await harness.current.drawPreview();
    });
    expect(res).toBe('failed');
    expect(harness.current.previewError).toContain('失敗');
    expect(harness.current.previewCleared).toBe(true);

    // 4) 再生成を繰り返さず drawPreview() の再取得だけで正常復帰する
    fetchMock.mockResolvedValueOnce(makeSnapshotResponse(2, 2, 3));
    await act(async () => {
      res = await harness.current.drawPreview();
    });
    expect(res).toBe('ok');
    expect(harness.current.previewError).toBeNull();
    expect(harness.current.previewCleared).toBe(false);
    expect(harness.current.actualLandPct).toBe('75.0');
    expect(canvas.putImageData).toHaveBeenCalledTimes(2);

    harness.unmount();
  });

  it('中断・旧世代の応答やAbortエラーは取得失敗にせず aborted として扱う', async () => {
    const harness = mountHook();
    const canvas = makeMockCanvas();
    harness.current.previewCanvasRef.current = canvas as unknown as HTMLCanvasElement;

    let resolveFirst!: (v: Response) => void;
    const firstPromise = new Promise<Response>((r) => {
      resolveFirst = r;
    });
    const fetchMock = vi
      .fn()
      .mockReturnValueOnce(firstPromise)
      .mockResolvedValueOnce(makeSnapshotResponse(2, 2, 1));
    vi.stubGlobal('fetch', fetchMock);

    let firstRes!: MapPreviewDrawResult;
    let secondRes!: MapPreviewDrawResult;
    await act(async () => {
      const p1 = harness.current.drawPreview();
      const p2 = harness.current.drawPreview();
      secondRes = await p2;
      // 1回目が後から失敗レスポンスで戻ってきても旧世代なので aborted 扱い
      resolveFirst({ ok: false, status: 503 } as unknown as Response);
      firstRes = await p1;
    });

    expect(secondRes).toBe('ok');
    expect(firstRes).toBe('aborted');
    expect(harness.current.previewError).toBeNull();
    expect(harness.current.actualLandPct).toBe('25.0');

    harness.unmount();
  });
});
