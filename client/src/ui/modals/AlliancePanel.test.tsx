import { render } from 'preact';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { DiplomacyState } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement } from '../testFakeDom';
import { AlliancePanel } from './AlliancePanel';

let root: FakeHTMLElement;
beforeEach(() => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  root = doc.createElement('div');
});
afterEach(() => {
  render(null, root as unknown as Element);
  vi.unstubAllGlobals();
});

const alliance = { id: 1, name: 'X', members: [1, 2], color_id: 0 };
function show(fid: number, manage: boolean, state: Partial<DiplomacyState>) {
  const factions = [1, 2, 3, 4].map(id => ({
    id, name: `勢力${id}`, color_id: id, leader_user_id: id, leader_name: '主',
    initial_core_used: 0, territory_count: 1, core_count: 1, member_count: 1,
  }));
  render(<AlliancePanel fid={fid} manage={manage} locked={false} factions={factions}
    diplomacy={{ alliances: [alliance], wars: [], truces: [], ceasefire_proposals: [], ...state }}
    onRefresh={async () => {}} onToast={vi.fn()} />, root as unknown as Element);
}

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

it('同盟員と交戦中の勢力を候補から除き、未処理10件で招待を止める', () => {
  show(1, true, { wars: [{ faction_a: 2, faction_b: 3, started_at: '' }] });
  const options = root.findAll(el => el.tagName === 'OPTION').map(el => el.textContent);
  expect(options).toContain('勢力4');
  expect(options).not.toContain('勢力3');
  show(1, true, { alliance_invites: Array.from({ length: 10 }, (_, id) => ({ id, alliance_id: 1, faction_id: id + 5 })) });
  expect(root.findAll(el => el.tagName === 'SELECT')[0].disabled).toBe(true);
  expect(root.textContent).toContain('残り0件');
});
