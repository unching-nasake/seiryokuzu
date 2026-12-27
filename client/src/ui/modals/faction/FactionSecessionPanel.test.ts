import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import { api, ApiError, isUnknownOutcomeError } from '../../../shared/api';
import {
  beginPendingSecession,
  clearPendingSecession,
  confirmPendingSecessionByEvent,
  findMatchingSecededFaction,
} from '../../../shared/secessionOutcome';
import { pickDistinctColorId, type SecessionPreview } from '../../../shared/protocol';
import { FakeDocument } from '../../testFakeDom';
import {
  confirmedSecession,
  confirmedSecessionCost,
  FactionSecessionPanel,
} from './FactionSecessionPanel';

type AnyFakeEl = {
  nodeType: number;
  tagName?: string;
  value?: string;
  getAttribute?: (name: string) => string | null;
  childNodes?: AnyFakeEl[];
  listeners?: Map<string, Array<(ev: unknown) => void>>;
};

function dispatchFake(el: AnyFakeEl & { l?: Record<string, (ev: unknown) => void> }, type: string): void {
  const ev = {
    type,
    bubbles: true,
    target: el,
    currentTarget: el,
    defaultPrevented: false,
    propagationStopped: false,
    preventDefault() { ev.defaultPrevented = true; },
    stopPropagation() { ev.propagationStopped = true; },
  };
  const capType = type[0].toUpperCase() + type.slice(1);
  const listeners = el.listeners?.get(type) ?? el.listeners?.get(capType) ?? [];
  if (listeners.length > 0) {
    for (const cb of listeners) {
      cb.call(el, { ...ev, type: el.listeners?.has(type) ? type : capType });
    }
    return;
  }
  el.l?.[type]?.(ev);
  el.l?.[capType]?.({ ...ev, type: capType });
}

function findElement(node: AnyFakeEl, pred: (el: AnyFakeEl) => boolean): AnyFakeEl | null {
  if (node.nodeType === 1 && node.tagName && pred(node)) return node;
  for (const child of node.childNodes ?? []) {
    const found = findElement(child, pred);
    if (found) return found;
  }
  return null;
}

const findById = (doc: FakeDocument, id: string) =>
  findElement(doc.body as unknown as AnyFakeEl, (el) => el.getAttribute?.('id') === id);

const findByTag = (doc: FakeDocument, tag: string) =>
  findElement(doc.body as unknown as AnyFakeEl, (el) => el.tagName === tag.toUpperCase());

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const basePreview = (overrides: Partial<SecessionPreview> = {}): SecessionPreview =>
  ({
    largest_cluster: 120,
    membership_ticks: 40,
    ap: 600,
    secession_min_cluster: 100,
    secession_min_ticks: 30,
    secession_ap_cost: 500,
    is_leader: false,
    secedable_cells: 120,
    secession_min_pct: 50,
    secession_max_pct: 50,
    estimated_min_secede_cells: 60,
    estimated_max_secede_cells: 60,
    fixed_core_count: 1,
    random_core_candidate_count: 10,
    protected_third_party_core_count: 0,
    max_cluster_random_candidates: 10,
    origin_remaining_territory: 60,
    origin_remaining_cores: 1,
    origin_had_cores: true,
    origin_would_extinct: false,
    cooldown_remaining_ticks: 0,
    can_secede: true,
    block_reason: null,
    confirmation_token: 'tok-1',
    ...overrides,
  }) as SecessionPreview;

it('更新中・独立不可・確認トークン欠落のプレビューでは実行できず、0 APの確認は有効', () => {
  const preview = {
    can_secede: true,
    secession_ap_cost: 0,
    confirmation_token: 'tok-1',
  } as SecessionPreview;
  expect(confirmedSecessionCost(null, false)).toBeNull();
  expect(confirmedSecessionCost(preview, true)).toBeNull();
  expect(confirmedSecessionCost({ ...preview, can_secede: false }, false)).toBeNull();
  expect(confirmedSecessionCost({ ...preview, confirmation_token: '' }, false)).toBeNull();
  expect(confirmedSecessionCost(preview, false)).toBe(0);
  expect(confirmedSecession(preview, false)).toEqual({
    apCost: 0,
    confirmationToken: 'tok-1',
  });
});

it('応答喪失エラー判定は通信断・タイムアウト・502/503/504 のみ対象にする', () => {
  expect(isUnknownOutcomeError(new ApiError(0, 'timeout'))).toBe(true);
  expect(isUnknownOutcomeError(new ApiError(502, 'bad gateway'))).toBe(true);
  expect(isUnknownOutcomeError(new TypeError('Failed to fetch'))).toBe(true);
  expect(isUnknownOutcomeError(new ApiError(409, 'conflict'))).toBe(false);
  expect(isUnknownOutcomeError(new ApiError(400, 'bad request'))).toBe(false);
});

