import FrameWorker from '../../workers/prepareFrame.worker?worker';
import { prepareFrame } from '../../shared/timelapse/prepare';

type Frame = ReturnType<typeof prepareFrame> & { raw: Uint8Array };
type Job = {
  signal: AbortSignal;
  args: Parameters<typeof prepareFrame>;
  resolve: (frame: Frame) => void;
  reject: (err: unknown) => void;
};

/** 通信の並列数とは独立に1枚ずつ転送。表示に昇格した要求を待ち行列の先頭へ移す。 */
export class FramePreparation {
  private worker?: Worker;
  private active?: Job;
  private queue: Job[] = [];
  private timer?: ReturnType<typeof setTimeout>;
  private failed = false;
  private promoted = new WeakSet<AbortSignal>();

  prioritize(signal: AbortSignal) {
    this.promoted.add(signal);
    const i = this.queue.findIndex(job => job.signal === signal);
    if (i > 0) this.queue.unshift(...this.queue.splice(i, 1));
  }

  run(signal: AbortSignal, foreground: boolean, ...args: Parameters<typeof prepareFrame>): Promise<Frame> {
    signal.throwIfAborted();
    // シーク・初回表示は Worker の起動や先行ジョブを待たない。
    if (foreground || this.promoted.has(signal) || args[0].length < 250000 * 8 ||
        typeof Worker === 'undefined' || this.failed) {
      return Promise.resolve({ raw: args[0], ...prepareFrame(...args) });
    }
    return new Promise((resolve, reject) => {
      const job = { args, signal, resolve, reject };
      this.queue.push(job);
      this.pump();
    });
  }

  private pump() {
    if (this.active) return;
    const job = this.queue.shift();
    if (!job) return;
    if (job.signal.aborted) {
      job.reject(job.signal.reason);
      this.pump();
      return;
    }
    this.active = job;
    const fail = () => {
      if (this.active !== job) return;
      this.failed = true;
      this.dispose(new Error('フレーム変換を同期処理に切り替えます'));
    };
    try {
      const worker = this.worker ??= new FrameWorker();
      worker.onmessage = ({ data }: MessageEvent<Frame>) => {
        if (this.active !== job) return;
        clearTimeout(this.timer);
        this.active = undefined;
        if (job.signal.aborted) job.reject(job.signal.reason);
        else job.resolve(data);
        this.pump();
      };
      worker.onerror = worker.onmessageerror = fail;
      this.timer = setTimeout(fail, 10000);
      worker.postMessage(job.args, [job.args[0].buffer]);
    } catch { fail(); }
  }

  dispose(error: Error = new DOMException('再生終了', 'AbortError')) {
    clearTimeout(this.timer);
    this.worker?.terminate();
    this.worker = undefined;
    this.active?.reject(error);
    this.active = undefined;
    for (const job of this.queue) job.reject(error);
    this.queue = [];
  }
}
