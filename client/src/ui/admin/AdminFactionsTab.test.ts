import { h, render } from 'preact';
import { useState } from 'preact/hooks';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import type { FactionSummary } from '../../shared/protocol';
import { FakeDocument } from '../testFakeDom';
import { AdminFactionsTab, type FactionRenameDraft } from './AdminFactionsTab';

afterEach(() => vi.unstubAllGlobals());

function makeFaction(id: number, name: string, colorId = 0): FactionSummary {
  return {
    id,
    name,
    color_id: colorId,
    territory_count: 10,
    member_count: 1,
    leader_name: null,
  } as unknown as FactionSummary;
}

it('入力開始時の比較元を固定し、同一世代の一覧更新でA→Bになっても上書きせず再確認後にBで送信する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);

  const onRenameFaction = vi.fn(async () => {});
  let setList!: (next: FactionSummary[]) => void;

  function Harness() {
    const [factions, setFactions] = useState<FactionSummary[]>([makeFaction(1, 'A'), makeFaction(2, 'X', 1)]);
    const [renameInputs, setRenameInputs] = useState<Record<number, FactionRenameDraft>>({});
    setList = setFactions;
    return h(AdminFactionsTab, {
      factions,
      factionNameMaxLen: 16,
      renameInputs,
      busy: false,
      onChangeRenameInput: (factionId, value, currentName) =>
        setRenameInputs((prev) => {
          if (value === '') {
            const next = { ...prev };
            delete next[factionId];
            return next;
          }
          const existing = prev[factionId];
          return {
            ...prev,
            [factionId]: existing
              ? { ...existing, value }
              : { value, expectedName: currentName, entityGeneration: 'gen-1', seasonId: 1 },
          };
        }),
      onConfirmRenameBase: (factionId, currentName) =>
        setRenameInputs((prev) =>
          prev[factionId] ? { ...prev, [factionId]: { ...prev[factionId], expectedName: currentName } } : prev
        ),
      onRenameFaction,
      onDeleteFaction: vi.fn(),
    });
  }

  act(() => render(h(Harness, {}), root));

  const firstInput = () => doc.body.findAll((el) => el.tagName === 'INPUT')[0];
  const renameBtn = () => doc.body.findAll((el) => el.tagName === 'BUTTON' && el.textContent === '変更')[0];
  const reconfirmBtn = () => doc.body.findAll((el) => el.tagName === 'BUTTON' && el.textContent === '現在の名前で再確認');

  // 1. A -> C を入力開始
  act(() => firstInput().triggerInput('C'));
  expect(renameBtn().disabled).toBe(false);

  // 2. 他勢力 X -> Y だけの更新なら保存可
  act(() => setList([makeFaction(1, 'A'), makeFaction(2, 'Y', 1)]));
  expect(renameBtn().disabled).toBe(false);
  expect(reconfirmBtn().length).toBe(0);

  // 3. 同一世代の一覧再取得で A -> B に変更されたら、C を保持したまま変更を止め再確認を出す
  act(() => setList([makeFaction(1, 'B'), makeFaction(2, 'Y', 1)]));
  expect(firstInput().value).toBe('C');
  expect(renameBtn().disabled).toBe(true);
  expect(reconfirmBtn().length).toBe(1);
  expect(onRenameFaction).not.toHaveBeenCalled();

  // 4. 明示的な再確認で比較元が B に更新され、下書き C を保持して送信できる
  act(() => reconfirmBtn()[0].click());
  expect(firstInput().value).toBe('C');
  expect(renameBtn().disabled).toBe(false);
  act(() => renameBtn().click());
  expect(onRenameFaction).toHaveBeenCalledWith(1, 'B');

  act(() => render(null, root));
});
