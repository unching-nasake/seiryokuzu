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
