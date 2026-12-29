import { h, render } from 'preact';
import { api, ApiError } from '../../shared/api';
import { FakeDocument } from '../testFakeDom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { campaignStats, warCount, hasJoinInvitation, pendingDiplomacy, resolveSupport } from '../../shared/diplomacy';
import type { Campaign, DiplomacyState } from '../../shared/protocol';
import { Campaigns, campaignStart, canRequestJoin, ceasefireScope, buildCampaignJoinConfirmMessage, campaignSideMembers, campaignTitle, splitCampaignMembers, worldCampaigns } from './Campaigns';

describe('参戦要請の候補行', () => {
  let container: Element;
  const actor = { id: 1, faction_id: 1, logout_id: 'session' };
  const refresh = vi.fn(() => new Promise<void>(() => {}));
  function mount(merged = false) {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', { confirm: vi.fn(() => true) });
    const root = doc.createElement('div');
    container = root as unknown as Element;
    const campaigns: Campaign[] = [10, 20].map(id => ({
      id, attacker: 1, defender: id, attack_name: '同盟', defense_name: null, started_at: '',
      waiting: [], offers: [],
      members: [1, 2, 3, id].map(fid => ({
        id: fid, name: '国' + fid, attacking: Number(fid !== id), alive: 1,
        leader: fid === id ? id : 1, alliance_id: fid === id ? null : 1,
        joined: Number(fid === 1 || fid === id), captured: 0, lost: 0,
      })),
    }));
    if (merged) {
      const event = { at: null, entrant: null, attack_alliance: 0, defense_alliance: 1, round: 2, peak: 3, world: 0 };
      for (const c of campaigns) c.parent_id = 10;
      campaigns[0].history = [{ ...event, defense_alliance: 0, round: 1 }];
      campaigns[0].group_info = { archived: [], attack_name: '未参戦盟', defense_name: '乙盟', history: [event] };
    }
    const draw = (generation = 1, user = actor) => render(h(Campaigns, {
      actor: user, onRefresh: refresh,
      diplomacy: { campaigns, season_id: 1, map_generation: generation, truces: [], ceasefire_proposals: [],
        alliances: [{ id: 1, name: '同盟', color_id: 1, members: [1, 2, 3] }],
        wars: campaigns.map(c => ({ faction_a: 1, faction_b: c.id, war_id: c.id, started_at: '' })) },
    }), container);
    draw();
    const buttons = () => root.findAll(el => el.tagName === 'BUTTON' && el.textContent.includes('参戦要請'));
    return { root, buttons, draw };
  }
  afterEach(() => {
    render(null, container);
    refresh.mockClear();
    vi.restoreAllMocks();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('統合直後の戦線は親の次数と戦線番号で確認し、元の子IDに要請する', () => {
    const { buttons, root } = mount(true);
    const change = vi.spyOn(api, 'changeCampaign').mockResolvedValue({ ok: true, retry_after_ms: 300000 });
    expect(root.textContent).toContain('国1・国10戦争');
    expect(root.textContent).toContain('第2次国1対乙盟戦争（戦線#20）');
    expect(root.textContent).not.toContain('未参戦盟');
    buttons()[2].click();
    expect(window.confirm).toHaveBeenCalledWith(expect.stringContaining('第2次国1対乙盟戦争（戦線#20）'));
    expect(change.mock.calls[0][0]).toBe(20);
  });

  it('トーストなしで成功と別タブの先行送信を示し、宛先別に再送を解禁する', async () => {
    const { buttons, root, draw } = mount();
    vi.spyOn(api, 'changeCampaign').mockResolvedValueOnce({ ok: true, retry_after_ms: 300000 })
      .mockRejectedValueOnce(new ApiError(429, '要請済み', 'join_request_cooldown', { retry_after_ms: 270000 }));
    buttons()[0].click();
    expect(window.confirm).toHaveBeenCalledWith(expect.stringContaining('「国1・国10戦争」への参戦要請'));
    buttons()[1].click();
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).toContain('参戦要請を送りました');
    expect(root.textContent).toContain('同盟から要請済み');
    expect(root.textContent).toContain('から再送可');
    expect(buttons().map(b => b.disabled)).toEqual([true, true, false, false]);
    await vi.advanceTimersByTimeAsync(270000);
    expect(buttons().map(b => b.disabled)).toEqual([true, false, false, false]);
    await vi.advanceTimersByTimeAsync(30000);
    expect(buttons()[0].disabled).toBe(false);
    draw(2);
    expect(root.textContent).not.toContain('再送できます');
  });

  it('通信断・認証・資格変更を区別し、旧世代や別人の応答を破棄する', async () => {
    const { buttons, root, draw } = mount();
    const send = vi.spyOn(api, 'changeCampaign');
    for (const [error, reason] of [
      [new TypeError('offline'), '送信結果を確認できません'],
      [new ApiError(401, 'expired'), 'ログイン情報'],
      [new ApiError(409, 'stale'), '参戦資格'],
      [new ApiError(429, '一般制限'), '一般制限'],
    ] as const) {
      send.mockRejectedValueOnce(error);
      buttons()[0].click();
      await vi.advanceTimersByTimeAsync(0);
      expect(root.textContent).toContain(reason);
      expect(buttons()[0].disabled).toBe(false);
    }
    expect(refresh).toHaveBeenCalledTimes(2);
    send.mockResolvedValue({ ok: true });
    buttons()[0].click();
    draw(2);
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).not.toContain('送りました');
    buttons()[0].click();
    draw(2, { ...actor, id: 99 });
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).not.toContain('送りました');
  });

  it('送信中の連打を止め、成功・429で全取得せず別宛先と別戦役を操作できる', async () => {
    const { buttons } = mount();
    let finish!: (value: { ok: boolean }) => void;
    const send = vi.spyOn(api, 'changeCampaign')
      .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
      .mockRejectedValueOnce(new ApiError(429, '要請済み', 'join_request_cooldown', { retry_after_ms: 30000 }))
      .mockResolvedValue({ ok: true });
    buttons()[0].click();
    buttons()[0].click();
    await vi.advanceTimersByTimeAsync(0);
    expect(buttons().map(b => b.disabled)).toEqual([true, false, false, false]);
    buttons()[1].click();
    await vi.advanceTimersByTimeAsync(0);
    finish({ ok: true });
    await vi.advanceTimersByTimeAsync(0);
    buttons()[2].click();
    await vi.advanceTimersByTimeAsync(0);
    expect(send.mock.calls.map(([id, action]) => [id, 'recipient' in action && action.recipient]))
      .toEqual([[10, 2], [10, 3], [20, 2]]);
    expect(refresh).not.toHaveBeenCalled();
  });
});

