import type { ComponentChildren, VNode } from 'preact';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import type { FactionSummary } from '../../shared/protocol';
import { FactionWarTab, type FactionWarTabProps } from './FactionDiplomacyTabs';

vi.mock('../../shared/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../shared/api')>();
  return {
    ...actual,
    api: {
      ...actual.api,
      proposeCeasefire: vi.fn(),
      cancelCeasefire: vi.fn(),
      respondCeasefire: vi.fn(),
      getCeasefireProposal: vi.fn(),
    },
  };
});

function collectText(node: ComponentChildren): string {
  if (node == null || typeof node === 'boolean') return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(collectText).join('');
  if (typeof node === 'object' && 'props' in node) {
    const vnode = node as VNode<{ children?: ComponentChildren }>;
    if (typeof vnode.type === 'function' && vnode.type.name === 'CeasefireTermsSummary') {
      return collectText((vnode.type as (p: unknown) => ComponentChildren)(vnode.props));
    }
    return collectText(vnode.props.children);
  }
  return '';
}

function findButtons(node: ComponentChildren): Array<VNode<{ disabled?: boolean; onClick?: () => unknown; children?: ComponentChildren }>> {
  const out: Array<VNode<{ disabled?: boolean; onClick?: () => unknown; children?: ComponentChildren }>> = [];
  const walk = (cur: ComponentChildren) => {
    if (cur == null || typeof cur === 'boolean' || typeof cur === 'string' || typeof cur === 'number') {
      return;
    }
    if (Array.isArray(cur)) {
      for (const item of cur) walk(item);
      return;
    }
    if (typeof cur === 'object' && 'type' in cur) {
      const vnode = cur as VNode<{ disabled?: boolean; onClick?: () => unknown; children?: ComponentChildren }>;
      if (vnode.type === 'button') {
        out.push(vnode);
      }
      walk(vnode.props?.children);
    }
  };
  walk(node);
  return out;
}

function createProps(overrides: Partial<FactionWarTabProps> = {}): FactionWarTabProps {
  const f1: FactionSummary = {
    id: 1,
    name: '赤国',
    color_id: 1,
    leader_user_id: 10,
    leader_name: 'L1',
    initial_core_used: 1,
    member_count: 2,
    territory_count: 10,
    core_count: 1,
    join_policy: 0,
    protection_remaining_ticks: 0,
  };
  const f2: FactionSummary = {
    ...f1,
    id: 2,
    name: '青国',
    color_id: 2,
    leader_user_id: 20,
    leader_name: 'L2',
  };
  return {
    actor: { id: 3, faction_id: 1, logout_id: 'session' },
    myFactionId: 1,
    myFactionSummary: f1,
    factionMap: new Map<number, FactionSummary>([
      [1, f1],
      [2, f2],
    ]),
    myWars: [
      {
        faction_a: 1,
        faction_b: 2,
        attacker_faction_id: 1,
        defender_faction_id: 2,
        faction_a_captures: 3,
        faction_b_captures: 1,
        started_at: '2026-12-07T00:00:00Z',
      },
    ],
    myTruces: [],
    incomingProposals: [],
    outgoingProposals: [],
    ceasefireDurationTicks: 10,
    isPhaseLocked: false,
    wsConnected: true,
    busy: false,
    busyRef: { current: false },
    mountedRef: { current: true },
    setBusy: vi.fn(),
    onRefresh: vi.fn().mockResolvedValue(undefined),
    onToast: vi.fn(),
    ...overrides,
  };
}

