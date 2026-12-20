import { createContext } from 'preact';
import { useContext, useLayoutEffect, useRef } from 'preact/hooks';
import type { AdminNotice, SaveTarget } from './adminRuleActions';

export const SaveNoticeContext = createContext<AdminNotice | null>(null);

export function useFieldError() {
  const notice = useContext(SaveNoticeContext);
  return (...keys: string[]) => keys.some(key => notice?.fields?.includes(key))
    ? { 'aria-invalid': true, 'aria-describedby': 'admin-save-error' } as const
    : {};
}

export function SaveNotice({ target }: { target: SaveTarget }) {
  const notice = useContext(SaveNoticeContext);
  const current = notice?.target === target ? notice : null;
  const region = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (current) region.current?.scrollIntoView({ block: 'nearest' });
  }, [current]);

  return (
    <div ref={region} role="status" aria-atomic="true">
      {current && (
        <div class={`admin-alert admin-alert-${current.kind}`} style={{ marginTop: '8px', overflowWrap: 'anywhere' }}>
          <span id={current.fields ? 'admin-save-error' : undefined}>{current.text}</span>
          {current.fields && (
            <button type="button" class="btn btn-sm" onClick={() => {
              document.querySelector<HTMLElement>('[aria-describedby="admin-save-error"]')?.focus();
            }}>
              入力欄へ移動
            </button>
          )}
        </div>
      )}
    </div>
  );
}
