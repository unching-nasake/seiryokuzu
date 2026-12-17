import type { ComponentChildren } from 'preact';

export function HelpComparison({ children }: { children: ComponentChildren }) {
  return <div class="guide-pair">{children}</div>;
}