it('旧シーズン番号を日時にせず、開戦履歴か宣戦ペアから復元する', () => {
  const c: Campaign = { id: 5, attacker: 3, defender: 1, started_at: '1',
    attack_name: null, defense_name: null, members: [], waiting: [], offers: [] };
  const at = '2026-12-26T13:45:12.123456789Z';
  const pair = { war_id: 5, faction_a: 1, faction_b: 3, started_at: at };
  expect(campaignStart(c, [{ ...pair, faction_a: 2 }])).toBe('');
  expect(campaignStart(c, [{ ...pair, started_at: '1' }])).toBe('');
  expect(campaignStart(c, [pair])).toBe(at);
  c.history = [{ at, entrant: null, attack_alliance: 0, defense_alliance: 0, round: 1, peak: 2, world: 0 }];
  expect(campaignStart(c, [])).toBe(at);
  expect(campaignStart({ ...c, started_at: '2026-12-25T12:00:00Z' }, [])).toBe('2026-12-25T12:00:00Z');
});

it('侵略側は宣戦国、防衛側は被侵略国を先頭に移し、元の名簿と他の並び順を保つ', () => {
  const members = [1, 2, 3, 4, 5].map(id => ({ id, attacking: Number(id === 2 || id === 5) }));
  expect(campaignSideMembers(members, false, 4).map(m => m.id)).toEqual([4, 1, 3]);
  expect(campaignSideMembers(members, true, 5).map(m => m.id)).toEqual([5, 2]);
  expect(members.map(m => m.id)).toEqual([1, 2, 3, 4, 5]);
});

it('未参戦の候補だけを折りたたみ、参戦後は通常表示に戻す', () => {
  const candidate = { alive: 1, leader: 1, joined: 0 };
  const visible = [{ ...candidate, joined: 1 }, { ...candidate, alive: 0 }, { ...candidate, leader: null }];
  expect(splitCampaignMembers([candidate, ...visible])).toEqual({ visible, candidates: [candidate] });
  candidate.joined = 1;
  expect(splitCampaignMembers([candidate])).toEqual({ visible: [candidate], candidates: [] });
});

