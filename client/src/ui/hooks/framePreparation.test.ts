import { afterEach, expect, it, vi } from 'vitest';
import { FramePreparation } from './framePreparation';

afterEach(() => vi.unstubAllGlobals());

it('計算中の次に表示対象を優先し、中止済みの先読みは転送しない', async () => {
  const sent: number[] = [];
  let complete!: () => void;
  vi.stubGlobal('Worker', class {
    onmessage!: (event: { data: unknown }) => void;
    terminate() {}
    postMessage([raw]: [Uint8Array]) {
      sent.push(raw[0]);
      complete = () => this.onmessage({ data: { raw } });
    }
  });
  const queue = new FramePreparation();
  const controllers = Array.from({ length: 4 }, () => new AbortController());
  const jobs = controllers.map(({ signal }, i) => {
    const raw = new Uint8Array(2000000);
    raw[0] = i;
    return queue.run(signal, false, raw, 10, 10, false, false);
  });
  const done = Promise.allSettled(jobs);
  // 先読み実行中のシークは先行ジョブ完了前でも表示できる。
  const direct = await queue.run(new AbortController().signal, true, new Uint8Array(2000000),
    10, 10, false, false);
  expect(direct.gpu.length).toBe(1000000);
  expect(sent).toEqual([0]);
  controllers[2].abort();
  queue.prioritize(controllers[3].signal);
  complete();
  complete();
  complete();
  expect(sent).toEqual([0, 3, 1]);
  expect((await done)[2].status).toBe('rejected');
  queue.dispose();
});
