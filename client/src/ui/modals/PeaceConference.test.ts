import { expect, it } from 'vitest';
import { conferenceBundle } from './PeaceConference';
import type { PeaceDemand } from '../../shared/protocol';
import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import { FakeDocument } from '../testFakeDom';
import { PeaceConference } from './PeaceConference';
import { conferenceChanged, conferenceReader, watchConference } from '../../shared/conferenceSync';

// API応答・再取得・描画のマイクロタスクがすべて完了してから検証する。
function afterResponses() {
  return new Promise<void>(resolve => {
    const channel = new MessageChannel();
    channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
    channel.port2.postMessage(null);
  });
}

it('双方の代表の組が一致し、採用・同意済みで未提案の要求だけを提示順にまとめる', () => {
  const first: PeaceDemand = {
    id: 1, author: 3, target: 4, own_rep: 1, enemy_rep: 2,
    adopted: true, agreed: true, offer_id: null, terms: [],
  };
  const rows = [
    first, { ...first, id: 2, agreed: false }, { ...first, id: 3, adopted: false },
    { ...first, id: 4, offer_id: 99 }, { ...first, id: 5, enemy_rep: 5 },
    { ...first, id: 6, own_rep: 2, enemy_rep: 1, author: 4, target: 3 },
  ];
  expect(conferenceBundle(rows, 1, 2).map(d => d.id)).toEqual([1, 6]);
  expect(conferenceBundle(rows, 2, 1).map(d => d.id)).toEqual([1, 6]);
  expect(conferenceBundle(rows, 3, 4)).toEqual([]);
});


it('要求がなくても代表は確認後に無条件の一括停戦を提案できる', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  const actor = {id:1, faction_id:1, logout_id:'a', season_id:1, map_generation:1};
  const confirm = vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true);
  const onRefresh = vi.fn(async () => {});
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', {confirm});
  const apiCall = vi.spyOn(api, 'changeCampaign').mockResolvedValue({
    ok:true, demands:[], user_id:1, faction_id:1, season_id:1, map_generation:1, war_id:1,
  });
  try {
    const show = (representatives: number[]) => act(() => render(h(PeaceConference, {
      actor, war:1, name:String, locked:false, opponents:[2], representatives, onRefresh,
    }), root));
    show([]);
    const details = doc.body.findAll(n => n.tagName === 'DETAILS')[0];
    Object.assign(details, {open:true});
    await act(async () => { details.dispatchToggle(); await afterResponses(); });
    const proposal = () => doc.body.findButtons().find(b => b.textContent === '2 に無条件の一括停戦を提案');
    expect(proposal()).toBeUndefined();
    show([2]);
    proposal()!.click();
    expect(apiCall).toHaveBeenCalledTimes(1);
    await act(async () => { proposal()!.click(); await afterResponses(); });
    expect(apiCall).toHaveBeenNthCalledWith(2, 1, {action:'propose_to', recipient:2}, actor);
    expect(onRefresh).toHaveBeenCalledTimes(1);
  } finally { render(null, root); vi.restoreAllMocks(); vi.unstubAllGlobals(); }
});

it('40件の講和案で閉じた割譲の詳細通信とSVG生成を行わない', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document',doc);
  const demands: PeaceDemand[] = Array.from({length:40},(_,i)=>({
    id:i+1, author:3+i, target:2, own_rep:1, enemy_rep:2, adopted:true, agreed:true, offer_id:null,
    terms:[{kind:'cession', from_faction_id:2, to_faction_id:3+i, spans:[], cell_count:100}],
  }));
  const apiCall=vi.spyOn(api,'changeCampaign').mockResolvedValue({ok:true, demands, user_id:1, faction_id:1, season_id:1, map_generation:1, war_id:1});
  try {
    act(()=>render(h(PeaceConference,{actor:{id:1,faction_id:1,logout_id:'a',season_id:1,map_generation:1},
      war:1,name:String,locked:true,opponents:[],representatives:[2]}),root));
    const details = doc.body.findAll(n=>n.tagName==='DETAILS')[0];
    Object.assign(details,{open:true});
    await act(async()=>{ details.dispatchToggle(); await afterResponses(); });
    expect(apiCall).toHaveBeenCalledTimes(1);
    expect(doc.body.findAll(n=>n.tagName==='DETAILS')).toHaveLength(41);
    expect(doc.body.findAll(n=>n.tagName==='SVG')).toHaveLength(0);
  } finally { render(null,root); vi.restoreAllMocks(); vi.unstubAllGlobals(); }
});