describe('FactionWarTab', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('承認後は発効までの残り時間を表示し再提案できない', () => {
    const props = createProps();
    props.myWars[0].effective_in = 11;
    const tree = FactionWarTab(props);
    expect(collectText(tree)).toContain('停戦発効まであと 11 Tick');
    expect(collectText(tree)).not.toContain('停戦を提案');
  });

  it.each(['未回答', '再取得失敗', '消滅', '404', '成功'])('対象の解決だけを確定する（%s）', async mode => {
    const props = createProps({
      incomingProposals: [9, 10].map(id => ({
        id, from_faction_id: 2, to_faction_id: 1, created_at: '2026',
      })),
      onCeasefireResponded: vi.fn(),
    });
    if (mode === '成功') vi.mocked(api.respondCeasefire).mockResolvedValueOnce({ ok: true, accepted: true });
    else vi.mocked(api.respondCeasefire).mockRejectedValueOnce(new ApiError(mode === '404' ? 404 : 409, '条件不成立'));
    if (mode === '未回答') vi.mocked(api.getCeasefireProposal).mockResolvedValueOnce(props.incomingProposals[0] as never);
    if (mode === '再取得失敗' || mode === '消滅') {
      vi.mocked(api.getCeasefireProposal).mockRejectedValueOnce(new ApiError(mode === '消滅' ? 404 : 500, '照合'));
    }
    const button = findButtons(FactionWarTab(props)).find(b => collectText(b.props.children) === '停戦を承認');
    await button?.props.onClick?.();
    expect(props.onRefresh).toHaveBeenCalledOnce();
    if (mode === '未回答' || mode === '再取得失敗') expect(props.onCeasefireResponded).not.toHaveBeenCalled();
    else expect(props.onCeasefireResponded).toHaveBeenCalledWith(2, mode === '成功', 9);
  });

  it('回答時に本人の変更を検出したら、停戦提案を解決済みにせず一覧を更新する', async () => {
    const props = createProps({
      incomingProposals: [{
        id: 9, from_faction_id: 2, to_faction_id: 1, expires_in: 2, effective_in: 4,
        created_at: '2026-12-07T01:00:00Z',
      }],
      onCeasefireResponded: vi.fn(),
      onCeasefireAcceptStart: vi.fn(() => 1),
      onCeasefireAcceptCancel: vi.fn(),
    });
    vi.mocked(api.respondCeasefire).mockRejectedValueOnce(new ApiError(409, '本人変更', 'actor_changed'));
    const button = findButtons(FactionWarTab(props)).find(b => collectText(b.props.children) === '停戦を承認');
    await button?.props.onClick?.();
    expect(api.respondCeasefire).toHaveBeenCalledWith(9, true, props.actor, undefined);
    expect(props.onCeasefireResponded).not.toHaveBeenCalled();
    expect(props.onCeasefireAcceptCancel).toHaveBeenCalledWith(1);
    expect(props.onRefresh).toHaveBeenCalledOnce();
    expect(props.busyRef.current).toBe(false);
  });

  it('条件付き停戦の承認時に版情報が欠落していればAPIを呼ばず再確認を促す', async () => {
    vi.stubGlobal('window', { confirm: vi.fn(() => true) });
    try {
      const props = createProps({
        incomingProposals: [{
          id: 12, from_faction_id: 2, to_faction_id: 1, expires_in: 2, effective_in: 4,
          created_at: '2026-12-07T01:00:00Z',
          terms: [{ kind: 'protectorate', suzerain_faction_id: 2, protectorate_faction_id: 1 }],
        }],
      });
      const button = findButtons(FactionWarTab(props)).find(b => collectText(b.props.children) === '停戦を承認');
      await button?.props.onClick?.();
      expect(api.respondCeasefire).not.toHaveBeenCalled();
      expect(props.onToast).toHaveBeenCalledWith(
        expect.stringContaining('版情報を確認できませんでした'),
        'error'
      );
      expect(props.onRefresh).toHaveBeenCalledOnce();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('条件付き停戦の承認時に確認済みIDと版情報を渡す', async () => {
    vi.stubGlobal('window', { confirm: vi.fn(() => true) });
    try {
      vi.mocked(api.respondCeasefire).mockResolvedValueOnce({ ok: true, accepted: true });
      const props = createProps({
        incomingProposals: [{
          id: 12, from_faction_id: 2, to_faction_id: 1, expires_in: 2, effective_in: 4,
          created_at: '2026-12-07T01:00:00Z',
          terms: [{ kind: 'protectorate', suzerain_faction_id: 2, protectorate_faction_id: 1 }],
          terms_version: 'v1:deadbeefcafebabe',
        }],
      });
      const button = findButtons(FactionWarTab(props)).find(b => collectText(b.props.children) === '停戦を承認');
      await button?.props.onClick?.();
      expect(api.respondCeasefire).toHaveBeenCalledWith(12, true, props.actor, {
        proposalId: 12,
        termsVersion: 'v1:deadbeefcafebabe',
      });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('賠償付き停戦提案の金額と方向を表示し、承認時に確認済みIDと版情報を渡す', async () => {
    vi.stubGlobal('window', { confirm: vi.fn(() => true) });
    try {
      vi.mocked(api.respondCeasefire).mockResolvedValueOnce({ ok: true, accepted: true });
      const props = createProps({
        incomingProposals: [{
          id: 15, from_faction_id: 2, to_faction_id: 1, expires_in: 2, effective_in: 4,
          created_at: '2026-12-07T01:00:00Z',
          terms: [{ kind: 'point_transfer', from_faction_id: 1, to_faction_id: 2, amount: 120 }],
          terms_version: 'v1:cafebabedeadbeef',
        }],
      });
      const tree = FactionWarTab(props);
      const rendered = collectText(tree);
      expect(rendered).toContain('120');
      expect(rendered).toContain('提供');
      expect(rendered).toContain('→');
      const button = findButtons(tree).find(b => collectText(b.props.children) === '停戦を承認');
      await button?.props.onClick?.();
      expect(api.respondCeasefire).toHaveBeenCalledWith(15, true, props.actor, {
        proposalId: 15,
        termsVersion: 'v1:cafebabedeadbeef',
      });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('未提案の戦争中勢力には「停戦を提案」ボタンが表示される', () => {
    const tree = FactionWarTab(createProps());
    const buttons = findButtons(tree);
    const labels = buttons.map((b) => collectText(b.props.children));
    expect(labels).toContain('停戦を提案');
    expect(labels).not.toContain('提案を取り下げ');
  });

  it('送信済みの停戦提案がある場合は「提案を取り下げ」ボタンが表示され、クリックで取り下げAPIを呼ぶ', async () => {
    vi.mocked(api.cancelCeasefire).mockResolvedValueOnce({ ok: true });
    const props = createProps({
      outgoingProposals: [
        {
          id: 77,
          expires_in: 42,
          effective_in: 52,
          from_faction_id: 1,
          to_faction_id: 2,
          created_at: '2026-12-07T01:00:00Z',
        },
      ],
    });
    const tree = FactionWarTab(props);
    expect(collectText(tree)).toContain('停戦提案中（回答期限まで 42 Tick ／ 発効まで 52 Tick）');
    const cancelBtn = findButtons(tree).find(
      (b) => collectText(b.props.children) === '提案を取り下げ'
    );
    expect(cancelBtn).toBeDefined();
    expect(cancelBtn?.props.disabled).toBe(false);

    await cancelBtn?.props.onClick?.();

    expect(api.cancelCeasefire).toHaveBeenCalledWith(77, props.actor);
    expect(props.onToast).toHaveBeenCalledWith('停戦提案を取り下げました', 'info');
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
    expect(props.busyRef.current).toBe(false);
  });

  it('取り下げAPIが404で失敗した場合はエラー通知と一覧再取得を行い操作ロックを解除する', async () => {
    vi.mocked(api.cancelCeasefire).mockRejectedValueOnce(
      new ApiError(404, '停戦提案が見つかりません')
    );
    const props = createProps({
      outgoingProposals: [
        {
          id: 77,
          expires_in: 42,
          effective_in: 52,
          from_faction_id: 1,
          to_faction_id: 2,
          created_at: '2026-12-07T01:00:00Z',
        },
      ],
    });
    const tree = FactionWarTab(props);
    const cancelBtn = findButtons(tree).find(
      (b) => collectText(b.props.children) === '提案を取り下げ'
    );
    expect(cancelBtn).toBeDefined();

    await cancelBtn?.props.onClick?.();

    expect(api.cancelCeasefire).toHaveBeenCalledWith(77, props.actor);
    expect(props.onToast).toHaveBeenCalledWith('停戦提案が見つかりません', 'error');
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
    expect(props.busyRef.current).toBe(false);
    expect(props.setBusy).toHaveBeenLastCalledWith(false);
  });

  it('onOpenCeasefireModal 指定時は提案ボタンから条件設定モーダルを起動し、条件付き受信提案で詳細確認・逆提案が表示される', () => {
    const onOpenCeasefireModal = vi.fn();
    const onCounterCeasefire = vi.fn();
    const onInspectCeasefire = vi.fn();
    const onInspectScheduledCeasefire = vi.fn();
    const incoming = {
      id: 12,
      from_faction_id: 2,
      to_faction_id: 1,
      expires_in: 8,
      effective_in: 18,
      created_at: '2026-12-07T01:00:00Z',
      terms: [
        {
          kind: 'cession' as const,
          from_faction_id: 1,
          to_faction_id: 2,
          cell_count: 3,
          core_count: 1,
          bbox: [1, 1, 3, 1] as [number, number, number, number],
        },
      ],
    };
    const props = createProps({
      incomingProposals: [incoming],
      onOpenCeasefireModal,
      onCounterCeasefire,
      onInspectCeasefire,
      onInspectScheduledCeasefire,
    });
    const tree = FactionWarTab(props);
    const text = collectText(tree);
    expect(text).toContain('条件付き');
    expect(text).toContain('3マス割譲');
    const btns = findButtons(tree);
    btns.find((b) => collectText(b.props.children) === '停戦を提案')?.props.onClick?.();
    expect(onOpenCeasefireModal).toHaveBeenCalledWith(2);
    btns.find((b) => collectText(b.props.children) === '詳細・マップ確認')?.props.onClick?.();
    expect(onInspectCeasefire).toHaveBeenCalledWith(12, 2);
    btns.find((b) => collectText(b.props.children) === '条件を変えて逆提案')?.props.onClick?.();
    expect(onCounterCeasefire).toHaveBeenCalledWith(incoming);

    const schedProps = createProps({
      ceasefireSchedules: [
        {
          sender: 1,
          recipient: 2,
          effective_in: 7,
          terms: [{ kind: 'protectorate', suzerain_faction_id: 1, protectorate_faction_id: 2 }],
        },
      ],
      onInspectScheduledCeasefire,
    });
    schedProps.myWars[0].effective_in = 7;
    const schedTree = FactionWarTab(schedProps);
    expect(collectText(schedTree)).toContain('赤国 が 青国 を保護国化');
    findButtons(schedTree)
      .find((b) => collectText(b.props.children) === '条件を確認')
      ?.props.onClick?.();
    expect(onInspectScheduledCeasefire).toHaveBeenCalledWith(2);
  });
});
