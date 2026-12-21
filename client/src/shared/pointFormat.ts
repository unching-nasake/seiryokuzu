/** 勢力ポイントを K / M 単位（小数第1位切り捨て・末尾 .0 省略）で表記する */
export function formatPointsShort(value: number): string {
  if (!Number.isFinite(value)) return '0';
  const truncated = Math.trunc(value);
  const sign = truncated < 0 ? '-' : '';
  const abs = Math.abs(truncated);
  if (abs >= 1_000_000) {
    const tenths = Math.floor(abs / 100_000);
    const whole = Math.floor(tenths / 10);
    const frac = tenths % 10;
    return frac === 0 ? `${sign}${whole}M` : `${sign}${whole}.${frac}M`;
  }
  if (abs >= 1_000) {
    const tenths = Math.floor(abs / 100);
    const whole = Math.floor(tenths / 10);
    const frac = tenths % 10;
    return frac === 0 ? `${sign}${whole}K` : `${sign}${whole}.${frac}K`;
  }
  return `${sign}${abs}`;
}

/** 符号付きの勢力ポイント短縮表記（+1K / -200 / 0） */
export function formatPointsSigned(value: number): string {
  if (!Number.isFinite(value)) return '0';
  const truncated = Math.trunc(value);
  if (truncated > 0) return `+${formatPointsShort(truncated)}`;
  return formatPointsShort(truncated);
}
