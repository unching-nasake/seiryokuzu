import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import type { AbandonPreviewSummary, SeasonPhase, UserProfile } from '../../shared/protocol';
import type { SharedBoardBuffers } from '../../shared/sab';
import type { BoardGLRenderer } from '../../renderer/glRenderer';
import { CELL_BYTES } from '../../shared/protocol';
import { compressCellKeysToSpans } from '../../shared/cession';
import {
  type AbandonPointerDeps,
  cancelAbandonPointer,
  handleAbandonPointerDown,
  handleAbandonPointerMove,
  handleAbandonPointerUp,
  interruptAbandonForPinch,
} from './canvasInteraction/abandonPointer';
import { FakeDocument } from '../testFakeDom';

const apiMocks = vi.hoisted(() => ({
  previewAbandonTerritory: vi.fn(),
  confirmAbandonTerritory: vi.fn(),
}));

vi.mock('../../shared/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../shared/api')>();
  return {
    ...actual,
    api: {
      ...actual.api,
      previewAbandonTerritory: apiMocks.previewAbandonTerritory,
      confirmAbandonTerritory: apiMocks.confirmAbandonTerritory,
    },
  };
});

import { useAbandonController } from './useAbandonController';

type Deferred<T> = {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (err: unknown) => void;
};

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeUser(overrides: Partial<UserProfile> = {}): UserProfile {
  return {
    id: 1,
    username: 'leader',
    ap: 100,
    max_ap: 1000,
    faction_id: 1,
    faction_name: 'Alpha',
    faction_color_id: 1,
    is_admin: false,
    permissions: {
      is_leader: true,
      is_vice_leader: false,
      can_recolor: true,
      can_manage_auto_paint: true,
      can_declare_war: true,
      can_manage_members: true,
      can_manage_diplomacy: true,
    },
    ...overrides,
  } as UserProfile;
}

function makePreview(token: string, count = 2): AbandonPreviewSummary {
  return {
    abandonable_count: count,
    skipped_core_count: 0,
    skipped_encircled_count: 0,
    skipped_other_count: 0,
    current_upkeep: 10,
    after_upkeep: 8,
    upkeep_delta: -2,
    newly_isolated_count: 0,
    warning_isolation: false,
    preview_token: token,
  };
}

function setupHarness(initialUser: UserProfile = makeUser(), initialPhase: SeasonPhase = 'active') {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', {
    addEventListener: () => {},
    removeEventListener: () => {},
  });

  const stateRef: { current: { user: UserProfile | null; boardWidth: number; boardHeight: number } } = {
    current: { user: initialUser, boardWidth: 20, boardHeight: 20 },
  };
  const buffersRef = {
    current: { ctrl: new Int32Array(4), rawCells: new Uint8Array(20 * 20 * 8) } as unknown as SharedBoardBuffers,
  };
  const timelapseModeRef = { current: false };
  const autoPaintEditActiveRef = { current: false };
  const exitMultiSelectModeRef = { current: vi.fn() };
  const forceRefreshMetadataRef = { current: vi.fn(async () => {}) };
  const addToast = vi.fn();

  let latest!: ReturnType<typeof useAbandonController>;
  let curUser = initialUser;
  let curPhase: SeasonPhase = initialPhase;

  const Harness = ({ user, phase }: { user: UserProfile | null; phase: SeasonPhase }) => {
    latest = useAbandonController({
      stateRef,
      buffersRef,
      user,
      seasonPhase: phase,
      timelapseMode: false,
      timelapseModeRef,
      autoPaintEditActiveRef,
      exitAutoPaintEditMode: vi.fn(),
      exitMultiSelectModeRef,
      resetCessionState: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      closeModal: vi.fn(),
      openFactionModal: vi.fn(),
      forceRefreshMetadataRef,
      addToast,
    });
    return h('div', null);
  };

  const rerender = (nextUser: UserProfile | null = curUser, nextPhase: SeasonPhase = curPhase) => {
    curUser = nextUser as UserProfile;
    curPhase = nextPhase;
    stateRef.current = { ...stateRef.current, user: nextUser };
    act(() => {
      render(h(Harness, { user: nextUser, phase: nextPhase }), root);
    });
  };

  rerender(initialUser, initialPhase);

  return {
    get ctrl() {
      return latest;
    },
    rerender,
    stateRef,
    buffersRef,
    addToast,
    cleanup() {
      render(null, root);
      vi.unstubAllGlobals();
      apiMocks.previewAbandonTerritory.mockReset();
      apiMocks.confirmAbandonTerritory.mockReset();
    },
  };
}

