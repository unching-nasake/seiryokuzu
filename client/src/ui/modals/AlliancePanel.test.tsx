import { render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import type { DiplomacyState } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement } from '../testFakeDom';
import { filterDiplomacyWithoutFaction } from '../hooks/serverEvent/helpers';
import { AlliancePanel } from './AlliancePanel';

let root: FakeHTMLElement;
beforeEach(() => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  root = doc.createElement('div');
});
afterEach(() => {
  render(null, root as unknown as Element);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const alliance = { id: 1, name: 'X', members: [1, 2], color_id: 0 };
function show(fid: number, manage: boolean, state: Partial<DiplomacyState>, maxNameLen?: number) {
  const factions = [1, 2, 3, 4].map(id => ({
    id, name: `勢力${id}`, color_id: id, leader_user_id: id, leader_name: '主',
    initial_core_used: 0, territory_count: 1, core_count: 1, member_count: 1,
  }));
  render(<AlliancePanel maxNameLen={maxNameLen} fid={fid} manage={manage} locked={false} factions={factions}
    diplomacy={{ alliances: [alliance], wars: [], truces: [], ceasefire_proposals: [], ...state }}
    onRefresh={async () => {}} onToast={vi.fn()} />, root as unknown as Element);
}

it('設立フォームだけを初期状態で折りたたみ、加盟申請と待ち時間は外に表示する', () => {
  show(3, true, { alliance_rejoin_remaining_ticks: 5 });
  const [details] = root.findAll(el => el.tagName === 'DETAILS');
  expect(details.getAttribute('open')).toBeNull();
  expect(details.findAll(el => el.tagName === 'SUMMARY')[0].textContent).toBe('同盟を設立');
  expect(details.textContent).toContain('同盟名');
  expect(details.textContent).toContain('同盟色');
  expect(details.textContent).toContain('設立する');
  for (const text of ['同盟への加盟申請', 'あと5 Tick']) {
    expect(root.textContent).toContain(text);
    expect(details.textContent).not.toContain(text);
  }
});

it('使用済みの色を避けて最初の空き色を選択する', () => {
  show(3, true, {});
  const selected = root.findAll(el => el.getAttribute('aria-pressed') === 'true');
  expect(selected.map(el => el.getAttribute('aria-label'))).toEqual(['同盟色 #1']);
});

it('一般メンバーは受信・送信した招待を閲覧でき、操作はできない', () => {
  const state = { alliance_invites: [{ id: 1, alliance_id: 1, faction_id: 3 }] };
  show(3, false, state);
  expect(root.textContent).toContain('からの同盟招待');
  expect(root.textContent).not.toContain('加盟する');
  show(2, false, state);
  expect(root.textContent).toContain('勢力3 に招待中');
  expect(root.textContent).not.toContain('取消');
});

it('外交一覧が先に更新されたら招待の未取得勢力を番号で表示する', () => {
  const state = {
    alliances: [{ ...alliance, members: [1, 5] }],
    alliance_invites: [{ id: 1, alliance_id: 1, faction_id: 6 }],
  };
  show(6, true, state);
  expect(root.textContent).toContain('勢力1・勢力 #5');
  show(1, true, state);
  expect(root.textContent).toContain('勢力 #6 に招待中');
});

it('盟主委譲・除名の確認でも勢力一覧にない対象の番号を示す', () => {
  const confirm = vi.fn(() => false);
  vi.stubGlobal('window', { confirm });
  show(1, true, { alliances: [{ ...alliance, members: [1, 5], member_seats: [11, 55] }] });
  for (const label of ['盟主を委譲', '除名']) {
    root.findButtons().find(b => b.textContent === label)!.click();
    expect(confirm).toHaveBeenLastCalledWith(expect.stringContaining('勢力 #5'));
  }
});

it('同盟員と交戦中の勢力を候補から除き、未処理10件で招待を止める', () => {
  show(1, true, { wars: [{ faction_a: 2, faction_b: 3, started_at: '' }] });
  const options = root.findAll(el => el.tagName === 'OPTION').map(el => el.textContent);
  expect(options).toContain('勢力4');
  expect(options).not.toContain('勢力3');
  show(1, true, { alliance_invites: Array.from({ length: 10 }, (_, id) => ({ id, alliance_id: 1, faction_id: id + 5 })) });
  expect(root.findAll(el => el.tagName === 'SELECT')[0].disabled).toBe(true);
  expect(root.textContent).toContain('残り0件');
});

it.each([
  { mode: '設立', fid: 3, button: '設立する' },
  { mode: '改名', fid: 1, button: '変更を保存' },
])('「$mode」で同盟名の上限・重複を検証し、前後の空白を除いたコードポイント数で判定する', async ({ fid, button }) => {
  const send = vi.spyOn(api, 'changeAlliance').mockResolvedValue({ ok: true });
  const state = { alliances: [alliance, { ...alliance, id: 2, members: [4], name: '既存', color_id: 2 }] };
  show(fid, true, state);
  const input = root.findAll(el => el.tagName === 'INPUT')[0];
  const label = root.findAll(el => el.tagName === 'LABEL')[0];
  const save = root.findButtons().find(b => b.textContent === button)!;
  const counter = () => root.findAll(el => el.className.includes('char-counter'))[0].textContent;
  expect(label.textContent).toBe('同盟名');
  expect(input.getAttribute('id')).toBeTruthy();
  expect(label.getAttribute('for')).toBe(input.getAttribute('id'));
  expect(input.getAttribute('maxLength')).toBeNull();
  expect(counter()).toBe(fid === 3 ? '0文字' : '1文字');
  expect(input.getAttribute('aria-invalid')).toBe('false');
  expect(input.getAttribute('aria-describedby')).toBeNull();
  expect(save.disabled).toBe(true);

  show(fid, true, state, 2);
  act(() => input.triggerInput(' 　'));
  expect(save.disabled).toBe(true);
  for (const [value, reason] of [[' 既存 ', '使用中'], [' 𠮷野山　', '2文字以内']]) {
    act(() => input.triggerInput(value));
    expect(input.value).toBe(value);
    expect(input.getAttribute('aria-invalid')).toBe('true');
    const error = root.findAll(el => el.className === 'form-error')[0];
    expect(error.textContent).toContain(reason);
    expect(input.getAttribute('aria-describedby')).toBe(error.getAttribute('id'));
    expect(save.disabled).toBe(true);
    save.click();
  }
  expect(send).not.toHaveBeenCalled();
  expect(counter()).toBe('3 / 2文字');
  show(fid, true, state, 3);
  expect(counter()).toBe('3 / 3文字');
  expect(input.getAttribute('aria-invalid')).toBe('false');
  expect(input.getAttribute('aria-describedby')).toBeNull();
  expect(save.disabled).toBe(false);
  await act(async () => { save.click(); });
  expect(send.mock.calls[0][0]).toEqual(fid === 3
    ? { action: 'create', name: '𠮷野山', color_id: 1 }
    : { action: 'update', alliance_id: 1, name: '𠮷野山', expected_name: 'X' });
});

it('上限引き下げ後も同盟色だけの変更では名前を送らない', async () => {
  const send = vi.spyOn(api, 'changeAlliance').mockResolvedValue({ ok: true });
  show(1, true, { alliances: [{ ...alliance, name: '旧同盟' }] }, 2);
  act(() => root.findButtons().find(b => b.getAttribute('aria-label') === '同盟色 #1')!.click());
  await act(async () => { root.findButtons().find(b => b.textContent === '変更を保存')!.click(); });
  expect(send.mock.calls[0][0]).toEqual({
    action: 'update', alliance_id: 1, color_id: 1, expected_color_id: 0,
  });
});

const pending = { alliance_generation: 'g', alliance_requests: [{ id: 7, alliance_id: 1, faction_id: 3 }] };
const button = (name: string) => root.findAll(el => el.tagName === 'BUTTON' && el.textContent === name)[0];

it('申請元と現盟主だけが申請を確認し、役職で操作を制限する', () => {
  show(3, false, pending);
  expect(root.textContent).toContain('X に申請中');
  expect(button('取り下げ')).toBeUndefined();
  show(3, true, pending);
  expect(button('取り下げ').disabled).toBe(false);
  show(2, true, pending);
  expect(root.textContent).not.toContain('加盟申請');
  show(1, false, pending);
  expect(root.textContent).toContain('加盟申請');
  expect(button('承認')).toBeUndefined();
  show(1, true, pending);
  expect(button('承認').disabled).toBe(false);
  expect(root.findAll(el => el.tagName === 'OPTION').map(el => el.textContent)).not.toContain('勢力3');
});

it('満員・交戦中は承認だけを止め、却下は可能', () => {
  show(1, true, { ...pending, alliance_max_members: 2 });
  expect(button('承認').disabled).toBe(true);
  expect(button('却下').disabled).toBe(false);
  show(1, true, { ...pending, wars: [{ faction_a: 2, faction_b: 3, started_at: '' }] });
  expect(root.textContent).toContain('同盟員と交戦中');
  expect(button('承認').disabled).toBe(true);
  expect(button('却下').disabled).toBe(false);
});

it('交差招待は承諾へ案内し、招待がなくなれば盤面世代付きで申請できる', async () => {
  const change = vi.spyOn(api, 'changeAlliance').mockResolvedValue({ ok: true });
  vi.stubGlobal('window', { confirm: () => true });
  show(3, true, { alliance_generation: 'g', alliance_invites: pending.alliance_requests });
  root.findAll(el => el.tagName === 'SELECT')[0].triggerInput('1');
  await Promise.resolve();
  expect(root.textContent).toContain('招待から加盟');
  expect(button('加盟申請').disabled).toBe(true);
  show(3, true, { alliance_generation: 'g' });
  button('加盟申請').click();
  expect(change).toHaveBeenCalledWith({ action: 'apply', alliance_id: 1 }, expect.objectContaining({ faction_id: 3 }), 'g');
  await Promise.resolve();
  await Promise.resolve();
});

it('保護国を候補から除外し既存招待では辞退だけを許可する', async () => {
  const protectorates = [{ id: 1, suzerain_faction_id: 1, protectorate_faction_id: 3, created_at: '' }];
  show(1, true, { protectorates });
  const options = root.findAll(el => el.tagName === 'OPTION').map(el => el.textContent);
  expect(options).not.toContain('勢力3');
  expect(options).toContain('勢力4');
  const alliance_invites = [{ id: 1, alliance_id: 1, faction_id: 3 }];
  show(3, true, { protectorates, alliance_invites });
  expect(root.textContent).toContain('保護国となっている勢力は同盟に加盟・設立できません');
  expect(root.findButtons().some(b => b.textContent === '加盟する')).toBe(false);
  expect(root.findButtons().find(b => b.textContent === '設立する')!.disabled).toBe(true);
  const change = vi.spyOn(api, 'changeAlliance').mockResolvedValue({ ok: true });
  await act(async () => { root.findButtons().find(b => b.textContent === '辞退')!.click(); });
  expect(change.mock.calls[0][0]).toEqual({ action: 'respond', invite_id: 1, accept: false });
  show(3, true, { alliance_invites });
  expect(root.findButtons().some(b => b.textContent === '加盟する')).toBe(true);
});

it('委譲・除名・自主脱退で確認時の加盟席IDを送信する', async () => {
  const send = vi.spyOn(api, 'changeAlliance').mockResolvedValue({ ok: true });
  vi.stubGlobal('window', { confirm: () => true });
  show(1, true, {
    alliances: [{ ...alliance, members: [1, 2], member_seats: [101, 202] }],
    alliance_generation: 'g1',
  });
  await act(async () => {
    root.findButtons().find(b => b.textContent === '盟主を委譲')!.click();
    await Promise.resolve();
    await Promise.resolve();
  });
  expect(send).toHaveBeenLastCalledWith(
    { action: 'transfer', alliance_id: 1, faction_id: 2, expected_member_id: 101, expected_target_member_id: 202 },
    expect.objectContaining({ faction_id: 1 }),
    'g1'
  );
  await act(async () => {
    root.findButtons().find(b => b.textContent === '除名')!.click();
    await Promise.resolve();
    await Promise.resolve();
  });
  expect(send).toHaveBeenLastCalledWith(
    { action: 'remove', alliance_id: 1, faction_id: 2, expected_member_id: 101, expected_target_member_id: 202 },
    expect.objectContaining({ faction_id: 1 }),
    'g1'
  );
  await act(async () => {
    root.findButtons().find(b => b.textContent === '同盟を脱退')!.click();
    await Promise.resolve();
    await Promise.resolve();
  });
  expect(send).toHaveBeenLastCalledWith(
    { action: 'leave', alliance_id: 1, expected_member_id: 101 },
    expect.objectContaining({ faction_id: 1 }),
    'g1'
  );
});

it('保護国を含む両方向の交戦を招待・申請・承認・受諾で統一判定し、辞退・却下は許可する', () => {
  // 方向1: 宗主国3 の保護国4 が 同盟員2 と交戦中
  const dir1 = {
    alliances: [{ ...alliance, members: [1, 2] }],
    protectorates: [{ id: 1, suzerain_faction_id: 3, protectorate_faction_id: 4, created_at: '' }],
    wars: [{ faction_a: 2, faction_b: 4, started_at: '' }],
    alliance_invites: [{ id: 10, alliance_id: 1, faction_id: 3 }],
    alliance_requests: [{ id: 20, alliance_id: 1, faction_id: 3 }],
    alliance_generation: 'g',
  };
  show(1, true, dir1);
  expect(root.findAll(el => el.tagName === 'OPTION').map(el => el.textContent)).not.toContain('勢力3');
  expect(root.findButtons().find(b => b.textContent === '承認')!.disabled).toBe(true);
  expect(root.findButtons().find(b => b.textContent === '却下')!.disabled).toBe(false);
  show(3, true, dir1);
  expect(root.textContent).toContain('保護国と交戦中の勢力が関係する同盟には参加できません');
  expect(root.findButtons().find(b => b.textContent === '加盟する')!.disabled).toBe(true);
  expect(root.findButtons().find(b => b.textContent === '辞退')!.disabled).toBe(false);
  expect(root.findButtons().find(b => b.textContent === '取り下げ')!.disabled).toBe(false);
  show(3, true, { ...dir1, alliance_invites: [], alliance_requests: [] });
  expect(root.findButtons().find(b => b.textContent === '加盟申請')!.disabled).toBe(true);

  // 方向2: 同盟員2 の保護国4 が 申請者3 と交戦中
  const dir2 = {
    alliances: [{ ...alliance, members: [1, 2] }],
    protectorates: [{ id: 2, suzerain_faction_id: 2, protectorate_faction_id: 4, created_at: '' }],
    wars: [{ faction_a: 3, faction_b: 4, started_at: '' }],
    alliance_invites: [{ id: 11, alliance_id: 1, faction_id: 3 }],
    alliance_requests: [{ id: 21, alliance_id: 1, faction_id: 3 }],
    alliance_generation: 'g',
  };
  show(1, true, dir2);
  expect(root.findAll(el => el.tagName === 'OPTION').map(el => el.textContent)).not.toContain('勢力3');
  expect(root.findButtons().find(b => b.textContent === '承認')!.disabled).toBe(true);
  expect(root.findButtons().find(b => b.textContent === '却下')!.disabled).toBe(false);
  show(3, true, dir2);
  expect(root.textContent).toContain('保護国と交戦中の勢力が関係する同盟には参加できません');
  expect(root.findButtons().find(b => b.textContent === '加盟する')!.disabled).toBe(true);
  expect(root.findButtons().find(b => b.textContent === '辞退')!.disabled).toBe(false);
});

it.each([1, 2])('勢力%dの消滅直後も残存席で操作する', async removed => {
  const send = vi.spyOn(api, 'changeAlliance').mockResolvedValue({ ok: true });
  vi.stubGlobal('window', { confirm: () => true });
  const d = filterDiplomacyWithoutFaction({
    alliances: [{ ...alliance, members: [1, 2, 3], member_seats: [11, 22, 33] }],
    alliance_generation: 'g', wars: [], truces: [], ceasefire_proposals: [],
  }, removed);
  const fid = removed === 1 ? 2 : 1;
  show(fid, true, d);
  for (const label of ['盟主を委譲', '除名', '同盟を脱退', '同盟を解散']) {
    await act(async () => {
      root.findButtons().find(b => b.textContent === label)!.click();
      await send.mock.results.at(-1)?.value;
      await Promise.resolve();
    });
  }
  expect(send.mock.calls.map(([a]) => a)).toEqual([
    { action: 'transfer', alliance_id: 1, faction_id: 3, expected_member_id: fid * 11, expected_target_member_id: 33 },
    { action: 'remove', alliance_id: 1, faction_id: 3, expected_member_id: fid * 11, expected_target_member_id: 33 },
    { action: 'leave', alliance_id: 1, expected_member_id: fid * 11 },
    { action: 'disband', alliance_id: 1, expected_member_id: fid * 11 },
  ]);
  show(fid, true, { alliances: [{ ...alliance, members: [fid, 3], member_seats: [11] }] });
  expect(root.findButtons().find(b => b.textContent === '除名')!.disabled).toBe(true);
});

it('承認確定後の一覧失敗では承認を繰り返さず再取得する', async () => {
  const post = vi.spyOn(api, 'changeAlliance').mockResolvedValue({ ok: true });
  const refresh = vi.fn().mockRejectedValueOnce(new Error('503')).mockResolvedValue(undefined);
  const toast = vi.fn();
  const showPending = () => render(<AlliancePanel fid={1} manage locked={false} factions={[]}
    diplomacy={{ alliances: [alliance], wars: [], truces: [], ceasefire_proposals: [],
      alliance_generation: 'g', alliance_requests: [{ id: 2, alliance_id: 1, faction_id: 3 }] }}
    onRefresh={refresh} onToast={toast} />, root as unknown as Element);
  showPending();
  await act(async () => {
    root.findButtons().find(b => b.textContent === '承認')!.click();
    await post.mock.results[0].value;
    await refresh.mock.results[0].value.catch(() => {});
  });
  expect(toast).toHaveBeenCalledWith('加盟申請を承認しました', 'success');
  expect(root.textContent).toContain('一覧を更新できませんでした');
  showPending();
  expect(root.findButtons().some(b => ['承認', '却下'].includes(b.textContent))).toBe(false);
  await act(async () => {
    root.findButtons().find(b => b.textContent === '一覧を再取得')!.click();
    await refresh.mock.results[1].value;
  });
  expect(refresh).toHaveBeenNthCalledWith(1, { id: 2, generation: 'g' });
  expect(post).toHaveBeenCalledTimes(1);
  expect(refresh).toHaveBeenCalledTimes(2);
  expect(root.textContent).not.toContain('一覧を更新できませんでした');
});

it('承認POSTの拒否時は未確定の申請を残す', async () => {
  const post = vi.spyOn(api, 'changeAlliance').mockRejectedValue(new Error('拒否'));
  show(1, true, { alliance_generation: 'g', alliance_requests: [{ id: 2, alliance_id: 1, faction_id: 3 }] });
  await act(async () => {
    root.findButtons().find(b => b.textContent === '承認')!.click();
    await post.mock.results[0].value.catch(() => {});
  });
  expect(root.findButtons().some(b => b.textContent === '承認')).toBe(true);
});
