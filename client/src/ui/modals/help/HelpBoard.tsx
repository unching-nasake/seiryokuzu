const tiles: Record<string, [string, string]> = {
  '.': ['#d7c4a0', ''], '~': ['#18456b', '≈'], C: ['#2488ac', '★'],
  A: ['#45b7ca', '●'], E: ['#f08a7b', '×'], P: ['#56cdb6', '港'],
  S: ['#78f2ba', '✓'], Y: ['#ffce56', '◆'], F: ['#c9a4ff', '旧'],
  '+': ['#a5f3d4', '+'], B: ['#da91bd', '■'],
};

interface BoardProps {
  rows: string[];
  label: string;
  pointer?: [number, number];
  touch?: boolean;
  arrow?: [number, number, number, number];
}

export function HelpBoard({ rows, label, pointer, touch, arrow }: BoardProps) {
  const width = rows[0].length * 32;
  const height = rows.length * 32;
  return <svg class="guide-board" role="img" aria-label={label}
    viewBox={`0 0 ${width} ${height}`} style={{ maxWidth: width * 1.4 }}>
    {rows.map((row, y) => [...row].map((ch, x) => {
      const [color, symbol] = tiles[ch] ?? ['#45b7ca', ch];
      return <g key={y + '-' + x} transform={`translate(${x * 32} ${y * 32})`}>
        <rect x="1" y="1" width="30" height="30" rx="4" fill={color} />
        <text x="16" y="22" text-anchor="middle" font-size="17" font-weight="700"
          fill={ch === 'C' ? '#ffe38a' : ch === '~' ? '#99dcff' : '#0a2438'}>{symbol}</text>
      </g>;
    }))}
    {arrow && <g transform={`translate(${arrow[0]*32+16} ${arrow[1]*32+16}) rotate(${Math.atan2(arrow[3]-arrow[1],arrow[2]-arrow[0])*180/Math.PI})`}>
      <path d={`M0 0 H${Math.hypot(arrow[2]-arrow[0], arrow[3]-arrow[1])*32} l-7 -6 m7 6 l-7 6`}
        fill="none" stroke="#fff" stroke-width="3" />
    </g>}
    {pointer && <g class="guide-pointer" style={{ transform: `translate(${pointer[0]*32+16}px,${pointer[1]*32+16}px)` }}>
      {touch ? <circle r="12" stroke="white" stroke-width="3" fill="#15234066" />
        : <path d="M0 -6 L2 14 L7 9 L11 16 L15 13 L10 6 L16 5 Z" fill="white" stroke="#0f172a" stroke-width="1.5" />}
    </g>}
  </svg>;
}

export function BoardExample(props: BoardProps) {
  return <figure><HelpBoard {...props} /><figcaption>{props.label}</figcaption></figure>;
}
