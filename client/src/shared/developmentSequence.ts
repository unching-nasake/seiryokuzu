// 開発度 SAB の末尾に専用のシーケンスを置く。奇数は書込中、偶数は確定済み。
export function developmentSequence(cells: Uint8Array) {
  const offset = Math.ceil(cells.length / 4) * 4;
  return typeof SharedArrayBuffer !== 'undefined' && cells.buffer instanceof SharedArrayBuffer &&
    cells.byteOffset === 0 && cells.buffer.byteLength === offset + 4
    ? new Int32Array(cells.buffer, offset, 1) : null;
}

const notified = new WeakMap<Uint8Array, number>();
export function noteDevelopmentSequence(cells: Uint8Array, sequence: number) {
  notified.set(cells, sequence);
}

// Worker が次の差分を書き終えても、対応する全矩形の通知が届くまでは部分転送しない。
export function canReadDevelopmentRects(cells: Uint8Array, sequence: number) {
  return (notified.get(cells) ?? 0) === sequence;
}
