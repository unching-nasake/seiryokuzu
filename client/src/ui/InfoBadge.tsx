import type { ComponentChildren } from 'preact';
import { createPortal } from 'preact/compat';
import { useId, useLayoutEffect, useRef, useState } from 'preact/hooks';

interface InfoBadgeProps {
  class: string;
  title: string;
  children: ComponentChildren;
}

export function InfoBadge({ class: classes, title, children }: InfoBadgeProps) {
  const id = useId();
  const button = useRef<HTMLButtonElement>(null);
  const tip = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);

  useLayoutEffect(() => {
    if (!open) return;
    const anchor = button.current!;
    const box = tip.current!;
    const rect = anchor.getBoundingClientRect();
    const gap = 8;
    const left = rect.left + (rect.width - box.offsetWidth) / 2;
    box.style.left = `${Math.max(gap, Math.min(left, innerWidth - box.offsetWidth - gap))}px`;
    const above = rect.top - box.offsetHeight - gap;
    box.style.top = `${above >= gap ? above : Math.min(rect.bottom + gap, innerHeight - box.offsetHeight - gap)}px`;

    const close = () => setOpen(false);
    const outside = (event: PointerEvent) => {
      if (!anchor.contains(event.target as Node)) close();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      // マス選択の解除より先に説明だけを閉じる
      event.stopPropagation();
      close();
    };
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('keydown', escape, true);
    window.addEventListener('scroll', close, true);
    window.addEventListener('resize', close);
    return () => {
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('keydown', escape, true);
      window.removeEventListener('scroll', close, true);
      window.removeEventListener('resize', close);
    };
  }, [open, title]);

  return (
    <>
      <button
        ref={button}
        type="button"
        class={`info-badge ${classes}`}
        aria-describedby={open ? id : undefined}
        onPointerEnter={e => e.pointerType === 'mouse' && setOpen(true)}
        onPointerLeave={e => e.pointerType === 'mouse' && setOpen(false)}
        onFocus={e => e.currentTarget.matches(':focus-visible') && setOpen(true)}
        onBlur={() => setOpen(false)}
        onClick={() => setOpen(!open)}
      >
        {children}
      </button>
      {open && createPortal(
        <div ref={tip} id={id} role="tooltip" class="badge-tooltip">{title}</div>,
        document.body
      )}
    </>
  );
}
