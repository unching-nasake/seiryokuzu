export function Gauge({ label, value, max }: { label: string; value: number; max: number }) {
  return <div class="guide-gauge">
    {label}
    <svg viewBox="0 0 300 10" aria-hidden="true">
      <rect width="300" height="10" rx="5" fill="#283b54" />
      <rect width={300 * Math.min(1, value / Math.max(1, max))} height="10" rx="5" fill="#50daba" />
    </svg>
  </div>;
}
