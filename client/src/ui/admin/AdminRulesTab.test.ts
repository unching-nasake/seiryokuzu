import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import type { AdminStatus, ApConfig, CostConfig } from '../../shared/protocol';
import { FakeDocument } from '../testFakeDom';
import { DEFAULT_GAME_RULES } from './adminConfig';
import { AdminRulesTab } from './AdminRulesTab';

afterEach(() => vi.unstubAllGlobals());

function createProps(overrides: Partial<Parameters<typeof AdminRulesTab>[0]> = {}) {
  return {
    status: {
      season_number: 1,
      game_rules: DEFAULT_GAME_RULES,
      phase: 'active',
      phase_override: null,
      tick_number: 1,
      server_now_unix: 1_700_000_000,
    } as AdminStatus,
    busy: false,
    apConfig: {} as ApConfig,
    setApConfig: vi.fn(),
    costConfig: {} as CostConfig,
    setCostConfig: vi.fn(),
    gameRules: { ...DEFAULT_GAME_RULES },
    setGameRules: vi.fn(),
    onSaveAllRules: vi.fn(),
    onSaveApConfig: vi.fn(),
    onSaveCostConfig: vi.fn(),
    onSaveRulesConfig: vi.fn(),
    ...overrides,
  };
}

it('勢力ポイントの単位設定を領土設定とは別カードと目次に分離して表示する', () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);

  const setPointUnitInput = vi.fn();
  const onSavePointUnit = vi.fn();
  act(() =>
    render(
      h(
        AdminRulesTab,
        createProps({
          pointUnitInput: 'PT',
          setPointUnitInput,
          onSavePointUnit,
        })
      ),
      root
    )
  );
  try {
    const territoryGroup = doc.body.findAll((el) => el.getAttribute('id') === 'rules-territory')[0];
    const pointUnitGroup = doc.body.findAll((el) => el.getAttribute('id') === 'rules-point_unit')[0];
    expect(territoryGroup).toBeDefined();
    expect(pointUnitGroup).toBeDefined();
    expect(territoryGroup.findAll((el) => el.getAttribute('id') === 'admin-point-unit')).toHaveLength(0);
    expect(pointUnitGroup.findAll((el) => el.getAttribute('id') === 'admin-point-unit')).toHaveLength(1);
    expect(pointUnitGroup.findAll((el) => el.tagName === 'SECTION' && el.className === 'admin-card')).toHaveLength(1);

    const navButtons = doc.body.findAll(
      (el) => el.tagName === 'BUTTON' && el.className === 'admin-tab' && el.textContent === 'ポイント単位'
    );
    expect(navButtons).toHaveLength(1);
  } finally {
    act(() => render(null, root));
  }
});

it('APチャージ関連設定3項目を領土設定ではなくAP設定カードに表示し標準費用を300,000 (300K)で示す', () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);

  act(() => render(h(AdminRulesTab, createProps()), root));
  try {
    const apGroup = doc.body.findAll((el) => el.getAttribute('id') === 'rules-ap')[0];
    const territoryGroup = doc.body.findAll((el) => el.getAttribute('id') === 'rules-territory')[0];
    expect(apGroup).toBeDefined();
    expect(territoryGroup).toBeDefined();

    for (const id of [
      'rule-point_ap_distribution_cost',
      'rule-point_ap_distribution_ticks',
      'rule-point_ap_grant_cooldown_ticks',
    ]) {
      expect(apGroup.findAll((el) => el.getAttribute('id') === id)).toHaveLength(1);
      expect(territoryGroup.findAll((el) => el.getAttribute('id') === id)).toHaveLength(0);
    }

    const costLabel = apGroup.findAll(
      (el) => el.tagName === 'LABEL' && el.textContent.includes('APチャージの費用')
    )[0];
    expect(costLabel).toBeDefined();
    expect(costLabel.textContent).toContain('300,000');
    expect(costLabel.textContent).toContain('300K');
  } finally {
    act(() => render(null, root));
  }
});

it('onSavePointUnit または setPointUnitInput が未指定なら目次とカードを表示しない', () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);

  act(() => render(h(AdminRulesTab, createProps()), root));
  try {
    expect(doc.body.findAll((el) => el.getAttribute('id') === 'rules-point_unit')).toHaveLength(0);
    expect(doc.body.findAll((el) => el.getAttribute('id') === 'admin-point-unit')).toHaveLength(0);
    expect(
      doc.body.findAll(
        (el) => el.tagName === 'BUTTON' && el.className === 'admin-tab' && el.textContent === 'ポイント単位'
      )
    ).toHaveLength(0);
  } finally {
    act(() => render(null, root));
  }
});
