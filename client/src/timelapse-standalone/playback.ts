import type { BoardGLRenderer } from '../renderer/glRenderer';
import { CELL_BYTES, type FactionClusterAnchor } from '../shared/protocol';
import { LAYER_HEATMAP_VALUE_MIN_ZOOM } from '../shared/layerHeatmap';

export function needsLayerData(mode: number, zoom: number, frame: number, loaded?: number) {
  return mode === 2 && zoom >= LAYER_HEATMAP_VALUE_MIN_ZOOM && frame !== loaded;
}

export function labelOwners(raw: Uint8Array) {
  const owners = new Uint16Array(raw.length / CELL_BYTES);
  for (let i = 0, off = 0; i < owners.length; i++, off += CELL_BYTES) {
    if (raw[off] & 1) owners[i] = raw[off + 4] | (raw[off + 5] << 8);
  }
  return owners;
}

export function createLabelQueue(create: () => Worker) {
  let worker: Worker | undefined;
  let busy = false;
  let pending: (() => void) | undefined;
  let cancel: (() => void) | undefined;
  function finish() {
    busy = false;
    const start = pending;
    pending = undefined;
    if (!start) cancel = undefined;
    start?.();
  }
  return {
    cancel() { cancel?.(); },
    dispose() {
      cancel?.();
      worker?.terminate();
      worker = undefined;
      busy = false;
    },
    run(raw: Uint8Array, width: number, height: number) {
      cancel?.();
      return new Promise<FactionClusterAnchor[] | null>((resolve, reject) => {
        const start = () => {
          busy = true;
          const fail = (err: unknown) => {
            worker?.terminate();
            worker = undefined;
            reject(err);
            finish();
          };
          try {
            const current = worker ??= create();
            current.onmessage = ({ data }) => {
              current.onmessage = current.onerror = null;
              resolve(data);
              finish();
            };
            current.onerror = fail;
            // 復元用の生盤面は保持し、実行が確定したフレームの ID だけを移譲する。
            const owners = labelOwners(raw);
            current.postMessage({ owners, width, height }, [owners.buffer]);
          } catch (error) { fail(error); }
        };
        cancel = () => {
          if (pending === start) pending = undefined;
          cancel = undefined;
          resolve(null);
        };
        if (busy) pending = start;
        else start();
      });
    },
  };
}

export function restoreFrame(
  renderer: Pick<BoardGLRenderer, 'uploadFullBoard' | 'updateFactionMetadata' | 'requestRender'>,
  frame: { gpu: Uint8Array; boardWidth: number; boardHeight: number } | null,
  factions: Parameters<BoardGLRenderer['updateFactionMetadata']>[0],
  dirty: { current: boolean }
) {
  if (frame) renderer.uploadFullBoard(frame.gpu, frame.boardWidth, undefined, frame.boardHeight);
  renderer.updateFactionMetadata(factions, 0, new Set());
  dirty.current = true;
  renderer.requestRender();
}
