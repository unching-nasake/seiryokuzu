import { gzipSync } from 'node:zlib';

export function bundleStats(output) {
  const chunks = new Map(output.filter(item => item.type === 'chunk').map(c => [c.fileName, c]));
  const initial = new Set();
  function visit(chunk) {
    if (!chunk || initial.has(chunk.fileName)) return;
    initial.add(chunk.fileName);
    for (const name of chunk.imports) visit(chunks.get(name));
  }
  for (const chunk of chunks.values()) if (chunk.isEntry) visit(chunk);

  const rows = [];
  for (const item of output) {
    // Vite は別ビルドした Worker をアセットとして出力する。
    const worker = item.type === 'asset' && /\.worker(?:-[^/]+)?\.js$/.test(item.fileName);
    if (!worker && item.type !== 'chunk') continue;
    const code = worker ? item.source : item.code;
    const kind = worker ? 'Worker' : initial.has(item.fileName) ? '初期' : '遅延';
    rows.push({ name: item.fileName, kind, bytes: Buffer.byteLength(code), gzip: gzipSync(code).length });
  }
  const totals = ['初期', '遅延', 'Worker'].map(kind => {
    const group = rows.filter(row => row.kind === kind);
    return {
      kind, count: group.length,
      bytes: group.reduce((sum, row) => sum + row.bytes, 0),
      gzip: group.reduce((sum, row) => sum + row.gzip, 0),
    };
  });
  return { rows, totals };
}
