import { it, expect } from 'vitest';
import { gzipSync } from 'node:zlib';
import { bundleStats } from './bundleStats.mjs';

it('静的依存だけを再帰集計し、共有・循環・動的依存・Workerを区別する', () => {
  const chunk = (fileName, imports = []) => ({ type: 'chunk', fileName, code: 'あ', imports });
  const { rows, totals } = bundleStats([
    { ...chunk('main', ['a', 'b']), isEntry: true, dynamicImports: ['lazy'] },
    chunk('a', ['shared']), chunk('b', ['shared']), chunk('shared', ['a']),
    chunk('lazy', ['shared', 'sub']), chunk('sub'),
    { type: 'asset', fileName: 'assets/logic.worker-xx.js', source: Buffer.from('abc') },
    { type: 'asset', fileName: 'assets/app.css', source: '' },
  ]);
  expect(rows).toHaveLength(7);
  expect(totals).toEqual([
    { kind: '初期', count: 4, bytes: 12, gzip: 4 * gzipSync('あ').length },
    { kind: '遅延', count: 2, bytes: 6, gzip: 2 * gzipSync('あ').length },
    { kind: 'Worker', count: 1, bytes: 3, gzip: gzipSync('abc').length },
  ]);
});