it('他勢力への移籍や別ユーザーでは独立成立と誤認せず、本人の新勢力一致時のみ特定する', () => {
  const attempt = beginPendingSecession({
    userId: 10,
    originFactionId: 1,
    name: '独立軍',
    colorId: 7,
  });
  try {
    expect(
      findMatchingSecededFaction(
        attempt,
        { id: 10, faction_id: 2 } as never,
        [{ id: 2, name: '別勢力', color_id: 7, leader_user_id: 99 } as never]
      )
    ).toBeNull();
    expect(
      findMatchingSecededFaction(
        attempt,
        { id: 10, faction_id: 3 } as never,
        [{ id: 3, name: '独立軍', color_id: 7, leader_user_id: 10 } as never]
      )
    ).toMatchObject({ id: 3, name: '独立軍' });
  } finally {
    clearPendingSecession(attempt);
  }
});

it('同じ一時世代でも別盤面のWS・所属・勢力一覧は独立成立の根拠にしない', () => {
  const attempt = beginPendingSecession({
    boardId: '1:7', generation: '1:0', userId: 10, originFactionId: 1, name: '新国', colorId: 7,
  });
  try {
    expect(confirmPendingSecessionByEvent({
      boardId: '1:8', generation: '1:0', factionId: 3, leaderUserId: 10, originFactionId: 1, name: '新国', colorId: 7,
    })).toBeNull();
    for (const [profile, list] of [['1:8', '1:7'], ['1:7', '1:8']]) {
      expect(findMatchingSecededFaction(attempt,
        { id: 10, faction_id: 3, board_id: profile } as never,
        [{ id: 3, name: '新国', color_id: 7, leader_user_id: 10, board_id: list } as never]
      )).toBeNull();
    }
  } finally {
    clearPendingSecession(attempt);
  }
});

it('応答喪失時に WS 先着・WS 未着・不成立対照を正しく照合し、POST を自動再送しない', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const runCase = async (mode: 'ws_first' | 'ws_missing_ok' | 'ws_missing_failed', response?: Response) => {
    const toasts: Array<[string, string | undefined]> = [];
    const onClose = vi.fn();
    const onRefresh = vi.fn(async () => {});
    vi.spyOn(api, 'getSecessionPreview').mockResolvedValue({ ...basePreview(), board_generation: '1:2', board_id: '1:7' });
    let rejectPost!: (err: unknown) => void;
    let deliver!: (r: Response) => void;
    vi.stubGlobal('fetch', () => new Promise<Response>(resolve => { deliver = resolve; }));
    const secedeSpy = vi.spyOn(api, 'secedeFromFaction');
    if (!response) secedeSpy.mockImplementation(() => new Promise((_res, rej) => { rejectPost = rej; }));
    vi.spyOn(api, 'getMe').mockResolvedValue({
      id: 10,
      season_id: 1, map_generation: 0, board_id: '1:7', faction_id: mode === 'ws_missing_failed' ? 1 : 9,
    } as never);
    const expectedColorId = pickDistinctColorId(new Set([1]));
    vi.spyOn(api, 'listFactions').mockResolvedValue(
      mode === 'ws_missing_failed'
        ? []
        : Object.assign([{ id: 9, board_id: '1:7', name: '新独立軍', color_id: expectedColorId, leader_user_id: 10 }], { boardGeneration: '1:2' }) as never
    );

    await act(async () => {
      render(
        h(FactionSecessionPanel, {
          userId: 10,
          myFactionId: 1,
          factions: [{ id: 1, name: '元勢力', color_id: 1, leader_user_id: 1 } as never],
          refreshSeq: 0,
          maxNameLen: 12,
          isPhaseLocked: false,
          busy: false,
          busyRef: { current: false },
          mountedRef: { current: true },
          setBusy: vi.fn(),
          onClose,
          onRefresh,
          onToast: (msg, kind) => toasts.push([msg, kind]),
        }),
        root
      );
    });

    const input = findById(doc, 'secede-faction-name')!;
    await act(async () => {
      input.value = '新独立軍';
      dispatchFake(input, 'input');
    });
    const form = findByTag(doc, 'form')!;
    await act(async () => {
      dispatchFake(form, 'submit');
    });
    if (mode === 'ws_first') {
      confirmPendingSecessionByEvent({
        generation: '1:0', boardId: '1:7', factionId: 9,
        leaderUserId: 10,
        originFactionId: 1,
        name: '新独立軍',
        colorId: expectedColorId,
        secededCells: 60,
        coreCount: 5,
        originExtinct: false,
      });
    }
    await act(async () => {
      if (response) deliver(response);
      else rejectPost(new ApiError(0, '通信がタイムアウトしました'));
      for (let i = 0; i < 10; i += 1) {
        await Promise.resolve();
      }
    });

    await vi.waitFor(() => expect(toasts.some(([, k]) => k === 'success' || k === 'error')).toBe(true));
    expect(secedeSpy).toHaveBeenCalledTimes(1);
    const successToasts = toasts.filter(([, k]) => k === 'success');
    const errorToasts = toasts.filter(([, k]) => k === 'error');
    if (mode === 'ws_missing_failed') {
      expect(successToasts).toHaveLength(0);
      expect(errorToasts.length).toBe(1);
      expect(onClose).not.toHaveBeenCalled();
    } else {
      expect(successToasts).toHaveLength(1);
      expect(errorToasts).toHaveLength(0);
      expect(onClose).toHaveBeenCalledTimes(1);
    }
    render(null, root);
    vi.restoreAllMocks();
  };

  await runCase('ws_first');
  await runCase('ws_missing_ok');
  await runCase('ws_missing_failed');
  for (const status of [408, 499, 201, 204]) await runCase('ws_missing_ok', new Response(null, { status }));
  await runCase('ws_missing_ok', Response.json({}, { status: 201 }));
  await runCase('ws_missing_ok', new Response('{', { status: 201 }));
  vi.unstubAllGlobals();
});

