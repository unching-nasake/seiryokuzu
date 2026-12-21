import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import type { AbandonPreviewSummary } from '../shared/protocol';
vi.mock('./useModalFocusTrap', () => ({ useModalFocusTrap: () => {} }));
import { AbandonConfirmModal, AbandonEditorBar } from './AbandonControls';
import { FakeDocument } from './testFakeDom';

type FakeEl = {
  tagName?: string;
  textContent?: string;
  disabled?: boolean;
  childNodes?: FakeEl[];
  listeners?: Map<string, Array<(ev: unknown) => void>>;
};

const findAll = (node: FakeEl, pred: (n: FakeEl) => boolean, out: FakeEl[] = []): FakeEl[] => {
  if (pred(node)) out.push(node);
  for (const c of node.childNodes ?? []) findAll(c, pred, out);
  return out;
};

const clickBtn = (root: Element, label: string) => {
  const btn = findAll(
    root as unknown as FakeEl,
    (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '').includes(label)
  )[0];
  expect(btn).toBeTruthy();
  const ev = { type: 'click', target: btn, preventDefault: () => {}, stopPropagation: () => {} };
  for (const cb of btn.listeners?.get('click') ?? []) cb.call(btn, ev);
  for (const cb of btn.listeners?.get('Click') ?? []) cb.call(btn, { ...ev, type: 'Click' });
  const prop = (btn as Record<string, unknown>).onclick;
  if (typeof prop === 'function') (prop as (e: unknown) => void).call(btn, ev);
  return btn;
};

describe('AbandonControls', () => {
  it('見積もり・除外内訳・維持費増減・孤立警告・409更新通知を表示して確定操作を呼び出す', ({
    onTestFinished,
  }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    onTestFinished(() => {
      render(null, root);
      vi.unstubAllGlobals();
    });

    const preview: AbandonPreviewSummary = {
      abandonable_count: 12,
      skipped_core_count: 2,
      skipped_encircled_count: 3,
      skipped_other_count: 1,
      current_upkeep: 1_500,
      after_upkeep: 2_300,
      upkeep_delta: 800,
      newly_isolated_count: 7,
      warning_isolation: true,
      preview_token: 'tok-1',
    };
    const onCancel = vi.fn();
    const onRePreview = vi.fn();
    const onConfirm = vi.fn();

    act(() =>
      render(
        h(AbandonConfirmModal, {
          preview,
          previewChangedNotice: '選択範囲の状態が変化したため見積もりを更新しました。',
          pointUnit: 'G',
          settlementIntervalTicks: 10,
          busy: false,
          onCancel,
          onRePreview,
          onConfirm,
        }),
        root
      )
    );

    const text = root.textContent ?? '';
    expect(text).toContain('12 マス');
    expect(text).toContain('除外（中核マス）');
    expect(text).toContain('2 マス');
    expect(text).toContain('完全包囲中');
    expect(text).toContain('3 マス');
    expect(text).toContain('1.5KG → 2.3KG');
    expect(text).toContain('+800G');
    expect(text).toContain('7 マス');
    expect(text).toContain('選択範囲の状態が変化したため見積もりを更新しました。');

    act(() => {
      clickBtn(root, '放棄を実行する');
      clickBtn(root, '再見積もり');
      clickBtn(root, 'キャンセル');
    });
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onRePreview).toHaveBeenCalledTimes(1);
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it('放棄可能マスが0のときは確定ボタンを無効化する', ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    onTestFinished(() => {
      render(null, root);
      vi.unstubAllGlobals();
    });

    act(() =>
      render(
        h(AbandonConfirmModal, {
          preview: {
            abandonable_count: 0,
            skipped_core_count: 1,
            skipped_encircled_count: 4,
            skipped_other_count: 0,
            current_upkeep: 100,
            after_upkeep: 100,
            upkeep_delta: 0,
            newly_isolated_count: 0,
            warning_isolation: false,
            preview_token: 'tok-0',
          },
          busy: false,
          onCancel: vi.fn(),
          onRePreview: vi.fn(),
          onConfirm: vi.fn(),
        }),
        root
      )
    );

    const confirmBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '').includes('放棄を実行する')
    )[0];
    expect(confirmBtn.disabled).toBe(true);
    expect(root.textContent ?? '').toContain('放棄できる占領地がありません');
  });

  it('モバイル幅でも AbandonEditorBar のコンパクトツールバーが描画される', ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    vi.stubGlobal('innerWidth', 390);
    vi.stubGlobal('matchMedia', (q: string) => ({
      matches: q.includes('max-width') ? true : false,
      media: q,
      addEventListener: () => {},
      removeEventListener: () => {},
    }));
    onTestFinished(() => {
      render(null, root);
      vi.unstubAllGlobals();
    });

    const onPreviewClick = vi.fn();
    act(() =>
      render(
        h(AbandonEditorBar, {
          tool: 'rect',
          spacePanning: false,
          selectedCount: 5,
          spanCount: 2,
          busy: false,
          onChangeTool: vi.fn(),
          onClear: vi.fn(),
          onBackToFaction: vi.fn(),
          onExit: vi.fn(),
          onPreviewClick,
          onZoomIn: vi.fn(),
          onZoomOut: vi.fn(),
        }),
        root
      )
    );

    expect(root.textContent ?? '').toContain('占領地放棄を選択中');
    expect(root.textContent ?? '').toContain('選択 5 マス');
    act(() => {
      clickBtn(root, '見積もり');
    });
    expect(onPreviewClick).toHaveBeenCalledTimes(1);
  });
});
