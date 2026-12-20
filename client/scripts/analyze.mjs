import { build } from 'vite';
import { bundleStats } from './bundleStats.mjs';

const { output } = await build({ logLevel: 'error', build: { write: false } });
const { rows, totals } = bundleStats(output);
console.log('JS容量（バイト、gzipはファイルごとに圧縮）');
console.table(rows.sort((a, b) => b.bytes - a.bytes));
console.table(totals);
const large = rows.filter(row => row.bytes > 500_000);
console.log('500 kB超過（UTF-8）:', large.length ? large.map(row => row.name).join(', ') : 'なし');

for (const chunk of output) {
  if (chunk.type !== 'chunk' || !chunk.isEntry) continue;
  console.log(chunk.fileName, '主要モジュール（Rollupのminify前の文字数・上位20件）');
  console.table(Object.entries(chunk.modules)
    .map(([id, module]) => ({ id: id.replace(process.cwd().replaceAll('\\', '/') + '/', ''), length: module.renderedLength }))
    .sort((a, b) => b.length - a.length).slice(0, 20));
}
