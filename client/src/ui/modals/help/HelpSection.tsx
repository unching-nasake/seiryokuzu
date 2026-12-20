import type { ComponentChildren } from 'preact';

export function Details({ children, label = '詳しい仕様・例外条件' }: {
  children: ComponentChildren;
  label?: string;
}) {
  return <details class="guide-details">
    <summary tabIndex={0}>{label}</summary>
    {children}
  </details>;
}

export function Flow({ steps }: { steps: string[] }) {
  return <ol class="guide-flow">{steps.map(step => <li key={step}>{step}</li>)}</ol>;
}
