import { h, render } from 'preact';
import { useState } from 'preact/hooks';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import type { AdminStatus, GameRulesConfig } from '../../shared/protocol';
import { FakeDocument } from '../testFakeDom';
import { DEFAULT_GAME_RULES } from './adminConfig';
import { AdminTickSettings } from './AdminTickSettings';

const rules = {
  ...DEFAULT_GAME_RULES, season_origin_month: 202611, season_months: 1, season_start_day: 1,
  season_start_hour: 0, season_start_minute: 0, tick_interval_minutes: 60, max_ticks: 5000,
};
const start = Date.parse('2026-11-01T00:00:00+09:00') / 1000;
const initial = {
  season_number: 1, game_rules: rules, phase: 'active', phase_override: null,
  tick_number: 1, server_now_unix: start + 3600,
} as AdminStatus;

afterEach(() => vi.unstubAllGlobals());

function setup(status: AdminStatus) {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  let draft: GameRulesConfig;
  let accept: (next: GameRulesConfig) => void;
  function Form(props: { current: AdminStatus }) {
    const [gameRules, setGameRules] = useState(status.game_rules!);
    draft = gameRules;
    accept = setGameRules;
    return h(AdminTickSettings, {
      status: props.current, gameRules, setGameRules, busy: false, onSaveRulesConfig: vi.fn(),
    });
  }
  const update = (current: AdminStatus) => act(() => render(h(Form, { current }), root));
  const click = (label: string) => act(() => {
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === label)[0].click();
  });
  update(status);
  click('日時指定');
  return {
    click, update, draft: () => draft,
    accept: (next: GameRulesConfig) => act(() => accept(next)),
    interval: () => doc.body.findAll(el => el.type === 'number')[0],
    date: () => doc.body.findAll(el => el.type === 'datetime-local')[0],
    close: () => act(() => render(null, root)),
  };
}

it('日時指定で間隔欄から離れても同じ間隔を選び直しても、暦で丸めた終了日から上限を逆算しない', () => {
  const form = setup(initial);
  try {
    expect(form.date().value).toBe('2026-11-30T00:00');
    act(() => form.interval().triggerBlur());
    expect(form.draft().max_ticks).toBe(5000);
    form.click('60分');
    expect(form.draft().max_ticks).toBe(5000);
    form.click('30分');
    expect(form.draft().max_ticks).toBe(1392);
  } finally {
    form.close();
  }
});

it('間隔を元に戻した瞬間に前の計算値と保存値が一致しても、入力した日時で計算する', () => {
  const form = setup({ ...initial, game_rules: { ...rules, max_ticks: 4 } });
  try {
    form.click('30分');
    act(() => form.date().triggerInput('2026-11-01T02:00'));
    expect(form.draft().max_ticks).toBe(4);
    form.click('60分');
    expect(form.draft().max_ticks).toBe(2);
    expect(form.date().value).toBe('2026-11-01T02:00');
  } finally {
    form.close();
  }
});

it('設定の保存応答で別画面の変更を取り込んだら、再取得前も古い日時を上書きに使わない', () => {
  const form = setup({ ...initial, game_rules: { ...rules, max_ticks: 4 } });
  try {
    act(() => form.date().triggerInput('2026-11-01T04:00'));
    form.accept({ ...rules, max_ticks: 6 });
    expect(form.draft().max_ticks).toBe(6);
    expect(form.date().value).toBe('2026-11-01T06:00');
  } finally {
    form.close();
  }
});

it('開催固定で入力した日時は未保存の間だけ追従し、保存後の定期取得では上限を変更しない', () => {
  const manual = { ...initial, phase_override: 'active' as const };
  const form = setup(manual);
  try {
    act(() => form.date().triggerInput('2026-11-01T04:00'));
    expect(form.draft().max_ticks).toBe(4);
    form.update({ ...manual, tick_number: 2 });
    expect(form.draft().max_ticks).toBe(5);
    const saved = { ...manual, game_rules: form.draft(), tick_number: 2 };
    form.update(saved);
    form.update({ ...saved, phase: 'frozen', tick_number: 5, server_now_unix: start + 4 * 3600 });
    expect(form.draft().max_ticks).toBe(5);
    expect(form.date().value).toBe('2026-11-01T04:00');
  } finally {
    form.close();
  }
});

it('標準設定に戻すで max_ticks_auto を true にし、手動編集すると false に戻す', () => {
  const fixedStatus = { ...initial, game_rules: { ...rules, max_ticks: 696, max_ticks_auto: false } };
  const form = setup(fixedStatus);
  try {
    form.click('数値指定');
    expect(form.draft().max_ticks_auto).toBe(false);
    form.click('標準設定に戻す');
    expect(form.draft().max_ticks_auto).toBe(true);
    expect(form.draft().tick_interval_minutes).toBe(DEFAULT_GAME_RULES.tick_interval_minutes);
    const maxTicksInput = docBodyFindMaxTicks(form);
    act(() => maxTicksInput.triggerInput('696'));
    expect(form.draft().max_ticks_auto).toBe(false);
  } finally {
    form.close();
  }
});

function docBodyFindMaxTicks(form: ReturnType<typeof setup>) {
  // 2つ目の number input が終了Tick数
  const doc = globalThis.document as unknown as FakeDocument;
  void form;
  return doc.body.findAll(el => el.type === 'number')[1];
}
