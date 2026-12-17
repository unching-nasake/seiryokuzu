import { describe, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import {
  CessionProposalFetchGuard,
  resolveCessionAcceptBlockReason,
  sameCessionViewer,
  useCessionController,
} from './useCessionController';

vi.mock('preact/hooks', () => ({
  useState: <T,>(init: T | (() => T)) => [
    typeof init === 'function' ? (init as () => T)() : init,
    vi.fn(),
  ],
  useRef: <T,>(init: T) => ({ current: init }),
  useCallback: <T extends (...args: never[]) => unknown>(fn: T) => fn,
  useMemo: <T,>(fn: () => T) => fn(),
  useEffect: () => {},
}));

describe('resolveCessionAcceptBlockReason', () => {
  it('問題がなければ null を返す', () => {
    expect(
      resolveCessionAcceptBlockReason(
        {
          would_lose_all_on_partial: false,
          would_lose_all_cores_on_partial: false,
          not_adjacent_to_target: false,
        },
        'offer'
      )
    ).toBeNull();
  });

  it('部分割譲による全領土/全中核喪失・非隣接を優先順と方向別の文言で返す', () => {
    expect(
      resolveCessionAcceptBlockReason(
        {
          would_lose_all_on_partial: true,
          would_lose_all_cores_on_partial: true,
          not_adjacent_to_target: true,
        },
        'request'
      )
    ).toContain('自勢力の他領土が減少');

    expect(
      resolveCessionAcceptBlockReason(
        {
          would_lose_all_on_partial: false,
          would_lose_all_cores_on_partial: true,
          not_adjacent_to_target: false,
        },
        'offer'
      )
    ).toContain('割譲元の中核マスが減少');

    expect(
      resolveCessionAcceptBlockReason(
        {
          would_lose_all_on_partial: false,
          would_lose_all_cores_on_partial: false,
          not_adjacent_to_target: true,
        },
        'request'
      )
    ).toContain('要求元勢力と隣接');
  });
});

it('同じ勢力でも別アカウントや再ログイン後には割譲の遅延応答を反映しない', () => {
  const owner = { id: 1, logout_id: 'first', faction_id: 3 };
  expect(sameCessionViewer(owner, { ...owner })).toBe(true);
  expect(sameCessionViewer(owner, { ...owner, id: 2 })).toBe(false);
  expect(sameCessionViewer(owner, { ...owner, logout_id: 'second' })).toBe(false);
  expect(sameCessionViewer(owner, { ...owner, faction_id: 4 })).toBe(false);
  expect(sameCessionViewer(owner, null)).toBe(false);
});

it('提案ID単位の失効で取得中の詳細応答を破棄しつつ別提案の取得は維持する', () => {
  const guard = new CessionProposalFetchGuard();
  const g1 = guard.begin(101);
  const g2 = guard.begin(102);
  expect(guard.isCurrent(101, g1)).toBe(true);
  expect(guard.isCurrent(102, g2)).toBe(true);

  guard.invalidateProposal(101);
  expect(guard.isCurrent(101, g1)).toBe(false);
  expect(guard.isCurrent(102, g2)).toBe(true);

  const g1Retry = guard.begin(101);
  expect(guard.isCurrent(101, g1Retry)).toBe(true);

  guard.invalidateAll();
  expect(guard.isCurrent(101, g1Retry)).toBe(false);
  expect(guard.isCurrent(102, g2)).toBe(false);
});

it('新規編集の開始や画面離脱で未完了の割譲プレビュー要求を失効させ、成功・失敗の両方で新しい編集・選択・モーダルを上書きしない', async () => {
  const user = {
    id: 1,
    username: 'alice',
    faction_id: 10,
    logout_id: 'sess-1',
    permissions: { is_leader: true, is_vice_leader: false },
  };
  const f10 = { id: 10, name: '自国', color_id: 1, territory_count: 5, core_count: 1, member_count: 1 };
  const f20 = { id: 20, name: '隣国', color_id: 2, territory_count: 5, core_count: 1, member_count: 1 };
  const closeModal = vi.fn();
  const setSelectedCell = vi.fn();
  const setPinnedFactionId = vi.fn();
  const addToast = vi.fn();
  const forceRefreshMetadata = vi.fn().mockResolvedValue(undefined);
  const requestOverlayRedraw = vi.fn();

  const ctrl = useCessionController({
    stateRef: { current: { user: user as never, boardWidth: 10, boardHeight: 10 } },
    buffersRef: { current: null },
    factionMapRef: { current: new Map([[10, f10 as never], [20, f20 as never]]) },
    user: user as never,
    factions: [f10 as never, f20 as never],
    diplomacy: { wars: [], truces: [], alliances: [], ceasefire_proposals: [], cession_proposals: [] } as never,
    myFaction: f10 as never,
    seasonPhase: 'active',
    boardLoaded: true,
    boardSummarySeq: 0,
    actionSeq: 0,
    unmountedRef: { current: false },
    timelapseModeRef: { current: false },
    multiSelectRunningRef: { current: false },
    autoPaintEditActiveRef: { current: false },
    selectedInfoRef: { current: null },
    resetCessionStateRef: { current: vi.fn() },
    exitMultiSelectModeRef: { current: vi.fn() },
    exitAutoPaintEditMode: vi.fn(),
    focusLogAreaSpansRef: { current: vi.fn() },
    forceRefreshMetadataRef: { current: forceRefreshMetadata },
    closeModal,
    setPinnedFactionId,
    setSelectedCell,
    notifyInspectListeners: vi.fn(),
    requestOverlayRedraw,
    addToast,
  } as unknown as Parameters<typeof useCessionController>[0]);

  let resolvePreview1!: (v: never) => void;
  let resolvePreview2!: (v: never) => void;
  let rejectPreview3!: (err: unknown) => void;
  const getCessionSpy = vi
    .spyOn(api, 'getCessionProposal')
    .mockImplementationOnce(() => new Promise((r) => { resolvePreview1 = r; }))
    .mockImplementationOnce(() => new Promise((r) => { resolvePreview2 = r; }))
    .mockImplementationOnce(() => new Promise((_, rej) => { rejectPreview3 = rej; }));

  try {
    // 1) プレビュー要求中に新規編集を開始 → 古いプレビュー成功応答が編集モードを閉じない
    const p1 = ctrl.inspectCessionProposal(101);
    ctrl.startCessionEdit('offer');
    expect(ctrl.cessionEditActiveRef.current).toBe(true);
    closeModal.mockClear();

    resolvePreview1({
      id: 101,
      from_faction_id: 20,
      to_faction_id: 10,
      active_spans: [{ y: 0, x0: 0, x1: 1 }],
      lost_spans: [],
    } as never);
    await p1;

    expect(ctrl.cessionEditActiveRef.current).toBe(true);
    expect(ctrl.cessionPreviewRef.current).toBeNull();
    expect(closeModal).not.toHaveBeenCalled();

    // 2) プレビュー要求中に要求元画面から離脱（cancelPendingCessionPreview）→ 成功応答でモーダル・選択を上書きしない
    const p2 = ctrl.inspectCessionProposal(102);
    ctrl.cancelPendingCessionPreview();
    resolvePreview2({
      id: 102,
      from_faction_id: 20,
      to_faction_id: 10,
      active_spans: [{ y: 1, x0: 0, x1: 1 }],
      lost_spans: [],
    } as never);
    await p2;

    expect(ctrl.cessionPreviewRef.current).toBeNull();
    expect(closeModal).not.toHaveBeenCalled();
    expect(setSelectedCell).not.toHaveBeenCalled();
    expect(setPinnedFactionId).not.toHaveBeenCalled();

    // 3) プレビュー要求中に離脱 → 失敗応答でもトーストや強制再取得を発火しない
    const p3 = ctrl.inspectCessionProposal(103);
    ctrl.cancelPendingCessionPreview();
    rejectPreview3(new Error('not found'));
    await p3;

    expect(addToast).not.toHaveBeenCalled();
    expect(forceRefreshMetadata).not.toHaveBeenCalled();
  } finally {
    getCessionSpy.mockRestore();
  }
});