it('開戦時の名称を使い、片方が単独から同盟参戦で複数になったときのみ改称する', () => {
  const c: Campaign = {
    id: 1, attacker: 1, defender: 2, attack_name: '甲盟', defense_name: '乙盟', started_at: '',
    members: [1, 2].map(id => ({ id, name: '国' + id, current_name: '改名後', alive: 1,
      joined: 1, attacking: Number(id === 1), leader: id, alliance_id: id, captured: 0, lost: 0 })),
    waiting: [], offers: [],
  };
  const e = { at: null, entrant: null, attack_alliance: 0, defense_alliance: 0, round: 2, peak: 2, world: 0 };
  expect(campaignTitle(c, e).title).toBe('第2次国1・国2戦争');
  expect(campaignTitle(c, { ...e, peak: 6, world: 1 }).title).toBe('第2次国1・国2戦争');
  expect(campaignTitle(c, { ...e, defense_alliance: 1, peak: 4 }).title).toBe('第2次国1対乙盟戦争');
  const big = { ...e, attack_alliance: 1, defense_alliance: 1, peak: 6 };
  expect(campaignTitle(c, big).title).toBe('第2次甲盟対乙盟戦争');
  expect(campaignTitle(c, { ...big, world: 1 }).title).toBe('第2次甲盟対乙盟戦争');
});

it('統合戦争を1件として数え、終了した子戦争の戦績と開戦情報を残す', () => {
  const child = (id: number, target: number): Campaign => ({
    id, parent_id: 1, attacker: 1, defender: target, started_at: '2026-01-0' + id,
    attack_name: null, defense_name: null, offers: [], waiting: [],
    members: [1, target].map(fid => ({ id: fid, name: '国' + fid, alive: 1, joined: 1, leader: fid,
      attacking: Number(fid === 1), alliance_id: null, captured: fid === 1 ? id : 0, lost: fid === 1 ? 0 : id })),
  });
  const first = child(1, 2), second = child(2, 3), third = child(3, 4);
  second.group_info = { archived: [first], attack_name: null, defense_name: '北方連合', history: [] };
  second.members[0].name = '改名後';
  const live = [third, second];
  const wars = live.map(c => ({ war_id: c.id, faction_a: 1, faction_b: c.defender,
    faction_a_captures: 10, started_at: c.started_at }));
  expect(warCount(wars, live)).toBe(1);
  const cards = worldCampaigns(live);
  expect(cards).toHaveLength(1);
  const { campaign, sources } = cards[0];
  expect(sources.map(c => c.defender)).toEqual([2, 3, 4]);
  expect(campaign.started_at).toBe(first.started_at);
  expect(campaign.members).toHaveLength(4);
  expect(campaignTitle(campaign).left).toBe('国1');
  expect(second.members[0].name).toBe('改名後');
  const stats = campaignStats(campaign, wars.map(w => ({ ...w, war_id: campaign.id })));
  expect(stats.attack).toBe(26);
  expect(stats.roster.get(1)?.enemies).toEqual([4, 3]);
  expect(second.members[0].captured).toBe(2);
  expect(second.id).toBe(2);
});