describe('useAbandonController', () => {
  it('10万マスの矩形を1マス編集しても全件のコピーや再ソートをせずピンチで復元する', ({ onTestFinished }) => {
    const h = setupHarness();
    onTestFinished(() => h.cleanup());
    const width = 1000;
    const height = 500;
    Object.assign(h.stateRef.current, { boardWidth: width, boardHeight: height });
    const rawCells = new Uint8Array(width * height * CELL_BYTES);
    for (let key = 0; key < 101_000; key++) {
      rawCells[key * CELL_BYTES] = 1;
      rawCells[key * CELL_BYTES + 4] = 1;
    }
    Object.assign(h.buffersRef.current, { boardWidth: width, boardHeight: height, rawCells });
    act(() => h.ctrl.startAbandonEdit());
    const deps: AbandonPointerDeps = {
      ...h.ctrl,
      stateRef: h.stateRef,
      buffersRef: h.buffersRef,
      rendererRef: { current: { screenToBoard: (x: number, y: number) => ({ x, y }) } as BoardGLRenderer },
      autoPaintEditActiveRef: { current: false },
      cessionEditActiveRef: { current: false },
      timelapseModeRef: { current: false },
      requestOverlayRedraw: vi.fn(),
    };
    const event = (clientX: number, clientY: number, pointerType = 'mouse') =>
      ({ clientX, clientY, pointerType, pointerId: 1 } as PointerEvent);
    act(() => {
      handleAbandonPointerDown(deps, event(0, 0), false);
      handleAbandonPointerUp(deps, event(999, 99));
    });
    const keys = h.ctrl.abandonSelectedKeysRef.current;
    expect(keys.size).toBe(100_000);
    const spans = () => h.ctrl.abandonSelectedSpansRef.current;
    expect(spans()).toHaveLength(100);
    const iter = vi.spyOn(keys, Symbol.iterator);
    const sort = vi.spyOn(Uint32Array.prototype, 'sort');
    try {
      act(() => h.ctrl.setAbandonEditTool('cell'));
      act(() => {
        handleAbandonPointerDown(deps, event(123, 40), false);
        handleAbandonPointerUp(deps, event(123, 40));
      });
      expect(spans().slice(40, 42)).toEqual([[40, 0, 122], [40, 124, 999]]);
      expect(iter).not.toHaveBeenCalled();
      expect(sort).not.toHaveBeenCalled();
      act(() => {
        handleAbandonPointerDown(deps, event(123, 40), false);
        handleAbandonPointerUp(deps, event(123, 40));
        handleAbandonPointerDown(deps, event(0, 100, 'touch'), false);
      });
      expect(spans()[100]).toEqual([100, 0, 0]);
      act(() => interruptAbandonForPinch(deps));
      expect(h.ctrl.abandonSelectedKeysRef.current).toBe(keys);
      expect(keys.size).toBe(100_000);
      expect(iter).not.toHaveBeenCalled();
      expect(sort).not.toHaveBeenCalled();
    } finally {
      iter.mockRestore();
      sort.mockRestore();
    }
    expect(spans()).toEqual(compressCellKeysToSpans(keys, width, height));
    act(() => {
      handleAbandonPointerDown(deps, event(0, 0, 'touch'), false);
      interruptAbandonForPinch(deps);
    });
    expect(keys.has(0)).toBe(true);
    act(() => {
      handleAbandonPointerDown(deps, event(0, 100), false);
      handleAbandonPointerMove(deps, event(3, 100), deps.rendererRef.current!);
      handleAbandonPointerMove(deps, event(5, 100), deps.rendererRef.current!);
      handleAbandonPointerUp(deps, event(5, 100));
    });
    expect(spans()[100]).toEqual([100, 0, 5]);
    act(() => h.ctrl.setAbandonEditTool('rect'));
    act(() => {
      handleAbandonPointerDown(deps, event(6, 100), false);
      cancelAbandonPointer(deps, 1);
      handleAbandonPointerUp(deps, event(7, 100));
    });
    expect(spans()[100]).toEqual([100, 0, 5]);
    expect(spans()).toEqual(compressCellKeysToSpans(keys, width, height));
  });

  it('差分更新後に4001スパンなら送信を止め、4000に戻すと行順で送信する', async ({ onTestFinished }) => {
    const h = setupHarness();
    onTestFinished(() => h.cleanup());
    Object.assign(h.stateRef.current, { boardWidth: 1000, boardHeight: 500 });
    act(() => {
      h.ctrl.startAbandonEdit();
      h.ctrl.syncAbandonSelectedKeys({ mode: 'add', keys: Array.from({ length: 4001 }, (_, i) => 8000 - 2 * i) });
    });
    await act(async () => { await h.ctrl.requestAbandonPreview(); });
    expect(apiMocks.previewAbandonTerritory).not.toHaveBeenCalled();
    expect(h.addToast).toHaveBeenCalledWith(expect.stringContaining('4001/4000'), 'error');
    act(() => { h.ctrl.syncAbandonSelectedKeys({ mode: 'remove', keys: [8000] }); });
    apiMocks.previewAbandonTerritory.mockResolvedValueOnce(makePreview('limit', 4000));
    await act(async () => { await h.ctrl.requestAbandonPreview(); });
    const sent = apiMocks.previewAbandonTerritory.mock.calls[0][1];
    expect(sent).toHaveLength(4000);
    expect(sent).toEqual(compressCellKeysToSpans(h.ctrl.abandonSelectedKeysRef.current, 1000, 500));
  });

  it('放棄成功で busy と ref が解除され、再選択→再プレビューがそのまま通る', async ({ onTestFinished }) => {
    const h = setupHarness();
    onTestFinished(() => h.cleanup());

    apiMocks.previewAbandonTerritory
      .mockResolvedValueOnce(makePreview('tok-1', 2))
      .mockResolvedValueOnce(makePreview('tok-2', 1));
    apiMocks.confirmAbandonTerritory.mockResolvedValueOnce({ ok: true, abandoned_count: 2 });

    act(() => {
      h.ctrl.startAbandonEdit();
      h.ctrl.syncAbandonSelectedKeys(new Set([1, 2]));
    });
    await act(async () => {
      await h.ctrl.requestAbandonPreview();
    });
    expect(h.ctrl.abandonPreviewOpen).toBe(true);
    expect(h.ctrl.abandonBusy).toBe(false);

    await act(async () => {
      await h.ctrl.confirmAbandon();
    });
    expect(h.ctrl.abandonEditActive).toBe(false);
    expect(h.ctrl.abandonBusy).toBe(false);
    expect(h.ctrl.abandonPreview).toBeNull();
    expect(h.ctrl.abandonSelectedCount).toBe(0);

    // 同一 hook インスタンスで再開始→再選択→再プレビューがブロックされず成功すること
    act(() => {
      h.ctrl.startAbandonEdit();
      h.ctrl.syncAbandonSelectedKeys(new Set([5]));
    });
    await act(async () => {
      await h.ctrl.requestAbandonPreview();
    });
    expect(apiMocks.previewAbandonTerritory).toHaveBeenCalledTimes(2);
    expect(h.ctrl.abandonPreview?.preview_token).toBe('tok-2');
    expect(h.ctrl.abandonPreviewOpen).toBe(true);
    expect(h.ctrl.abandonBusy).toBe(false);
  });

  it('撤退後の旧プレビュー応答は画面を復活させず、旧操作の finally も新操作の busy を解除しない', async ({
    onTestFinished,
  }) => {
    const h = setupHarness();
    onTestFinished(() => h.cleanup());

    const d1 = deferred<AbandonPreviewSummary>();
    const d2 = deferred<AbandonPreviewSummary>();
    apiMocks.previewAbandonTerritory
      .mockReturnValueOnce(d1.promise)
      .mockReturnValueOnce(d2.promise);

    act(() => {
      h.ctrl.startAbandonEdit();
      h.ctrl.syncAbandonSelectedKeys(new Set([1]));
    });
    let p1!: Promise<void>;
    act(() => {
      p1 = h.ctrl.requestAbandonPreview();
    });
    expect(h.ctrl.abandonBusy).toBe(true);

    // 撤退→すぐ再開して新しい操作を開始
    act(() => {
      h.ctrl.exitAbandonMode(false);
    });
    expect(h.ctrl.abandonBusy).toBe(false);
    expect(h.ctrl.abandonEditActive).toBe(false);

    act(() => {
      h.ctrl.startAbandonEdit();
      h.ctrl.syncAbandonSelectedKeys(new Set([2]));
    });
    let p2!: Promise<void>;
    act(() => {
      p2 = h.ctrl.requestAbandonPreview();
    });
    expect(h.ctrl.abandonBusy).toBe(true);

    // 旧応答 d1 が返っても復活せず、新操作 p2 の busy も維持されること
    await act(async () => {
      d1.resolve(makePreview('old-tok', 1));
      await p1;
    });
    expect(h.ctrl.abandonPreviewOpen).toBe(false);
    expect(h.ctrl.abandonPreview).toBeNull();
    expect(h.ctrl.abandonBusy).toBe(true);

    // 新応答 d2 だけが反映され、busy が解除されること
    await act(async () => {
      d2.resolve(makePreview('new-tok', 1));
      await p2;
    });
    expect(h.ctrl.abandonPreviewOpen).toBe(true);
    expect(h.ctrl.abandonPreview?.preview_token).toBe('new-tok');
    expect(h.ctrl.abandonBusy).toBe(false);
  });

  it('権限喪失・フェーズ変更後に旧応答が返っても画面が復活せず busy が解除済みである', async ({
    onTestFinished,
  }) => {
    const h = setupHarness();
    onTestFinished(() => h.cleanup());

    const d = deferred<AbandonPreviewSummary>();
    apiMocks.previewAbandonTerritory.mockReturnValueOnce(d.promise);

    act(() => {
      h.ctrl.startAbandonEdit();
      h.ctrl.syncAbandonSelectedKeys(new Set([3]));
    });
    let p!: Promise<void>;
    act(() => {
      p = h.ctrl.requestAbandonPreview();
    });
    expect(h.ctrl.abandonBusy).toBe(true);

    // 権限喪失＋フェーズ終了
    const member = makeUser({
      permissions: { ...makeUser().permissions, is_leader: false, is_vice_leader: false },
    });
    h.rerender(member, 'frozen');
    expect(h.ctrl.abandonEditActive).toBe(false);
    expect(h.ctrl.abandonBusy).toBe(false);

    await act(async () => {
      d.resolve(makePreview('stale-tok', 1));
      await p;
    });
    expect(h.ctrl.abandonEditActive).toBe(false);
    expect(h.ctrl.abandonPreviewOpen).toBe(false);
    expect(h.ctrl.abandonPreview).toBeNull();
    expect(h.ctrl.abandonBusy).toBe(false);
  });

  it('A副主→B勢力主のように権限が維持されたまま所属勢力・本人・盤面世代が変わると旧放棄編集と遅延応答を失効する', async ({
    onTestFinished,
  }) => {
    const h = setupHarness();
    onTestFinished(() => h.cleanup());

    const d = deferred<AbandonPreviewSummary>();
    apiMocks.previewAbandonTerritory.mockReturnValueOnce(d.promise);

    act(() => {
      h.ctrl.startAbandonEdit();
      h.ctrl.syncAbandonSelectedKeys(new Set([5]));
    });
    let p!: Promise<void>;
    act(() => {
      p = h.ctrl.requestAbandonPreview();
    });
    expect(h.ctrl.abandonBusy).toBe(true);

    // A副主 -> B勢力主（canManageAbandon は true のまま）
    const nextFactionLeader = makeUser({
      faction_id: 2,
      permissions: { ...makeUser().permissions, is_leader: true, is_vice_leader: false },
    });
    h.rerender(nextFactionLeader, 'active');

    expect(h.ctrl.abandonEditActive).toBe(false);
    expect(h.ctrl.abandonSelectedCount).toBe(0);
    expect(h.ctrl.abandonPreview).toBeNull();
    expect(h.ctrl.abandonPreviewOpen).toBe(false);
    expect(h.ctrl.abandonBusy).toBe(false);

    await act(async () => {
      d.resolve(makePreview('stale-a-tok', 1));
      await p;
    });
    expect(h.ctrl.abandonPreview).toBeNull();
    expect(h.ctrl.abandonPreviewOpen).toBe(false);
    expect(apiMocks.previewAbandonTerritory).toHaveBeenCalledTimes(1);
  });

  it('見積もり通信中に選択範囲を変更すると旧応答を破棄し、変更後の範囲で古い確認・確定を実行できない', async ({
    onTestFinished,
  }) => {
    const h = setupHarness();
    onTestFinished(() => h.cleanup());

    const d1 = deferred<AbandonPreviewSummary>();
    apiMocks.previewAbandonTerritory.mockReturnValueOnce(d1.promise);

    act(() => {
      h.ctrl.startAbandonEdit();
      h.ctrl.syncAbandonSelectedKeys(new Set([1]));
    });
    let p1!: Promise<void>;
    act(() => {
      p1 = h.ctrl.requestAbandonPreview();
    });
    expect(h.ctrl.abandonBusy).toBe(true);

    // 通信待ち中に B (2) を追加
    act(() => {
      h.ctrl.syncAbandonSelectedKeys({ mode: 'add', keys: [2] });
    });
    expect(h.ctrl.abandonPreview).toBeNull();
    expect(h.ctrl.abandonPreviewOpen).toBe(false);

    // 旧 A の見積もり応答が返っても破棄され、確認モーダルは開かない
    await act(async () => {
      d1.resolve(makePreview('old-a-tok', 1));
      await p1;
    });
    expect(h.ctrl.abandonPreview).toBeNull();
    expect(h.ctrl.abandonPreviewOpen).toBe(false);
    expect(apiMocks.confirmAbandonTerritory).not.toHaveBeenCalled();
  });
});