it('設立インターバル解除(refreshSeq更新)でプレビューを再取得し、名前と色の入力を維持する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const previewSpy = vi
    .spyOn(api, 'getSecessionPreview')
    .mockResolvedValueOnce(
      basePreview({
        can_secede: false,
        cooldown_remaining_ticks: 5,
        block_reason: '勢力設立・分離独立のインターバル中のため、あと5 Tick お待ちください',
      })
    )
    .mockResolvedValueOnce(basePreview({ can_secede: true, cooldown_remaining_ticks: 0 }));

  const draw = (refreshSeq: number) =>
    act(async () => {
      render(
        h(FactionSecessionPanel, {
          userId: 10,
          myFactionId: 1,
          factions: [{ id: 1, name: '元勢力', color_id: 1, leader_user_id: 1 } as never],
          refreshSeq,
          maxNameLen: 12,
          isPhaseLocked: false,
          busy: false,
          busyRef: { current: false },
          mountedRef: { current: true },
          setBusy: vi.fn(),
          onClose: vi.fn(),
          onRefresh: async () => {},
          onToast: vi.fn(),
        }),
        root
      );
    });

  await draw(0);
  expect(doc.body.textContent).toContain('あと5 Tick');
  await draw(1);
  expect(previewSpy).toHaveBeenCalledTimes(2);
  expect(doc.body.textContent).not.toContain('あと5 Tick');
  const input = findById(doc, 'secede-faction-name')!;
  expect(input).toBeTruthy();
  await act(async () => {
    input.value = '保持名前';
    dispatchFake(input, 'input');
  });
  previewSpy.mockResolvedValueOnce(basePreview({ can_secede: true, cooldown_remaining_ticks: 0 }));
  await draw(2);
  expect(findById(doc, 'secede-faction-name')?.value).toBe('保持名前');
  render(null, root);
});

it('上限5でサロゲートペア含む『𠮷野家本店』が5文字として通り、6文字は拒否される', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  vi.spyOn(api, 'getSecessionPreview').mockResolvedValue(basePreview());
  const secedeSpy = vi.spyOn(api, 'secedeFromFaction').mockResolvedValue({
    id: 9,
    name: '𠮷野家本店',
    color_id: 2,
    origin_faction_id: 1,
    seceded_cells: 60,
    core_count: 5,
    fixed_core_count: 1,
    random_core_count: 4,
    origin_extinct: false,
    war_declared: true,
  });

  await act(async () => {
    render(
      h(FactionSecessionPanel, {
        userId: 10,
        myFactionId: 1,
        factions: [{ id: 1, name: '元勢力', color_id: 1, leader_user_id: 1 } as never],
        refreshSeq: 0,
        maxNameLen: 5,
        isPhaseLocked: false,
        busy: false,
        busyRef: { current: false },
        mountedRef: { current: true },
        setBusy: vi.fn(),
        onClose: vi.fn(),
        onRefresh: async () => {},
        onToast: vi.fn(),
      }),
      root
    );
  });

  const input = findById(doc, 'secede-faction-name')!;
  expect(input.getAttribute?.('maxLength') ?? null).toBeNull();
  expect(input.getAttribute?.('maxlength') ?? null).toBeNull();

  // 5文字（UTF-16 では 6 コードユニット）
  await act(async () => {
    input.value = '  𠮷野家本店  ';
    dispatchFake(input, 'input');
  });
  expect(doc.body.textContent).toContain('5 / 5');
  expect(doc.body.textContent).not.toContain('勢力名は1〜5文字で入力してください');

  const form = findByTag(doc, 'form')!;
  await act(async () => {
    dispatchFake(form, 'submit');
  });
  expect(secedeSpy).toHaveBeenCalledTimes(1);
  expect(secedeSpy.mock.calls[0][1]).toBe('𠮷野家本店');

  // 6文字はエラー表示かつ送信しない
  secedeSpy.mockClear();
  await act(async () => {
    input.value = '𠮷野家本店街';
    dispatchFake(input, 'input');
  });
  expect(doc.body.textContent).toContain('6 / 5');
  expect(doc.body.textContent).toContain('勢力名は1〜5文字で入力してください');
  await act(async () => {
    dispatchFake(form, 'submit');
  });
  expect(secedeSpy).not.toHaveBeenCalled();
  render(null, root);
});