it('開いた2画面で提出・採用・同意・撤回を同期し古い応答を破棄する', async () => {
  const users = [1,2].map(id => ({id, faction_id:id, logout_id:String(id), season_id:1, map_generation:7}));
  const clients = users.map(user => {
    const gates: ((v:string)=>void)[] = [];
    const applied: string[] = [];
    const reader = conferenceReader(() => new Promise<string>(resolve => gates.push(resolve)),
      value => applied.push(value), () => { throw Error('unexpected'); });
    let done: Promise<void> | undefined;
    const stop = watchConference(user, 3, () => { done = reader.refresh(); });
    return { gates, applied, stop, reader, wait: () => done };
  });
  conferenceChanged({...users[0],map_generation:8},3);
  conferenceChanged({...users[0],logout_id:'old'},3);
  conferenceChanged(users[0],4);
  expect(clients[0].gates).toHaveLength(0);
  for (const step of ['提出','採用','同意','撤回']) {
    for (const user of users) conferenceChanged(user,3);
    if (step === '提出') {
      for (const user of users) { conferenceChanged(user,3); conferenceChanged(user,3); }
      for (const c of clients) {
        expect(c.gates).toHaveLength(1);
        c.gates.shift()!('古い応答');
      }
      await Promise.resolve();
      for (const c of clients) expect(c.applied).toEqual([]);
    }
    for (const c of clients) {
      expect(c.gates).toHaveLength(1);
      c.gates.shift()!(step);
      await c.wait();
    }
  }
  for (const c of clients) {
    expect(c.applied).toEqual(['提出','採用','同意','撤回']);
    c.stop();
    c.reader.dispose();
  }
});

it('開いたままの両画面を更新し、409後と再接続後にも最新一覧へ戻す', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document',doc);
  const roots = [doc.createElement('div'),doc.createElement('div')];
  const users = [1,2].map(id => ({id, faction_id:id, logout_id:String(id), season_id:1, map_generation:7}));
  const row: PeaceDemand = { id:12,author:3,target:2,own_rep:1,enemy_rep:2,
    adopted:false,agreed:false,offer_id:null,terms:[] };
  let demands: PeaceDemand[] = [];
  const mock = vi.spyOn(api,'changeCampaign').mockImplementation(async (war, action, user) => {
    if (action.action !== 'conference') throw new ApiError(409,'更新競合');
    return {ok:true,demands:demands.filter(d => user.id === 1 || d.adopted), user_id:user.id,
      faction_id:user.faction_id, season_id:1,map_generation:7,war_id:war};
  });
  try {
    await act(async () => {
      roots.forEach((root,i) => render(h(PeaceConference,{actor:users[i],war:3,name:String,
        locked:false,opponents:[],representatives:[]}),root as unknown as Element));
    });
    await act(async () => {
      for (const root of roots) {
        const panel=root.findAll(n=>n.tagName==='DETAILS')[0];
        Object.assign(panel,{open:true});
        panel.dispatchToggle();
      }
      await afterResponses();
    });
    demands=[row];
    await act(async()=>{conferenceChanged(users[0],3); await afterResponses();});
    expect(roots[0].textContent).toContain('代表の採用待ち');
    expect(roots[1].textContent).not.toContain('#12');
    for (const agreed of [false,true,false]) {
      demands=[{...row,adopted:true,agreed}];
      await act(async()=>{for (const user of users) conferenceChanged(user,3); await afterResponses();});
      for (const root of roots) expect(root.textContent).toContain(agreed?'対象国同意済み':'対象国の同意待ち');
    }
    demands=[];
    await act(async()=>{roots[0].findButtons().find(b => b.textContent==='採用取消')!.click();await afterResponses();});
    expect(roots[0].textContent).toContain('更新競合');
    expect(roots[0].textContent).not.toContain('#12');
    await act(async()=>{conferenceChanged(users[1]);await afterResponses();});
    expect(roots[1].textContent).not.toContain('#12');
  } finally {
    roots.forEach(root=>render(null,root as unknown as Element));
    mock.mockRestore();
    vi.unstubAllGlobals();
  }
});
