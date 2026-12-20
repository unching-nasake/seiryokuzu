import { render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import { DiplomacyState, FactionSummary } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement } from '../testFakeDom';
import { ProtectoratePanel } from './ProtectoratePanel';

let root: FakeHTMLElement;
let confirmMock: ReturnType<typeof vi.fn>;

beforeEach(() => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  confirmMock = vi.fn().mockReturnValue(true);
  vi.stubGlobal('window', { confirm: confirmMock });
  root = doc.createElement('div');
});

afterEach(() => {
  render(null, root as unknown as Element);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const factions: FactionSummary[] = [
  { id: 1, name: '宗主国A', color_id: 1, leader_user_id: 1, leader_name: 'u1', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 2 },
  { id: 2, name: '保護国B', color_id: 2, leader_user_id: 2, leader_name: 'u2', initial_core_used: 0, territory_count: 5, core_count: 1, member_count: 1 },
];

describe('ProtectoratePanel release payload', () => {
  it('宗主国からの解除は protectorate_id と role="suzerain" を送信する', async () => {
    const spy = vi.spyOn(api, 'changeProtectorate').mockResolvedValue({ ok: true });
    const onRefresh = vi.fn().mockResolvedValue(undefined);
    const diplomacy: DiplomacyState = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      protectorates: [{ id: 42, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' }],
    };

    act(() => {
      render(
        <ProtectoratePanel
          diplomacy={diplomacy}
          factions={factions}
          myFactionId={1}
          canManage
          locked={false}
          actor={{ faction_id: 1, logout_id: 'l1' }}
          onRefresh={onRefresh}
          onToast={vi.fn()}
        />,
        root as unknown as Element
      );
    });

    const btn = root.findAll((el) => el.tagName.toLowerCase() === 'button').find((b) => b.textContent === '保護解除');
    expect(btn).toBeTruthy();
    await act(async () => {
      btn!.click();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(confirmMock).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(
      { action: 'release', target_faction_id: 2, protectorate_id: 42, role: 'suzerain' },
      { faction_id: 1, logout_id: 'l1' }
    );
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it('保護国からの解除は protectorate_id と role="protectorate" を送信し、409時は再取得する', async () => {
    const spy = vi
      .spyOn(api, 'changeProtectorate')
      .mockRejectedValue(new ApiError(409, '関係が更新されました'));
    const onRefresh = vi.fn().mockResolvedValue(undefined);
    const onToast = vi.fn();
    const diplomacy: DiplomacyState = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      protectorates: [{ id: 99, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' }],
    };

    act(() => {
      render(
        <ProtectoratePanel
          diplomacy={diplomacy}
          factions={factions}
          myFactionId={2}
          canManage
          locked={false}
          actor={{ faction_id: 2, logout_id: 'l2' }}
          onRefresh={onRefresh}
          onToast={onToast}
        />,
        root as unknown as Element
      );
    });

    const btn = root
      .findAll((el) => el.tagName.toLowerCase() === 'button')
      .find((b) => b.textContent === '保護解除（独立戦争）');
    expect(btn).toBeTruthy();
    await act(async () => {
      btn!.click();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(confirmMock).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(
      { action: 'release', target_faction_id: 1, protectorate_id: 99, role: 'protectorate' },
      { faction_id: 2, logout_id: 'l2' }
    );
    expect(onToast).toHaveBeenCalledWith('関係が更新されました', 'error');
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });
});