describe('buildCampaignJoinConfirmMessage', () => {
  const baseMembers = [
    { id: 1, name: '宣戦国A', attacking: 1, alive: 1, leader: 1, alliance_id: 10 },
    { id: 2, name: '参戦候補B', attacking: 1, alive: 1, leader: 1, alliance_id: 10 },
    { id: 3, name: '防衛国C', attacking: 0, alive: 1, leader: 3, alliance_id: 20 },
    { id: 4, name: '防衛同盟D', attacking: 0, alive: 1, leader: 3, alliance_id: 20 },
    { id: 5, name: '離脱済み防衛E', attacking: 0, alive: 1, leader: null, alliance_id: null },
  ];

  it('同じ戦線で交戦中の同盟国から、今すぐ任意参戦できる同陣営にだけ要請できる', () => {
    const c: Campaign = {
      id: 1, attacker: 1, defender: 3, attack_name: '同盟', defense_name: null, started_at: '',
      members: baseMembers.map(m => ({ ...m, joined: Number(m.id !== 2), captured: 0, lost: 0 })),
      waiting: [], offers: [],
    };
    const d: DiplomacyState = {
      alliances: [{ id: 10, name: '同盟', members: [1, 2], color_id: 1 }],
      wars: [{ faction_a: 1, faction_b: 3, war_id: 1, started_at: '' }],
      truces: [], ceasefire_proposals: [],
    };
    const [sender, ally] = campaignStats(c, d.wars).members;
    expect(canRequestJoin(c, d, sender, ally)).toBe(true);
    expect(canRequestJoin(c, d, { ...sender, enemies: [] }, ally)).toBe(false);
    expect(canRequestJoin(c, d, { ...sender, attacking: 0 }, ally)).toBe(false);
    expect(canRequestJoin(c, d, { ...sender, alliance_id: null }, ally)).toBe(false);
    c.closed = [[2, 3]];
    d.truces.push({ faction_a: 2, faction_b: 4, remaining_ticks: 1, started_at: '' });
    expect(canRequestJoin(c, d, sender, ally)).toBe(false);
  });

  it('案内資格を残し、停戦と別戦役が解消したら再判定し、受信提案は常に数える', () => {
    const campaign: Campaign = {
      id: 1, attacker: 1, defender: 3, attack_name: null, defense_name: null, started_at: '',
      members: baseMembers.map(m => ({ ...m, joined: Number(m.id !== 2), captured: 0, lost: 0 })),
      waiting: [], offers: [],
    };
    const d: DiplomacyState = {
      campaigns: [campaign], alliances: [{ id: 10, name: '同盟', members: [1, 2], color_id: 1 }],
      wars: [{ faction_a: 2, faction_b: 3, war_id: 9, started_at: '' }],
      truces: [{ faction_a: 2, faction_b: 4, remaining_ticks: 1, started_at: '' }],
      ceasefire_proposals: [],
    };
    expect(hasJoinInvitation(campaign, 2, d)).toBe(true);
    expect(pendingDiplomacy(d, 2).campaigns).toHaveLength(0);
    expect(pendingDiplomacy({ ...d, wars: [] }, 2).campaigns).toHaveLength(1);
    expect(pendingDiplomacy({ ...d, truces: [] }, 2).campaigns).toHaveLength(1);
    campaign.offers.push({ id: 1, from: 3, to: 2 });
    expect(pendingDiplomacy(d, 2).campaigns).toHaveLength(1);
  });

  it('停戦中の防衛同盟がいる場合、すぐ交戦する相手と停戦満了後に交戦し得る相手を分けて表示する', () => {
    const plan = buildCampaignJoinConfirmMessage(baseMembers, 2, {
      wars: [],
      truces: [
        { faction_a: 2, faction_b: 4, remaining_ticks: 5, started_at: '2026-01-01T00:00:00Z' },
        { faction_a: 2, faction_b: 5, remaining_ticks: 5, started_at: '2026-01-01T00:00:00Z' },
      ],
    });
    expect(plan).not.toBeNull();
    expect(plan!.immediate).toEqual(['防衛国C']);
    // 離脱済み (alliance_id == null) の防衛Eは war_wait 対象外のため含めない
    expect(plan!.deferred).toEqual(['防衛同盟D']);
    expect(plan!.message).toContain('すぐ交戦する相手: 防衛国C');
    expect(plan!.message).toContain('停戦満了後に交戦し得る相手: 防衛同盟D');
  });

  it('停戦中の防衛相手がいなければ即時交戦相手のみを表示する', () => {
    const plan = buildCampaignJoinConfirmMessage(baseMembers, 2, {
      wars: [],
      truces: [],
    });
    expect(plan).not.toBeNull();
    expect(plan!.immediate).toEqual(['防衛国C', '防衛同盟D']);
    expect(plan!.deferred).toEqual([]);
    expect(plan!.message).toContain('すぐ交戦する相手: 防衛国C・防衛同盟D');
    expect(plan!.message).not.toContain('停戦満了後');
  });

  it('即時交戦可能な防衛相手がいない場合は null を返す', () => {
    const plan = buildCampaignJoinConfirmMessage(baseMembers, 2, {
      wars: [{ faction_a: 2, faction_b: 3, started_at: '2026-01-01T00:00:00Z' }],
      truces: [{ faction_a: 2, faction_b: 4, remaining_ticks: 3, started_at: '2026-01-01T00:00:00Z' }],
    });
    expect(plan).toBeNull();
  });

  it('課題2・6: current_name を優先し滅亡時は保存名を使い、ID配列を昇順で返す', () => {
    const members = [
      { id: 3, name: '旧防衛C', current_name: '新防衛C', attacking: 0, alive: 1, leader: 3, alliance_id: 20 },
      { id: 4, name: '旧防衛D', current_name: '旧防衛C', attacking: 0, alive: 1, leader: 3, alliance_id: 20 },
      { id: 6, name: '滅亡防衛F', attacking: 0, alive: 0, leader: null, alliance_id: 20 },
    ];
    const plan = buildCampaignJoinConfirmMessage(members, 2, {
      wars: [],
      truces: [{ faction_a: 2, faction_b: 4, remaining_ticks: 2, started_at: '2026-01-01T00:00:00Z' }],
    });
    expect(plan).not.toBeNull();
    expect(plan!.immediate).toEqual(['新防衛C']);
    expect(plan!.immediateIds).toEqual([3]);
    expect(plan!.deferred).toEqual(['旧防衛C']);
    expect(plan!.deferredIds).toEqual([4]);
  });

  it('課題7: 不可侵中の相手しかいない戦役は invitations に含めず、即時交戦先がある相手だけを案内する', () => {
    const campaign: Campaign = {
      id: 1, attacker: 1, defender: 3, attack_name: null, defense_name: null, started_at: '',
      members: baseMembers.map(m => ({ ...m, joined: Number(m.id !== 2), captured: 0, lost: 0 })),
      waiting: [], offers: [],
    };
    const baseDipl: DiplomacyState = {
      campaigns: [campaign],
      alliances: [{ id: 10, name: '同盟', members: [1, 2], color_id: 1 }],
      wars: [],
      truces: [
        { faction_a: 2, faction_b: 3, remaining_ticks: 4, started_at: '' },
        { faction_a: 2, faction_b: 4, remaining_ticks: 4, started_at: '' },
      ],
      ceasefire_proposals: [],
    };
    // 全防衛国と不可侵中なら invitations は空
    expect(resolveSupport(baseDipl, 2)?.invitations ?? []).toEqual([]);
    // 3 だけ即時交戦可能なら 3 だけを案内し、不可侵中の 4 は含めない
    const partialDipl: DiplomacyState = {
      ...baseDipl,
      truces: [{ faction_a: 2, faction_b: 4, remaining_ticks: 4, started_at: '' }],
    };
    expect(resolveSupport(partialDipl, 2)?.invitations).toEqual([3]);
  });

  it('平和解除済み旧宗主国・直接/間接の保護不可侵相手を途中参戦の確認対象から除外する', () => {
    const members = [
      { id: 1, name: '攻撃A', attacking: 1, joined: 1, alive: 1, leader: 1, alliance_id: 10 },
      { id: 2, name: '攻撃同盟B', attacking: 1, joined: 0, alive: 1, leader: 1, alliance_id: 10 },
      { id: 3, name: '保護P', attacking: 0, joined: 1, alive: 1, leader: 3, alliance_id: null },
      { id: 4, name: '解除済み旧宗主S', attacking: 0, joined: 1, alive: 1, leader: 4, alliance_id: null, protectorate_id: 99, protectorate_active: 0 },
      { id: 5, name: '直接保護不可侵D', attacking: 0, joined: 1, alive: 1, leader: 5, alliance_id: null, protectorate_id: 1, protectorate_active: 1 },
      { id: 6, name: '間接不可侵I', attacking: 0, joined: 1, alive: 1, leader: 6, alliance_id: 20, protectorate_id: 2, protectorate_active: 1 },
    ];
    const diplomacy: Pick<DiplomacyState, 'wars' | 'truces' | 'alliances' | 'protectorates'> = {
      wars: [],
      truces: [{ faction_a: 2, faction_b: 4, remaining_ticks: 3, started_at: '' }],
      alliances: [
        { id: 10, name: '攻撃同盟', color_id: 1, members: [1, 2] },
        { id: 20, name: '別同盟', color_id: 2, members: [6, 7] },
      ],
      protectorates: [
        { id: 1, suzerain_faction_id: 2, protectorate_faction_id: 5, created_at: '' },
        { id: 2, suzerain_faction_id: 7, protectorate_faction_id: 2, created_at: '' },
      ],
    };
    const plan = buildCampaignJoinConfirmMessage(members, 2, diplomacy);
    expect(plan).not.toBeNull();
    expect(plan!.immediateIds).toEqual([3]);
    expect(plan!.deferredIds).toEqual([]);
  });
});

it('承認後の任意参戦は対象外とし、署名済みの待機と交戦を分けて示す', () => {
  const scope = (fid: number) => ceasefireScope([[1, 4], [2, 4]], fid, String, [[4, 2]]);
  expect(scope(1)).toContain('1－4（交戦終了）');
  expect(scope(2)).toContain('2－4（待機解除）');
  expect(scope(3)).toContain('自勢力は対象外');
});
