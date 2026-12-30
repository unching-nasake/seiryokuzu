import { readFileSync } from 'node:fs'
const rows = JSON.parse(readFileSync(process.argv[2], 'utf8'))
function summarize(first, values) {
  values.sort((a,b) => a-b)
  const n = values.length
  const median = (values[Math.floor((n-1)/2)] + values[Math.floor(n/2)]) / 2
  const p95 = values[Math.ceil(.95*n)-1]
  return { first:first == null ? null : +first.toFixed(3), median:n ? +median.toFixed(3) : null, p95:n ? +p95.toFixed(3) : null }
}
for (const name of new Set(rows.map(r => r.name))) {
  const group = rows.filter(r => r.name === name)
  const warm = group.filter(r => r.i > 0)
  const first = group.find(r => r.i === 0)
  console.log(name, { warm:warm.length, actual:group[0].actual, reason:group[0].reason,
    fallbacks:group.reduce((n,r) => n + (r.fallbacks ?? 0), 0) })
  const report = {}
  for (const key of Object.keys(group[0])) {
    if (typeof group[0][key] !== 'number' || key === 'i') continue
    const values = warm.map(r => r[key])
    report[key] = summarize(first?.[key], values)
  }
  // 各標本から距離場の実測時間だけを除き、再度並べて比較する。
  if ('field' in group[0]) {
    const ideal = warm.map(r => r.total-r.field)
    report.withoutField = summarize(first && first.total-first.field, ideal)
  }
  console.table(report)
}
