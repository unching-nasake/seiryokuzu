import { readFileSync } from 'node:fs'
const rows = JSON.parse(readFileSync(process.argv[2], 'utf8'))
function summarize(first, values) {
  values.sort((a,b) => a-b)
  const n = values.length
  const median = (values[Math.floor((n-1)/2)] + values[Math.floor(n/2)]) / 2
  const p95 = values[Math.ceil(.95*n)-1]
  return { first:+first.toFixed(3), median:+median.toFixed(3), p95:+p95.toFixed(3) }
}
for (const name of new Set(rows.map(r => r.name))) {
  const group = rows.filter(r => r.name === name)
  const warm = group.filter(r => r.i > 0)
  if (!warm.length) throw Error('温間サンプルが必要です')
  console.log(name, warm.length)
  const report = {}
  for (const key of Object.keys(group[0])) {
    if (typeof group[0][key] !== 'number' || key === 'i') continue
    const values = warm.map(r => r[key])
    report[key] = summarize(group[0][key], values)
  }
  // 各標本から距離場の実測時間だけを除き、再度並べて比較する。
  if ('field' in group[0]) {
    const ideal = warm.map(r => r.total-r.field)
    report.withoutField = summarize(group[0].total-group[0].field, ideal)
  }
  console.table(report)
}
