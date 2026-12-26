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

export interface SnapshotLabelJob {
  frameId: number;
  deferApply: boolean;
  start?: () => void;
  raw?: Uint8Array;
  timer?: ReturnType<typeof setTimeout>;
}

export function clearSnapshotLabels(jobs: Map<number, SnapshotLabelJob>) {
  for (const job of jobs.values()) clearTimeout(job.timer);
  jobs.clear();
}

export function enqueueSnapshotLabels(
  jobs: Map<number, SnapshotLabelJob>, gen: number, job: SnapshotLabelJob
) {
  for (const [id, old] of jobs) if (old.start) jobs.delete(id);
  const busy = jobs.size > 0;
  jobs.set(gen, job);
  if (!busy) {
    const start = job.start;
    job.start = undefined;
    start?.();
  }
}

export function finishSnapshotLabels(
  jobs: Map<number, SnapshotLabelJob>, gen: number, latest: number
) {
  const completed = jobs.get(gen);
  if (!completed) return;
  clearTimeout(completed.timer);
  jobs.delete(gen);
  for (const [id, job] of jobs) {
    if (!job.start) continue;
    const start = job.start;
    if (id !== latest) jobs.delete(id);
    else {
      job.start = undefined;
      start();
    }
    break;
  }
}

// 通常の計算終了を待てる一方、Worker が応答しなくても後続の要求を止めない。
export const LABEL_WORKER_TIMEOUT_MS = 10_000;

export function createLabelQueue(create: () => Worker) {
  let worker: Worker | undefined;
  let active: (() => void) | undefined;
  let latest: { id: number; result: Promise<FactionClusterAnchor[] | null> } | undefined;
  let pending: (() => void) | undefined;
  let cancel: (() => void) | undefined;
  function finish() {
    active?.();
    const start = pending;
    pending = undefined;
    if (!start) cancel = undefined;
    start?.();
  }
  return {
    cancel() { latest = undefined; cancel?.(); },
    dispose() {
      latest = undefined;
      cancel?.();
      active?.();
      worker?.terminate();
      worker = undefined;
    },
    run(raw: Uint8Array, width: number, height: number, id?: number, prepared?: Uint16Array<ArrayBuffer>) {
      if (id !== undefined && latest?.id === id) return latest.result;
      cancel?.();
      const result = new Promise<FactionClusterAnchor[] | null>((resolve, reject) => {
        const start = () => {
          let timer: ReturnType<typeof setTimeout> | undefined;
          const detach = () => {
            clearTimeout(timer);
            if (worker) worker.onmessage = worker.onerror = worker.onmessageerror = null;
            active = undefined;
          };
          active = detach;
          const fail = (err: unknown) => {
            if (active !== detach) return;
            detach();
            worker?.terminate();
            worker = undefined;
            reject(err);
            finish();
          };
          try {
            const current = worker ??= create();
            current.onmessage = ({ data }) => {
              if (active !== detach) return;
              resolve(data);
              finish();
            };
            current.onerror = fail;
            current.onmessageerror = fail;
            timer = setTimeout(() => fail(new Error('ラベル計算がタイムアウトしました')), LABEL_WORKER_TIMEOUT_MS);
            // 復元用の生盤面は保持し、実行が確定したフレームの ID だけを移譲する。
            const owners = prepared ?? labelOwners(raw);
            current.postMessage({ owners, width, height }, [owners.buffer]);
          } catch (error) { fail(error); }
        };
        cancel = () => {
          if (pending === start) pending = undefined;
          cancel = undefined;
          resolve(null);
        };
        if (active) pending = start;
        else start();
      });
      latest = id === undefined ? undefined : { id, result };
      const clear = () => { if (latest?.result === result) latest = undefined; };
      result.then(clear, clear);
      return result;
    },
  };
}

export function restoreFrame(
  renderer: Pick<BoardGLRenderer, 'uploadFullBoard' | 'updateFactionMetadata' | 'requestRender'>,
  frame: { gpu: Uint8Array; boardWidth: number; boardHeight: number } | null,
  factions: Parameters<BoardGLRenderer['updateFactionMetadata']>[0],
  dirty: { current: boolean },
  alliances: Parameters<BoardGLRenderer['updateFactionMetadata']>[3] = [],
  protectorates: Parameters<BoardGLRenderer['updateFactionMetadata']>[5] = [],
  factionNamesById?: Parameters<BoardGLRenderer['updateFactionMetadata']>[6]
) {
  if (frame) renderer.uploadFullBoard(frame.gpu, frame.boardWidth, undefined, frame.boardHeight);
  renderer.updateFactionMetadata(factions, 0, new Set(), alliances, undefined, protectorates, factionNamesById);
  dirty.current = true;
  renderer.requestRender();
}

/** 表示対象のフレームに描く名前または線があるときだけ所有者配列を集計する。 */
export function needsFrameAnchors(names: boolean, warLines: boolean, mode: number,
  diplomacy?: { wars?: readonly unknown[]; protectorates?: readonly unknown[] } | null) {
  return names || (warLines && !!diplomacy?.wars?.length) ||
    (mode === 6 && !!diplomacy?.protectorates?.length);
}
