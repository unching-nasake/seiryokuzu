import { describe, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import {
  CessionProposalFetchGuard,
  resolveCessionAcceptBlockReason,
  sameCessionViewer,
  useCessionController,
} from './useCessionController';

import { analyzeCession } from './cessionAnalysis';
let analysis: ReturnType<typeof analyzeCession> = null;
vi.mock('./useCessionGeometry', () => ({ useCessionGeometry: () => analysis }));
const hookValues = new Map<number, unknown>();
let hookIndex = 0;
vi.mock('preact/hooks', () => ({
  useState: <T,>(init: T | (() => T)) => {
    const index = hookIndex++;
    const initial = typeof init === 'function' ? (init as () => T)() : init;
    return [hookValues.get(index) ?? initial, vi.fn((value: T) => hookValues.set(index, value))];
  },
  useRef: <T,>(init: T) => {
    const index = hookIndex++;
    if (!hookValues.has(index)) hookValues.set(index, { current: init });
    return hookValues.get(index);
  },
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

it('失効の通知が連続しても、取り消された提案の遅延応答を復活させない', () => {
  const guard = new CessionProposalFetchGuard();
  const stale = guard.begin(1);
  const valid = guard.begin(300);
  for (let id = 1; id <= 250; id++) guard.invalidateProposal(id);
  expect(guard.isCurrent(1, stale)).toBe(false);
  expect(guard.isCurrent(300, valid)).toBe(true);
});

function setupCessionController(keepState = false, buffer: unknown = null) {
  hookIndex = 0;
  if (!keepState) hookValues.clear();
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

  const openFactionCessionModal = vi.fn();
  const ctrl = useCessionController({
    openFactionCessionModal,
    stateRef: { current: { user: user as never, boardWidth: 10, boardHeight: 10 } },
    buffersRef: { current: buffer },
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

  return { ctrl, openFactionCessionModal, closeModal, setSelectedCell, setPinnedFactionId, addToast, forceRefreshMetadata };
}

function prepareOffer() {
  const rawCells = new Uint8Array(100 * 8);
  for (let i = 0; i < 100; i++) rawCells[i * 8] = 1;
  rawCells[4] = 10;
  rawCells[12] = 20;
  rawCells[84] = 10;
  rawCells[83] = 1;
  const buffer = { rawCells, boardWidth: 10, boardHeight: 10, geographyRev: 1, ctrl: null };
  const refresh = () => {
    analysis = analyzeCession({ ...buffer, ctrl: undefined, faction: 10, direction: 'offer', rev: buffer.geographyRev } as never);
  };
  refresh();
  const render = () => setupCessionController(true, buffer);
  const { ctrl } = setupCessionController(false, buffer);
  ctrl.startCessionEdit();
  ctrl.setCessionTargetFactionId(20);
  ctrl.syncCessionSelectedKeys(new Set([0]));
  render().ctrl.openCessionProposeConfirm({ kind: 'propose', direction: 'offer', mode: 'partial',
    cellCount: 1, coreCount: 0, targetFactionId: 20, annexationMembers: null, spans: [[0, 0, 0]] });
  return { render, refresh, buffer };
}

it.each([[99, 30, 1], [0, 30, 0], [1, 30, 0], [10, 30, 0]])(
  '再解析前でもライブ盤面を検証し変更マス%dに応じて送信する', async (key, owner, sends) => {
    const { buffer, render, refresh } = prepareOffer();
    const spy = vi.spyOn(api, 'proposeCession').mockResolvedValue({ mode: 'partial', cell_count: 1 } as never);
    try {
      buffer.geographyRev++;
      buffer.rawCells[key * 8 + 4] = owner;
      const pending = render().ctrl;
      expect(pending.cessionConfirm?.kind === 'propose' && pending.cessionConfirm.checking).toBeFalsy();
      await pending.confirmCessionAction();
      expect(spy).toHaveBeenCalledTimes(sends);
      if (sends === 0) {
        refresh();
        await render().ctrl.confirmCessionAction();
        expect(spy).toHaveBeenCalledTimes(0);
      }
    } finally { spy.mockRestore(); analysis = null; }
  });

it('地形変更中は再解析完了まで確認を保留する', async () => {
  const { buffer, render } = prepareOffer();
  const spy = vi.spyOn(api, 'proposeCession').mockResolvedValue({ mode: 'partial', cell_count: 1 } as never);
  try {
    (buffer as { geographyTerrainRev?: number }).geographyTerrainRev = 1;
    const pending = render().ctrl;
    expect(pending.cessionConfirm).toMatchObject({ checking: true });
    await pending.confirmCessionAction();
    expect(spy).not.toHaveBeenCalled();
  } finally { spy.mockRestore(); analysis = null; }
});

it('無関係な手動塗りの直後でも確認モーダルを開ける', () => {
  const rawCells = new Uint8Array(100 * 8);
  for (let i = 0; i < 100; i++) rawCells[i * 8] = 1;
  rawCells[4] = 10;
  rawCells[12] = 20;
  rawCells[84] = 10;
  rawCells[83] = 1;
  const buffer = { rawCells, boardWidth: 10, boardHeight: 10, geographyRev: 1, ctrl: null };
  analysis = analyzeCession({ ...buffer, ctrl: undefined, faction: 10, direction: 'offer', rev: buffer.geographyRev } as never);
  try {
    const { ctrl } = setupCessionController(false, buffer);
    ctrl.startCessionEdit();
    ctrl.setCessionTargetFactionId(20);
    ctrl.syncCessionSelectedKeys(new Set([0]));
    buffer.geographyRev++;
    buffer.rawCells[99 * 8 + 4] = 30;
    const next = setupCessionController(true, buffer).ctrl;
    next.openCessionProposeConfirm({
      kind: 'propose', direction: 'offer', mode: 'partial',
      cellCount: 1, coreCount: 0, targetFactionId: 20, annexationMembers: null, spans: [[0, 0, 0]],
    });
    expect(setupCessionController(true, buffer).ctrl.cessionConfirm).toMatchObject({ kind: 'propose', targetFactionId: 20 });
  } finally { analysis = null; }
});

it.each([
  ['accept', false], ['accept', true], ['propose', false], ['propose', true],
] as const)('割譲%sの送信後に確認が終了したら別画面を変更しない (失敗=%s)', async (kind, fail) => {
  const { ctrl } = setupCessionController();
  const owner = { id: 1, faction_id: 10, logout_id: 'sess-1' };
  const base = { owner, direction: 'offer' as const, mode: 'partial' as const, cellCount: 1,
    coreCount: 0, annexationMembers: null };
  if (kind === 'accept') ctrl.setCessionConfirm({ ...base, kind, proposalId: 5, fromFactionId: 20, toFactionId: 10, confirmationToken: 'ok' });
  const h = kind === 'accept' ? setupCessionController(true) : prepareOffer().render();
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  const spy = vi.spyOn(api, kind === 'accept' ? 'respondCession' : 'proposeCession')
    .mockImplementationOnce(async () => {
      await pending;
      if (fail) throw new Error('遅延失敗');
      return { ok: true, cell_count: 1 } as never;
    });
  try {
    const post = h.ctrl.confirmCessionAction();
    expect(spy).toHaveBeenCalledOnce();
    if (kind === 'accept') h.ctrl.invalidateCessionProposal(5);
    else h.ctrl.resetCessionState();
    finish();
    await post;
    expect(h.closeModal).not.toHaveBeenCalled();
    expect(h.openFactionCessionModal).not.toHaveBeenCalled();
    expect(h.addToast).not.toHaveBeenCalled();
    expect(h.forceRefreshMetadata).toHaveBeenCalledOnce();
  } finally {
    spy.mockRestore();
  }
});

const proposal = {
  id: 101, from_faction_id: 20, to_faction_id: 10, mode: 'partial' as const,
  cell_count: 1, core_count: 0, bbox: null, created_at: '2026-01-01T00:00:00Z',
};
const detail: Awaited<ReturnType<typeof api.getCessionProposal>> = {
  ...proposal, confirmation_token: String(proposal.id),
  proposed_cell_count: 1, proposed_core_count: 0, active_spans: [[0, 0, 0]], lost_spans: [],
  active_cell_count: 1, active_core_count: 0, lost_cell_count: 0,
  from_total_territory: 5, member_count: 1, would_lose_all_on_partial: false,
};

it.each([true, false])('割譲の回答確認を遅れたマップ取得で上書きしない（承認=%s）', async accept => {
  const { ctrl, closeModal } = setupCessionController();
  let finish!: (value: typeof detail) => void;
  const get = vi.spyOn(api, 'getCessionProposal')
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(detail);
  try {
    const preview = ctrl.inspectCessionProposal(proposal.id);
    await ctrl.handleRespondCessionDirect(proposal, accept);
    expect(ctrl.setCessionConfirm).toHaveBeenCalledWith(expect.objectContaining({
      kind: accept ? 'accept' : 'reject', proposalId: proposal.id,
    }));
    finish(detail);
    await preview;
    expect(ctrl.setCessionConfirm).toHaveBeenCalledOnce();
    expect(ctrl.cessionPreviewRef.current).toBeNull();
    expect(closeModal).not.toHaveBeenCalled();
  } finally {
    get.mockRestore();
  }
});

it('別の割譲提案の取り下げを選んだら、先行する地図の取得結果は適用しない', async () => {
  const { ctrl, closeModal, forceRefreshMetadata } = setupCessionController();
  const get = vi.spyOn(api, 'getCessionProposal').mockResolvedValueOnce(detail);
  const cancel = vi.spyOn(api, 'cancelCession').mockResolvedValueOnce({ ok: true });
  try {
    const pending = ctrl.inspectCessionProposal(proposal.id);
    await ctrl.handleCancelCession(102, 'offer');
    await pending;
    expect(ctrl.cessionPreviewRef.current).toBeNull();
    expect(closeModal).not.toHaveBeenCalled();
    expect(cancel).toHaveBeenCalledOnce();
    expect(forceRefreshMetadata).toHaveBeenCalledOnce();
  } finally {
    get.mockRestore();
    cancel.mockRestore();
  }
});

it.each(['提案', '当事勢力'])('%sの失効で即座に次の承認に移り、旧応答は新しい取得に干渉しない', async kind => {
  const { ctrl, addToast } = setupCessionController();
  const b = { ...proposal, id: 102, from_faction_id: 30 };
  let finishA!: (d: typeof detail) => void;
  let finishB!: (d: typeof detail) => void;
  const get = vi.spyOn(api, 'getCessionProposal')
    .mockImplementationOnce(() => new Promise(resolve => { finishA = resolve; }))
    .mockImplementationOnce(() => new Promise(resolve => { finishB = resolve; }));
  try {
    const a = ctrl.handleRespondCessionDirect(proposal, true);
    ctrl.invalidateCessionProposal(0, 30);
    ctrl.invalidateCessionProposal(b.id);
    expect(get.mock.calls[0][1]?.aborted).toBe(false);
    if (kind === '提案') ctrl.invalidateCessionProposal(proposal.id);
    else ctrl.invalidateCessionProposal(0, 20);
    expect(get.mock.calls[0][1]?.aborted).toBe(true);
    expect(ctrl.cessionBusyRef.current).toBe(false);
    const next = ctrl.handleRespondCessionDirect(b, true);
    finishA(detail);
    await a;
    expect(ctrl.cessionBusyRef.current).toBe(true);
    expect(get.mock.calls[1][1]?.aborted).toBe(false);
    expect(ctrl.setCessionConfirm).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledOnce();
    finishB({ ...detail, ...b });
    await next;
    expect(ctrl.setCessionConfirm).toHaveBeenCalledWith(expect.objectContaining({ proposalId: b.id }));
  } finally {
    get.mockRestore();
  }
});

it('対象ゼロの失効処理 POST 中は提案が消えても送信ロックを維持する', async () => {
  const { ctrl } = setupCessionController();
  const get = vi.spyOn(api, 'getCessionProposal').mockResolvedValue({ ...detail, active_cell_count: 0 });
  let finish!: () => void;
  const post = vi.spyOn(api, 'respondCession').mockImplementation(() =>
    new Promise(resolve => { finish = () => resolve({ ok: true, accepted: false, expired: true }); }));
  try {
    const pending = ctrl.handleRespondCessionDirect(proposal, true);
    await Promise.resolve();
    expect(post).toHaveBeenCalledOnce();
    ctrl.invalidateCessionProposal(proposal.id);
    expect(ctrl.cessionBusyRef.current).toBe(true);
    expect(get.mock.calls[0][1]?.aborted).toBe(false);
    finish();
    await pending;
    expect(ctrl.cessionBusyRef.current).toBe(false);
  } finally {
    get.mockRestore();
    post.mockRestore();
  }
});

it('トーストが表示されなくても取得失敗と再確認の理由が残り、離脱で消える', async () => {
  const { ctrl } = setupCessionController();
  const get = vi.spyOn(api, 'getCessionProposal')
    .mockRejectedValueOnce(new Error('HTTP 500'))
    .mockResolvedValueOnce({ ...detail, active_spans: [[0, 1, 1]], confirmation_token: 'changed' });
  try {
    await ctrl.handleRespondCessionDirect(proposal, true);
    expect(setupCessionController(true).ctrl.cessionFeedback).toMatch(/500.*再度/);
    ctrl.cessionPreviewRef.current = detail;
    await ctrl.handleRespondCessionDirect(proposal, true);
    expect(ctrl.setCessionConfirm).not.toHaveBeenCalled();
    expect(ctrl.cessionPreviewRef.current?.active_spans).toEqual([[0, 1, 1]]);
    expect(setupCessionController(true).ctrl.cessionFeedback).toContain('再度承認');
    ctrl.cancelPendingCessionPreview();
    expect(setupCessionController(true).ctrl.cessionFeedback).toBeNull();
  } finally {
    get.mockRestore();
  }
});

it('承認の詳細取得中は再送せず、提案失効を通知して再操作できる', async () => {
  const { ctrl, addToast } = setupCessionController();
  const get = vi.spyOn(api, 'getCessionProposal').mockResolvedValue(detail);
  try {
    const pending = ctrl.handleRespondCessionDirect(proposal, true);
    expect(setupCessionController(true).ctrl).toMatchObject({
      cessionBusy: true, cessionResponseId: proposal.id,
    });
    const duplicate = ctrl.handleRespondCessionDirect(proposal, true);
    expect(get).toHaveBeenCalledOnce();
    ctrl.invalidateCessionProposal(proposal.id);
    await Promise.all([pending, duplicate]);
    expect(ctrl.setCessionConfirm).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('割譲'), 'info');
    expect(setupCessionController(true).ctrl).toMatchObject({
      cessionBusy: false, cessionResponseId: null,
    });
    await ctrl.handleRespondCessionDirect(proposal, true);
    expect(ctrl.setCessionConfirm).toHaveBeenCalledOnce();
  } finally {
    get.mockRestore();
  }
});

it.each([true, false])('割譲の回答元を離れた後に確認画面を開かない（承認=%s）', async accept => {
  const { ctrl, addToast, forceRefreshMetadata } = setupCessionController();
  const get = vi.spyOn(api, 'getCessionProposal')
    .mockResolvedValueOnce(detail)
    .mockRejectedValueOnce(new Error('not found'));
  try {
    for (let i = 0; i < 2; i++) {
      const pending = ctrl.handleRespondCessionDirect(proposal, accept);
      ctrl.cancelPendingCessionPreview();
      await pending;
      expect(get.mock.calls[i][1]?.aborted).toBe(true);
      expect(ctrl.cessionBusyRef.current).toBe(false);
    }
    expect(get).toHaveBeenCalledTimes(2);
    expect(ctrl.setCessionConfirm).not.toHaveBeenCalled();
    expect(addToast).not.toHaveBeenCalled();
    expect(forceRefreshMetadata).not.toHaveBeenCalled();
  } finally {
    get.mockRestore();
  }
});

it('新規編集の開始や画面離脱で未完了の割譲プレビュー要求を失効させ、成功・失敗の両方で新しい編集・選択・モーダルを上書きしない', async () => {
  const { ctrl, closeModal, setSelectedCell, setPinnedFactionId, addToast, forceRefreshMetadata } =
    setupCessionController();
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

it('無関係な併合(C・D)が起きてもA・B間の割譲詳細取得は継続でき、当事勢力消滅や本人切替では旧応答を適用しない', async () => {
  const { ctrl, closeModal } = setupCessionController();
  let resolveAb!: (value: typeof detail) => void;
  let resolveAd!: (value: typeof detail) => void;
  const get = vi
    .spyOn(api, 'getCessionProposal')
    .mockImplementationOnce(() => new Promise((r) => { resolveAb = r; }))
    .mockImplementationOnce(() => new Promise((r) => { resolveAd = r; }))
    .mockImplementationOnce(() => new Promise((r) => { resolveAb = r; }));
  try {
    // 1. A(10)・B(20) 間の詳細 GET 保留中に無関係な D(40) が消滅 → GET 応答はそのまま反映される
    const pAb = ctrl.inspectCessionProposal(proposal.id);
    ctrl.invalidateCessionProposal(999, 40);
    ctrl.invalidateCessionProposal(0, 40);
    resolveAb(detail);
    await pAb;
    expect(ctrl.cessionPreviewRef.current).toEqual(detail);
    expect(closeModal).toHaveBeenCalledOnce();

    // 2. A(10)・D(40) 間の詳細 GET 保留中に当事勢力 D(40) が消滅 → 旧応答を適用しない
    ctrl.cessionPreviewRef.current = null;
    closeModal.mockClear();
    vi.mocked(ctrl.setCessionConfirm).mockClear();
    const adDetail = { ...detail, id: 202, from_faction_id: 40, to_faction_id: 10 };
    const adProposal = { ...proposal, id: 202, from_faction_id: 40, to_faction_id: 10 };
    const pAd = ctrl.handleRespondCessionDirect(adProposal, true);
    ctrl.invalidateCessionProposal(0, 40);
    resolveAd(adDetail);
    await pAd;
    expect(ctrl.setCessionConfirm).not.toHaveBeenCalled();

    // 3. 当事勢力の消滅でない場合でも本人切替があれば旧応答を適用しない
    ctrl.invalidateCessionProposal(999);
    const guard = new (await import('./useCessionController')).CessionProposalFetchGuard();
    const gen = guard.begin(301, [10, 20]);
    guard.invalidateFaction(40);
    expect(guard.isCurrent(301, gen, [10, 20])).toBe(true);
    guard.invalidateFaction(20);
    expect(guard.isCurrent(301, gen, [10, 20])).toBe(false);
    // 開始時に当事勢力が不明だった要求も、消滅時刻後の応答は拒否し、無関係な勢力だけの応答は許可する
    const genUnknown = guard.begin(302);
    guard.invalidateFaction(50);
    expect(guard.isCurrent(302, genUnknown, [10, 20])).toBe(true);
    expect(guard.isCurrent(302, genUnknown, [10, 50])).toBe(false);
  } finally {
    get.mockRestore();
  }
});
