import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import { MAX_GAME_TITLE_LEN, type AdminStatus, type FactionSummary } from '../../shared/protocol';
import { AdminPage } from '../AdminPage';
import { FakeDocument } from '../testFakeDom';

it('管理画面で文字数と初期APの上限まで正確に入力でき、超過した入力を勝手に切り詰めない', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('offline')));
  Object.assign(doc, { querySelector: () => null });
  const tab = async (name: string) => {
    act(() => doc.body.findAll(el => el.className.includes('admin-tab') &&
      el.tagName === 'BUTTON' && el.textContent.startsWith(name))[0].click());
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  };
  const board = { season_id: 1, entity_generation: 'first' };
  vi.spyOn(api, 'adminMe').mockResolvedValue({
    ...board, logout_id: 'current', dev_mode: true, effective_max_ap: 3, faction_name_max_len: 2,
    map_params: { width: 250, height: 250 },
  } as AdminStatus);
  vi.spyOn(api, 'adminListDbBackups').mockRejectedValue(new Error('offline'));
  vi.spyOn(api, 'adminDebugListAccounts').mockResolvedValue({
    ...board, accounts: [], factions: [{ id: 1, name: '旧名', color_id: 1 } as FactionSummary],
  });
  const rename = vi.spyOn(api, 'adminRenameFaction').mockResolvedValue({ ok: true, name: '𠮷野' });
  const logs = vi.spyOn(api, 'adminGetLogs').mockResolvedValue({
    logs: [], has_more: false, next_before_id: null, season_id: 1, available_seasons: [1], season_numbers: {},
  });
  try {
    act(() => render(h(AdminPage, { onBackToMap: vi.fn() }), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    const title = doc.body.findAll(el => el.getAttribute('id') === 'game-title')[0];
    expect(title.getAttribute('maxLength')).toBeNull();
    act(() => title.triggerInput('𠮷'.repeat(MAX_GAME_TITLE_LEN)));
    expect(doc.body.textContent).toContain(`現在 ${MAX_GAME_TITLE_LEN} 文字`);

    await tab('勢力');
    const name = doc.body.findAll(el => el.getAttribute('placeholder') === '新しい名前')[0];
    expect(name.getAttribute('maxLength')).toBeNull();
    const save = () => act(async () => {
      doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '変更')[0].click();
      await vi.advanceTimersByTimeAsync(0);
    });
    act(() => name.triggerInput('𠮷野山'));
    await save();
    expect(name.value).toBe('𠮷野山');
    expect(rename).not.toHaveBeenCalled();
    expect(doc.body.textContent).toContain('2文字以内');
    act(() => name.triggerInput('𠮷野'));
    await save();
    expect(rename).toHaveBeenCalledWith(1, '𠮷野', expect.objectContaining({ expected_name: '旧名' }));

    await tab('行動ログ');
    const search = doc.body.findAll(el => el.type === 'search')[0];
    expect(search.getAttribute('maxLength')).toBeNull();
    const query = '🌏'.repeat(64);
    act(() => search.triggerInput(query));
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    expect(logs).toHaveBeenLastCalledWith('all', 100, expect.objectContaining({ q: query }));
    logs.mockClear();
    act(() => search.triggerInput(query + '山'));
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    expect(logs).not.toHaveBeenCalled();
    expect(doc.body.textContent).toContain('64文字以内');

    await tab('デバッグ');
    const ap = doc.body.findAll(el => el.type === 'range' && el.getAttribute('max') === '3')[0];
    expect(ap.getAttribute('step')).toBe('1');
    act(() => ap.triggerInput('2'));
    expect(doc.body.textContent).toContain('初期AP: 2 / 3');
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
