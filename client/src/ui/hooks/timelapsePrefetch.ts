import type { FactionClusterAnchor, TimelapseFrameMeta, TimelapseSeason } from '../../shared/protocol';
import { CELL_BYTES } from '../../shared/protocol';
import LabelWorker from '../../timelapse-standalone/labels.worker?worker';
import { createLabelQueue } from '../../timelapse-standalone/playback';
import type { TimelapseCacheEntry } from './useTimelapseController';

export class TransientFrameError extends Error {}

type Load = (meta: TimelapseFrameMeta, season: TimelapseSeason, signal: AbortSignal) => Promise<TimelapseCacheEntry>;
type Job = {
  controller: AbortController;
  result: Promise<TimelapseCacheEntry>;
  entry?: TimelapseCacheEntry;
  labels?: Promise<FactionClusterAnchor[] | null>;
  retryOnDisplay?: boolean;
};

// 表示用LRUとは別に、生盤面とGPU用データを合わせて原則24MiBまで保持する。
const MAX_BYTES = 24 * 1024 * 1024;

export class TimelapsePrefetch {
  private jobs = new Map<TimelapseFrameMeta, Job>();
  private targets: TimelapseFrameMeta[] = [];
  private season?: TimelapseSeason;
  private active = 0;
  private labels = createLabelQueue(() => new LabelWorker());
  private computing?: Job;

  constructor(private load: Load, private needsLabels: (id: number) => boolean) {}

  reset() {
    this.targets = [];
    for (const job of this.jobs.values()) job.controller.abort();
    this.jobs.clear();
    this.labels.dispose();
    this.computing = undefined;
    this.season = undefined;
  }

  take(meta: TimelapseFrameMeta, season: TimelapseSeason) {
    if (season !== this.season) return;
    const job = this.jobs.get(meta);
    this.jobs.delete(meta);
    this.targets = this.targets.filter(frame => frame !== meta);
    if (job && this.computing === job) {
      job.controller.signal.addEventListener('abort', () => this.cancelLabels(job), { once: true });
    }
    // 先読み中に確定した一時障害だけを通常取得へ戻す。進行中の要求はそのまま引き継ぐ。
    return job?.retryOnDisplay ? undefined : job;
  }

  cancelLabels(job: Job) {
    if (this.computing !== job) return;
    this.labels.dispose();
    this.computing = undefined;
    if (!job.controller.signal.aborted) this.prepareLabels();
  }

  update(frames: readonly TimelapseFrameMeta[], index: number, speed: number,
         season: TimelapseSeason, cache: ReadonlyMap<number, TimelapseCacheEntry>) {
    if (this.season !== season) this.reset();
    this.season = season;
    const targets: TimelapseFrameMeta[] = [];
    let bytes = 0;
    for (let step = 1; step <= Math.min(speed, 8); step++) {
      const meta = frames[index + step];
      if (!meta) break;
      if (cache.has(meta.id)) continue;
      bytes += meta.board_width * meta.board_height * (CELL_BYTES + 4 + (this.needsLabels(meta.id) ? 2 : 0));
      if (targets.length && bytes > MAX_BYTES) break;
      targets.push(meta);
    }
    this.targets = targets;
    for (const [meta, job] of this.jobs) {
      if (targets.includes(meta)) continue;
      job.controller.abort();
      if (this.computing === job) {
        this.labels.dispose();
        this.computing = undefined;
      }
      this.jobs.delete(meta);
    }
    // 末尾の表示要求が引き取った計算は、次の先読み対象がなくても完了させる。
    if (!targets.length && !this.computing) {
      this.reset();
      return;
    }
    this.pump();
  }

  private pump() {
    const season = this.season;
    if (!season) return;
    for (const meta of this.targets) {
      if (this.active >= 2) break;
      if (this.jobs.has(meta)) continue;
      const controller = new AbortController();
      const result = this.load(meta, season, controller.signal);
      const job: Job = { controller, result };
      this.jobs.set(meta, job);
      this.active++;
      // 失敗も対象範囲に残し、pump自身では再送しない。
      void result.then(entry => { job.entry = entry; }, error => {
        job.retryOnDisplay = error instanceof TransientFrameError ||
          (error instanceof DOMException && error.name === 'TimeoutError');
      }).then(() => {
        this.active--;
        this.pump();
      });
    }
    this.prepareLabels();
  }

  private prepareLabels() {
    if (this.computing || typeof Worker === 'undefined') return;
    for (const meta of this.targets) {
      const job = this.jobs.get(meta);
      const entry = job?.entry;
      if (!job || !entry?.raw || job.labels || !this.needsLabels(meta.id)) continue;
      this.computing = job;
      // take後の結果反映は、表示側で世代を確認してから行う。
      job.labels = this.labels.run(entry.raw, entry.boardWidth, entry.boardHeight, undefined, entry.owners).catch(() => null);
      entry.owners = undefined;
      void job.labels.then(labels => {
        if (labels && this.jobs.get(meta) === job) entry.labels = labels;
        if (this.computing !== job) return;
        this.computing = undefined;
        this.prepareLabels();
      });
      break;
    }
  }
}
