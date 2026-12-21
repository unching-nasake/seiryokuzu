import type { ComponentType } from 'preact';
import { useLayoutEffect, useRef } from 'preact/hooks';
import { createLazyComponent, createLazyModal, type LazyFallbackProps } from './modals/createLazyModal';

function ControlStatus({ mode, ariaLabel, errorMessage, onRetry, onClose }: LazyFallbackProps) {
  return (
    <div class="control-status" role="status" aria-label={ariaLabel}>
      <span>{mode === 'error' ? errorMessage : ariaLabel}</span>
      {onRetry && <button type="button" class="btn btn-sm" onClick={onRetry}>再試行</button>}
      {onClose && <button type="button" class="btn btn-sm" onClick={onClose}>戻る</button>}
    </div>
  );
}

function ToolbarFallback(props: LazyFallbackProps) {
  const guard = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    // バーの表示前に Enter などの操作が盤面に届かないようにする。Esc は既存の終了処理に任せる。
    const block = (event: KeyboardEvent) => {
      if (event.key === 'Escape' || event.key === 'Tab' || event.isComposing) return;
      if (event.target instanceof HTMLElement && event.target.closest?.('[role="dialog"]')) return;
      if (!(event.target instanceof HTMLElement && guard.current?.contains(event.target))) {
        event.preventDefault();
      }
      event.stopImmediatePropagation();
    };
    window.addEventListener('keydown', block, true);
    return () => window.removeEventListener('keydown', block, true);
  }, []);
  return <div class="toolbar-load-guard" ref={guard}><ControlStatus {...props} /></div>;
}

export function createLazyToolbar<P extends object>(
  loader: () => Promise<ComponentType<P>>,
  name: string,
  getCloseHandler: (props: P) => (() => void) | undefined
) {
  return createLazyComponent(loader, {
    loadingLabel: name + 'を読み込み中…',
    errorLabel: name + 'の読み込みエラー',
    errorMessage: name + 'を読み込めませんでした。',
    getCloseHandler,
  }, ToolbarFallback);
}

const multiSelect = () => import('./MultiSelectControls');
const cession = () => import('./CessionControls');
const abandon = () => import('./AbandonControls');

export const MultiSelectBar = createLazyToolbar(
  () => multiSelect().then(m => m.MultiSelectBar), '複数選択', p => p.onExit
);
export const BatchWarConfirmModal = createLazyModal(
  () => multiSelect().then(m => m.BatchWarConfirmModal),
  { errorMessage: '一括操作の開戦確認を読み込めませんでした。', getCloseHandler: p => p.onCancel }
);
export const CessionEditorBar = createLazyToolbar(
  () => cession().then(m => m.CessionEditorBar), '領土割譲', p => p.onExit
);
export const CessionPreviewBar = createLazyToolbar(
  () => cession().then(m => m.CessionPreviewBar), '割譲プレビュー', p => p.onClose
);
export const CeasefirePreviewBar = createLazyToolbar(
  () => import('./CeasefirePreviewBar').then(m => m.CeasefirePreviewBar), '停戦条件プレビュー', p => p.onClose
);
export const CessionConfirmModal = createLazyModal(
  () => cession().then(m => m.CessionConfirmModal),
  { errorMessage: '領土割譲の確認を読み込めませんでした。', getCloseHandler: p => p.busy ? undefined : p.onCancel }
);
export const AbandonEditorBar = createLazyToolbar(
  () => abandon().then(m => m.AbandonEditorBar), '占領地放棄', p => p.onExit
);
export const AbandonConfirmModal = createLazyModal(
  () => abandon().then(m => m.AbandonConfirmModal),
  { errorMessage: '占領地放棄の確認を読み込めませんでした。', getCloseHandler: p => p.busy ? undefined : p.onCancel }
);
export const AutoPaintEditorBar = createLazyToolbar(
  () => import('./AutoPaintEditorBar').then(m => m.AutoPaintEditorBar), '自動塗り範囲選択', p => p.onBackToModal
);
export const TimelapseBar = createLazyToolbar(
  () => import('./TimelapseBar').then(m => m.TimelapseBar), 'タイムラプス', p => p.onClose
);

// ランキングの取得中も再生バーは操作できるようにする。
export const TimelapseLeaderboard = createLazyComponent(
  () => import('./TimelapseLeaderboard').then(m => m.TimelapseLeaderboard),
  {
    loadingLabel: '勢力ランキングを読み込み中…',
    errorLabel: '勢力ランキングの読み込みエラー',
    errorMessage: '勢力ランキングを読み込めませんでした。',
    getCloseHandler: p => p.onClose,
  },
  props => <aside class="timelapse-leaderboard"><ControlStatus {...props} /></aside>
);

export const TimelapseEventFeed = createLazyComponent(
  () => import('./TimelapseEventFeed').then(m => m.TimelapseEventFeed),
  {
    loadingLabel: 'イベントログを読み込み中…',
    errorLabel: 'イベントログの読み込みエラー',
    errorMessage: 'イベントログを読み込めませんでした。',
    getCloseHandler: p => p.onClose,
  },
  props => <aside class="timelapse-event-feed"><ControlStatus {...props} /></aside>
);
