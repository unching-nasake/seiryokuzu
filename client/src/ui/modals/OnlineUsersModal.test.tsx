import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import { FakeDocument } from '../testFakeDom';
import { OnlineUsersModal } from './OnlineUsersModal';

vi.mock('../useModalFocusTrap', () => ({ useModalFocusTrap: () => {} }));

describe('OnlineUsersModal', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it('盤面再生成後に旧一覧が到着しても新勢力や人数に混ぜない', async () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.body as unknown as Element;
    let release!: (rows: Awaited<ReturnType<typeof api.getOnlineUsers>>) => void;
    const get = vi.spyOn(api, 'getOnlineUsers')
      .mockImplementationOnce(() => new Promise(resolve => { release = resolve; }))
      .mockRejectedValueOnce(new Error('503'));
    const sync = vi.fn();
    const draw = (map: number) => act(async () => {
      render(h(OnlineUsersModal, {
        boardKey: JSON.stringify([1, map]), liveCount: null, onSyncedCount: sync, onClose: vi.fn(),
        factionMap: new Map([[7, { id: 7, name: map === 1 ? '以前' : '新勢力', color_id: 1,
          leader_user_id: 2, leader_name: '代表', initial_core_used: 0, territory_count: 1, core_count: 1, member_count: 1 }]]),
      }), root);
    });
    try {
      await draw(1);
      await draw(2);
      const old = { user_id: 1, username: '旧プレイヤー', faction_id: 7, faction_name: '以前', faction_color_id: 1 };
      await act(async () => { release({ online_user_count: 1, users: [old],
        offline_users: [{ ...old, last_disconnected_at: 1 }] }); });
      expect(get).toHaveBeenCalledTimes(2);
      expect(doc.body.textContent).toContain('503');
      expect(doc.body.textContent).not.toContain('旧プレイヤー');
      expect(sync).not.toHaveBeenCalled();
    } finally { act(() => render(null, root)); }
  });

  it('HTTP開始後にWS人数世代が進んだ場合、旧応答で親の人数を上書きせず閉じた後も新しい人数を保つ', async () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.body as unknown as Element;

    let resolveFirst!: (val: Awaited<ReturnType<typeof api.getOnlineUsers>>) => void;
    const getOnlineUsers = vi
      .spyOn(api, 'getOnlineUsers')
      .mockReturnValueOnce(new Promise((resolve) => { resolveFirst = resolve; }));

    const onlineCountWsGenRef = { current: 1 };
    const onSyncedCount = vi.fn();

    const draw = (liveCount: number) =>
      render(
        h(OnlineUsersModal, {
          liveCount,
          onlineCountWsGenRef,
          onSyncedCount,
          onClose: vi.fn(),
        }),
        root
      );

    try {
      // 1) HTTP開始 (wsGen=1, liveCount=10)
      await act(async () => { draw(10); });
      expect(getOnlineUsers).toHaveBeenCalledTimes(1);

      // 2) HTTP応答前に WS で人数が 12 に更新 (wsGen=2)
      onlineCountWsGenRef.current = 2;
      await act(async () => { draw(12); });

      // 3) 旧HTTP応答 (count=10) が遅着しても親の onSyncedCount を旧値で上書きしない
      await act(async () => {
        resolveFirst({
          online_user_count: 10,
          offline_user_count: 0,
          users: [],
          offline_users: [],
        });
      });
      expect(onSyncedCount).not.toHaveBeenCalled();

      // 4) 再取得前に一覧を閉じても旧人数は書き戻されない
      act(() => render(null, root));
      expect(onSyncedCount).not.toHaveBeenCalled();
    } finally {
      act(() => render(null, root));
    }
  });

  it('3秒超の通信中にWS更新が連続しても進行中の取得を中止せず、完了後に再取得を1回へ合流させる', async () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.body as unknown as Element;

    const signals: AbortSignal[] = [];
    let resolveFirst!: (val: Awaited<ReturnType<typeof api.getOnlineUsers>>) => void;
    let resolveSecond!: (val: Awaited<ReturnType<typeof api.getOnlineUsers>>) => void;
    const getOnlineUsers = vi
      .spyOn(api, 'getOnlineUsers')
      .mockImplementationOnce((opts) => {
        if (opts?.signal) signals.push(opts.signal);
        return new Promise((resolve) => { resolveFirst = resolve; });
      })
      .mockImplementationOnce((opts) => {
        if (opts?.signal) signals.push(opts.signal);
        return new Promise((resolve) => { resolveSecond = resolve; });
      });

    let emitLive!: () => void;
    const subscribeLiveSignal = (listener: () => void) => {
      emitLive = listener;
      return () => {};
    };
    const onlineCountWsGenRef = { current: 1 };
    const onSyncedCount = vi.fn();

    try {
      await act(async () => {
        render(
          h(OnlineUsersModal, {
            liveCount: 5,
            onlineCountWsGenRef,
            subscribeLiveSignal,
            onSyncedCount,
            onClose: vi.fn(),
          }),
          root
        );
      });
      expect(getOnlineUsers).toHaveBeenCalledTimes(1);

      // 3秒以上かけて通信中に WS 更新シグナルが複数回届く
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1500);
        emitLive();
        await vi.advanceTimersByTimeAsync(2000);
        emitLive();
        await vi.advanceTimersByTimeAsync(1500);
        emitLive();
      });

      // 進行中の1回目の通信は中止されず、2回目もまだ多重発行されない
      expect(signals[0]?.aborted).toBe(false);
      expect(getOnlineUsers).toHaveBeenCalledTimes(1);

      // 1回目の通信が完了すると、保留されていた再取得が1回だけスケジュール・実行される
      await act(async () => {
        resolveFirst({
          online_user_count: 5,
          offline_user_count: 0,
          users: [],
          offline_users: [],
        });
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(4500);
      });
      expect(getOnlineUsers).toHaveBeenCalledTimes(2);

      await act(async () => {
        resolveSecond({
          online_user_count: 7,
          offline_user_count: 0,
          users: [],
          offline_users: [],
        });
      });
      expect(onSyncedCount).toHaveBeenLastCalledWith(7);
    } finally {
      act(() => render(null, root));
    }
  });
});
