import { afterEach, describe, expect, it } from 'vitest';
import type { DiplomacyState, FactionSummary } from '../shared/protocol';
import type { SharedBoardBuffers } from '../shared/sab';
import {
  boardChanges,
  diplomacyChanges,
  emit,
  level,
  restoreSupply,
  setEffectsEnabled,
  setLevel,
  type MapFx,
} from './mapEffects';

describe('盤面演出', () => {
  afterEach(() => setLevel(2));
  it.each([1, 2, 3])('エフェクトを再開すると直前の強さ %i に戻る', (value) => {
    setLevel(value);
    setEffectsEnabled(false);
    expect(level).toBe(0);
    setEffectsEnabled(false);
    setEffectsEnabled(true);
    expect(level).toBe(value);
  });

  const camera = { cx: 0, cy: 0, zoom: 10 };
  it('画面外を除き、大量の奪取を集約して激戦の強度を制限する', () => {
    const list: MapFx[] = [];
    const cell = { kind: 'capture' as const, x: 1, y: 1, color: 2, oldColor: 3 };
    boardChanges(list, [{ ...cell, x: 200 }], 1, camera, 200, 200, 0);
    expect(list).toHaveLength(0);
    boardChanges(list, Array(100).fill(cell), 100, camera, 200, 200, 0);
    expect(list.map((f) => f.kind)).toEqual(['wave', 'front', 'capture']);
    expect(list[1].strength).toBe(5);
    expect(list[2].accent).not.toBe(list[2].color);
  });
  it('なしでは生成せず、軽量では火花を省き自分の操作を優先する', () => {
    const list: MapFx[] = [];
    const item = { x: 1, y: 1, color: 'red', text: '', startedAt: 0 };
    setLevel(0);
    emit(list, item);
    expect(list).toHaveLength(0);
    setLevel(1);
    emit(list, { ...item, local: true });
    for (let i = 0; i < 50; i++)
      boardChanges(list, [{ kind: 'damage', x: 0, y: 0 }], 1, camera, 200, 200, i);
    expect(list).toHaveLength(24);
    expect(list[0].local).toBe(true);
    expect(list.some((f) => f.kind === 'front')).toBe(false);
  });
  it('所有者が維持された補給切れ解消だけを表示する', () => {
    const rawCells = new Uint8Array(24);
    rawCells[4] = 2;
    rawCells[12] = 3;
    rawCells[20] = 2;
    const entry = { ownerFactionId: 2, ticks: 1 };
    const list: MapFx[] = [];
    restoreSupply(
      list,
      new Map([
        [0, entry],
        [1, entry],
        [2, entry],
      ]),
      new Map([[2, entry]]),
      { boardWidth: 3, rawCells } as SharedBoardBuffers,
      0
    );
    expect(list).toMatchObject([{ x: 0, kind: 'supply' }]);
  });
  it('停戦した二国の戦線だけを消し、第三国との戦線を維持する', () => {
    const list: MapFx[] = [];
    const cells = [2, 3].map((oldFid) => ({
      kind: 'capture' as const,
      oldFid,
      newFid: 1,
      x: 0,
      y: 0,
    }));
    boardChanges(list, cells, 2, camera, 200, 200, 0);
    const old = { truces: [] } as unknown as DiplomacyState;
    const next = { truces: [{ faction_a: 1, faction_b: 2 }] } as DiplomacyState;
    diplomacyChanges(list, old, next, [], 100);
    expect(list.filter((f) => f.kind === 'front').map((f) => f.previous)).toEqual([3]);
    expect(list.filter((f) => f.kind === 'peace').map((f) => f.previous)).toEqual([2]);
  });
  it('新たな停戦と同盟加入のみを通知する', () => {
    const list: MapFx[] = [];
    const factions = [
      { id: 1, name: 'A' },
      { id: 2, name: 'B' },
    ] as FactionSummary[];
    const old = { truces: [], alliances: [] } as unknown as DiplomacyState;
    const current = {
      truces: [{ faction_a: 1, faction_b: 2 }],
      alliances: [{ id: 1, members: [1, 2] }],
    } as DiplomacyState;
    expect(diplomacyChanges(list, old, current, factions, 0)).toEqual([1, 2]);
    diplomacyChanges(list, current, current, factions, 100);
    expect(list.map((f) => f.kind)).toEqual(['peace', 'alliance']);
  });
  it('中核化と開発で適切な表示テキストを設定する', () => {
    const list: MapFx[] = [];
    boardChanges(
      list,
      [
        { kind: 'core', x: 1, y: 1 },
        { kind: 'development', x: 2, y: 2, amount: 1 },
      ],
      0,
      camera,
      200,
      200,
      0
    );
    expect(list).toMatchObject([
      { kind: 'core', text: '中核化' },
      { kind: 'development', text: '開発 +1' },
    ]);
  });
});
