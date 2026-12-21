import { describe, expect, it, vi } from 'vitest';
import { executeSingleCellAction, resolveWireAction, type ExecuteSingleCellActionDeps } from './canvasInteraction/singleCellAction';
import { useGameSessionActions, type UseGameSessionActionsParams } from './useGameSessionActions';
import { useWebPushController, type UseWebPushControllerParams } from './notification/useWebPushController';

vi.mock('preact/hooks', () => ({
  useCallback: (fn: unknown) => fn,
  useRef: (current: unknown) => ({ current }),
  useEffect: () => {},
}));
vi.mock('../../shared/notifications', async (importOriginal) => ({
  ...await importOriginal<typeof import('../../shared/notifications')>(),
  isWebPushSupported: () => true,
}));

describe('単発操作とセッション切替', () => {
  it('色番号0と指定なしを区別し、権限がないときは通常塗りにする', () => {
    expect(resolveWireAction(0, true, 4, 0)).toEqual({ wireMode: 2, wireColorId: 0 });
    expect(resolveWireAction(0, true, 4, null)).toEqual({ wireMode: 0, wireColorId: 0 });
    expect(resolveWireAction(0, false, 4, 8)).toEqual({ wireMode: 0, wireColorId: 0 });
  });

  it('凍結中は所属済みプレイヤーの塗りを止める', () => {
    const addToast = vi.fn();
    executeSingleCellAction({
      stateRef: { current: { user: { faction_id: 1 }, season: { phase: 'frozen' } } },
      addToast,
    } as unknown as ExecuteSingleCellActionDeps, 2, 3, null);
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('凍結'), 'error');
  });

  it('モーダル遷移前に範囲編集と割譲プレビューを閉じる', () => {
    const calls: string[] = [];
    const { openModalSafely } = useGameSessionActions({
      autoPaintEditActiveRef: { current: true },
      cessionEditActiveRef: { current: false },
      cessionPreviewRef: { current: {} },
      exitAutoPaintEditMode: () => calls.push('paint'),
      resetCessionState: (opts?: { notifyCeasefireCancel?: boolean }) =>
        calls.push(opts?.notifyCeasefireCancel ? 'cession:notify' : 'cession'),
      setModal: (modal: string) => calls.push(modal),
    } as unknown as UseGameSessionActionsParams);
    openModalSafely('ranking');
    expect(calls).toEqual(['paint', 'cession:notify', 'ranking']);
  });

  it('割譲選択中にヘルプを開くと停戦条件の選択中解除を通知する', () => {
    const calls: string[] = [];
    const { openModalSafely } = useGameSessionActions({
      autoPaintEditActiveRef: { current: false },
      cessionEditActiveRef: { current: true },
      cessionPreviewRef: { current: null },
      exitAutoPaintEditMode: () => calls.push('paint'),
      resetCessionState: (opts?: { notifyCeasefireCancel?: boolean }) =>
        calls.push(opts?.notifyCeasefireCancel ? 'cession:notify' : 'cession'),
      setModal: (modal: string) => calls.push(modal),
    } as unknown as UseGameSessionActionsParams);
    openModalSafely('help');
    expect(calls).toEqual(['cession:notify', 'help']);
  });

  it('ログアウト後は前ユーザーの購読済み状態を引き継がない', async () => {
    const { syncWebPushSubscription } = useWebPushController({
      stateRef: { current: { user: null } },
      webPushSubscribedRef: { current: true },
      webPushSyncedUserIdRef: { current: 12 },
      syncWebPushSubscriptionRef: { current: vi.fn() },
    } as unknown as UseWebPushControllerParams);
    expect(await syncWebPushSubscription(true, true)).toBe(false);
  });
});
