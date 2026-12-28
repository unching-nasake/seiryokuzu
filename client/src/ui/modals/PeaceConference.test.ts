import { expect, it } from 'vitest';
import { conferenceBundle } from './PeaceConference';
import type { PeaceDemand } from '../../shared/protocol';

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

import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { vi } from 'vitest';
import { api } from '../../shared/api';
import { FakeDocument } from '../testFakeDom';
import { PeaceConference } from './PeaceConference';

it('40件の講和案で閉じた割譲の詳細通信とSVG生成を行わない', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document',doc);
  const demands: PeaceDemand[] = Array.from({length:40},(_,i)=>({
    id:i+1, author:3+i, target:2, own_rep:1, enemy_rep:2, adopted:true, agreed:true, offer_id:null,
    terms:[{kind:'cession', from_faction_id:2, to_faction_id:3+i, spans:[], cell_count:100}],
  }));
  const apiCall=vi.spyOn(api,'changeCampaign').mockResolvedValue({ok:true, demands});
  try {
    act(()=>render(h(PeaceConference,{actor:{id:1,faction_id:1,logout_id:'a',season_id:1,map_generation:1},
      war:1,name:String,locked:true,opponents:[],representatives:[2]}),root));
    const details = doc.body.findAll(n=>n.tagName==='DETAILS')[0];
    Object.assign(details,{open:true});
    await act(async()=>{ details.dispatchToggle(); });
    expect(apiCall).toHaveBeenCalledTimes(1);
    expect(doc.body.findAll(n=>n.tagName==='DETAILS')).toHaveLength(41);
    expect(doc.body.findAll(n=>n.tagName==='SVG')).toHaveLength(0);
  } finally { render(null,root); vi.restoreAllMocks(); vi.unstubAllGlobals(); }
});
