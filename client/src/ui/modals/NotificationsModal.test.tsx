import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DiplomacyState, NotificationItem } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement } from '../testFakeDom';
import { NotificationsModal, type NotificationsModalProps } from './NotificationsModal';
import { isToastDisabled, setToastDisabled, subscribeToastDisabled } from '../../shared/toast';

vi.mock('../useModalFocusTrap', () => ({
  useModalFocusTrap: () => {},
}));

const EMPTY_DIPLOMACY: DiplomacyState = {
  wars: [],
  truces: [],
  ceasefire_proposals: [],
  cession_proposals: [],
};

function makeNotif(
  id: string,
  kind: NotificationItem['kind'],
  title: string,
  read = false
): NotificationItem {
  return {
    id,
    kind,
    title,
    message: `${title}の本文`,
    createdAt: '2026-12-06T00:00:00Z',
    read,
  };
}

describe('NotificationsModal', () => {
  let fakeDoc: FakeDocument;
  let fakeWin: {
    setTimeout: typeof globalThis.setTimeout;
    clearTimeout: typeof globalThis.clearTimeout;
    getSelection: () => null;
  };
  let container: FakeHTMLElement;
  let rafQueue: Array<() => void>;
  let prevRaf: typeof options.requestAnimationFrame;

  const flushEffects = async () => {
    for (let i = 0; i < 6; i += 1) {
      await Promise.resolve();
    }
    while (rafQueue.length > 0) {
      const batch = rafQueue.splice(0, rafQueue.length);
      for (const cb of batch) cb();
      for (let i = 0; i < 6; i += 1) {
        await Promise.resolve();
      }
    }
  };

  const renderModal = (overrides: Partial<NotificationsModalProps> = {}) => {
    const props: NotificationsModalProps = {
      user: null,
      factions: [],
      diplomacy: EMPTY_DIPLOMACY,
      phase: 'active',
      notifications: [],
      browserNotifEnabled: false,
      browserNotifUnsupported: true,
      onToggleBrowserNotif: () => {},
      onMarkAllRead: () => {},
      onMarkReadByIds: () => {},
      onClearHistory: () => {},
      onOpenAlliance: vi.fn(),
      onClose: () => {},
      onRefresh: async () => {},
      onToast: () => {},
      ...overrides,
    };
    render(<NotificationsModal {...props} />, container as unknown as Element);
  };

  it('盟主勢力の副主に未処理の加盟申請から同盟タブへの導線を表示する', () => {
    const onOpenAlliance = vi.fn();
    const user = { faction_id: 1, permissions: { is_vice_leader: true, can_ceasefire: true } } as NotificationsModalProps['user'];
    const diplomacy = { ...EMPTY_DIPLOMACY, alliances: [{ id: 4, name: 'X', color_id: 0, members: [1, 2] }],
      alliance_requests: [{ id: 5, alliance_id: 4, faction_id: 3 }] };
    renderModal({ user, diplomacy, onOpenAlliance });
    expect(container.textContent).not.toContain('現在対応が必要な通知はありません');
    container.findAll(el => el.tagName === 'BUTTON' && el.textContent.includes('同盟タブで確認'))[0].click();
    expect(onOpenAlliance).toHaveBeenCalledOnce();
    renderModal({ user: { ...user!, faction_id: 2 }, diplomacy });
    expect(container.textContent).not.toContain('同盟タブで確認');
  });

  it('未処理のポイント支払い要求を要対応に表示し、勢力ポイントタブへの導線を出す', () => {
    const onOpenPoints = vi.fn();
    const leader = { id: 7, season_id: 1, map_generation: 2, faction_id: 1, permissions: { is_leader: true } } as NotificationsModalProps['user'];
    const member = { faction_id: 1, permissions: { is_leader: false, is_vice_leader: false } } as NotificationsModalProps['user'];
    const diplomacy = {
      ...EMPTY_DIPLOMACY, viewer_user_id: 7, viewer_faction_id: 1,
      season_id: 1, map_generation: 2, points_generation: '3',
      point_proposals: [
        { id: 9, from_faction_id: 1, to_faction_id: 2, amount: 100, created_at: '' },
      ],
    } as NotificationsModalProps['diplomacy'];

    renderModal({ user: leader, diplomacy, onOpenPoints });
    expect(container.textContent).not.toContain('現在対応が必要な通知はありません');
    const btn = container.findAll((el) => el.tagName === 'BUTTON' && el.textContent.includes('勢力ポイントで確認'))[0];
    expect(btn).toBeDefined();
    btn.click();
    expect(onOpenPoints).toHaveBeenCalledOnce();

    // 一般メンバーには表示しない
    renderModal({ user: member, diplomacy, onOpenPoints });
    expect(container.textContent).not.toContain('勢力ポイントで確認');

    // 承認・拒否・取消後（一覧が空）は表示しない
    renderModal({ user: leader, diplomacy: { ...EMPTY_DIPLOMACY, point_proposals: [] }, onOpenPoints });
    expect(container.textContent).not.toContain('勢力ポイントで確認');
  });

  it('排他非対応のログイン中だけ通知の停止範囲を案内する', () => {
    vi.stubGlobal('navigator', {});
    vi.stubGlobal('Notification', class { static permission = 'granted'; });
    Object.assign(fakeWin, { Notification });
    const user = { faction_id: 0, permissions: {} } as NotificationsModalProps['user'];
    const onToggleBrowserNotif = vi.fn();
    const warning = '手動でも ON に戻せません';
    renderModal({ user, browserNotifUnsupported: false, browserNotifEnabled: true, onToggleBrowserNotif });
    expect(container.textContent).toContain(warning);
    expect(container.textContent).toContain('自動で再購読はしません');
    expect(container.textContent).toContain('他のタブや再読み込み後');
    const toggle = container.findAll(el => el.tagName === 'BUTTON' && el.textContent === 'ON')[0];
    toggle.click();
    expect(onToggleBrowserNotif).toHaveBeenCalledOnce();
    renderModal({ user, browserNotifUnsupported: false, browserNotifEnabled: false });
    expect(container.textContent).toContain(warning);
    renderModal({ user: null, browserNotifUnsupported: false });
    expect(container.textContent).not.toContain(warning);
    expect(container.textContent).not.toContain('自動で再購読はしません');
    vi.stubGlobal('navigator', { locks: { request: vi.fn() } });
    renderModal({ user, browserNotifUnsupported: false });
    expect(container.textContent).not.toContain(warning);
    expect(container.textContent).not.toContain('自動で再購読はしません');
  });

  const clickTab = async (labelPrefix: string) => {
    const btn = container
      .findAll((el) => el.tagName === 'BUTTON' && el.getAttribute('role') === 'tab')
      .find((b) => b.textContent.startsWith(labelPrefix));
    expect(btn).toBeDefined();
    btn!.click();
    await flushEffects();
  };

  beforeEach(() => {
    vi.useFakeTimers();
    fakeDoc = new FakeDocument();
    fakeWin = {
      setTimeout: (...args) => globalThis.setTimeout(...args),
      clearTimeout: (id) => globalThis.clearTimeout(id),
      getSelection: () => null,
    };
    container = fakeDoc.createElement('div');
    fakeDoc.body.appendChild(container);

    rafQueue = [];
    prevRaf = options.requestAnimationFrame;
    options.requestAnimationFrame = (cb) => {
      rafQueue.push(cb);
    };

    vi.stubGlobal('document', fakeDoc);
    vi.stubGlobal('window', fakeWin);
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    options.requestAnimationFrame = prevRaf;
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('保護国への旧同盟招待を通知から辞退でき、加盟は提示しない', () => {
    const user = { faction_id: 2, permissions: { can_ceasefire: true } } as NotificationsModalProps['user'];
    renderModal({ user, diplomacy: { ...EMPTY_DIPLOMACY,
      alliances: [{ id: 1, name: 'X', members: [1], color_id: 1 }],
      alliance_invites: [{ id: 1, alliance_id: 1, faction_id: 2 }],
      protectorates: [{ id: 1, suzerain_faction_id: 3, protectorate_faction_id: 2, created_at: '' }],
    } });
    expect(container.textContent).toContain('保護国となっている勢力は同盟に加盟・設立できません');
    expect(container.findButtons().some(b => b.textContent === '加盟する')).toBe(false);
    expect(container.findButtons().find(b => b.textContent === '辞退')!.disabled).toBe(false);
  });

  it('一括停戦提案と任意参戦要請を要対応として表示し、対応後は空表示に戻す', () => {
    const user = { faction_id: 1, permissions: { can_ceasefire: true } } as NotificationsModalProps['user'];
    const started_at = '2026-12-06T00:00:00Z';
    const member = { id: 1, name: 'A', alliance_id: 1, leader: 1, attacking: 1, joined: 1, alive: 1, captured: 0, lost: 0 };
    const defender = { ...member, id: 2, name: 'B', alliance_id: null, leader: 2, attacking: 0 };
    const campaign = {
      id: 1, attacker: 3, defender: 2, attack_name: 'X', defense_name: null, started_at,
      members: [member, defender, { ...member, id: 3, name: 'C' }], waiting: [], offers: [],
    };
    const diplomacy = {
      alliances: [{ id: 1, name: 'X', color_id: 0, members: [1, 3] }],
      ...EMPTY_DIPLOMACY, wars: [{ war_id: 1, faction_a: 2, faction_b: 3, started_at }],
    };
    const parent = { ...campaign, id: 10, parent_id: 10, group_info: {
      attack_name: '甲盟', defense_name: null, archived: [],
      history: [{ at: started_at, entrant: null, attack_alliance: 1, defense_alliance: 0, round: 2, peak: 3, world: 0 }],
    } };
    const child = { ...campaign, id: 20, parent_id: 10, offers: [{ id: 1, from: 2, to: 1 }] };
    renderModal({ user, diplomacy: { ...diplomacy, campaigns: [parent, child] } });
    expect(container.textContent).toContain('第2次甲盟対B戦争（戦線#20）');
    expect(container.textContent).not.toContain('戦線#10');
    renderModal({ user, diplomacy: { ...diplomacy, campaigns: [child] } });
    expect(container.textContent).toContain('統合戦争#10（戦線#20）');

    renderModal({ user, diplomacy: { ...diplomacy, campaigns: [{ ...campaign, offers: [{ id: 1, from: 2, to: 1 }] }] } });
    expect(container.textContent).toContain('一括停戦の提案が届いています');
    expect(container.textContent).not.toContain('現在対応が必要な');

    renderModal({ user, diplomacy: { ...diplomacy, campaigns: [{
      ...campaign, members: [{ ...member, joined: 0 }, ...campaign.members.slice(1)],
    }] } });
    expect(container.textContent).toContain('参戦する');
    expect(container.textContent).not.toContain('現在対応が必要な');

    renderModal({ user, diplomacy: { ...diplomacy, campaigns: [campaign] } });
    expect(container.textContent).toContain('現在対応が必要な');
  });

  it('カテゴリタブで通知一覧を絞り込み、空カテゴリ表示と履歴クリア時のタブ復帰が行われる', async () => {
    const notifications = [
      makeNotif('w1', 'war', '開戦通知', false),
      makeNotif('d1', 'ceasefire', '停戦通知', true),
    ];
    const onClearHistory = vi.fn();

    renderModal({ notifications, onClearHistory });
    await flushEffects();

    expect(container.textContent).toContain('受信した通知履歴 (2)');
    expect(container.textContent).toContain('開戦通知');
    expect(container.textContent).toContain('停戦通知');

    // 戦争タブに絞り込み
    await clickTab('戦争・侵略');
    expect(container.textContent).toContain('受信した通知履歴 (1 / 2)');
    expect(container.textContent).toContain('開戦通知');
    expect(container.textContent).not.toContain('停戦通知');

    // 該当なしのカテゴリ
    await clickTab('システム');
    expect(container.textContent).toContain('受信した通知履歴 (0 / 2)');
    expect(container.textContent).toContain('このカテゴリの通知履歴はありません。');

    // 履歴クリアで「すべて」タブへ戻る
    const clearBtn = container
      .findAll((el) => el.tagName === 'BUTTON')
      .find((b) => b.textContent === '履歴をクリア');
    expect(clearBtn).toBeDefined();
    clearBtn!.click();
    await flushEffects();

    expect(onClearHistory).toHaveBeenCalledTimes(1);
    const allTab = container
      .findAll((el) => el.tagName === 'BUTTON' && el.getAttribute('role') === 'tab')
      .find((b) => b.textContent.startsWith('すべて'));
    expect(allTab?.getAttribute('aria-selected')).toBe('true');
  });

  it.each(['timer', 'close'])('停戦は表示中の提案IDだけを既読にする %s', async mode => {
    const mark = vi.fn();
    const show = async (id: number) => {
      renderModal({
        user: { faction_id: 1, permissions: { can_ceasefire: true } } as NotificationsModalProps['user'],
        diplomacy: { ...EMPTY_DIPLOMACY, ceasefire_proposals: [
          { id, from_faction_id: 2, to_faction_id: 1, created_at: '' },
        ] } as NotificationsModalProps['diplomacy'],
        notifications: [2, undefined].map(proposal => ({
          ...makeNotif(String(proposal), 'ceasefire', '新提案'), actionKind: 'ceasefire_offer' as const,
          actionTargetId: 2, ceasefireProposalId: proposal,
        })),
        onMarkReadByIds: mark,
      });
      await flushEffects();
      if (mode === 'timer') vi.advanceTimersByTime(2600);
      else render(null, container as unknown as Element);
      await flushEffects();
    };
    await show(1);
    expect(mark).not.toHaveBeenCalled();
    await show(2);
    expect(mark).toHaveBeenCalledWith(new Set(['2']));
  });

  it('支払要求は同じ盤面の本人が該当提案を開けるまで表示・閉じる操作で既読にしない', async () => {
    const mark = vi.fn();
    const props = {
      user: { id: 7, season_id: 1, map_generation: 2, faction_id: 1, permissions: { is_leader: true } } as NotificationsModalProps['user'],
      notifications: [{ ...makeNotif('p', 'diplomacy', '要求'), actionKind: 'point_request' as const,
        pointProposalId: 9, actionTargetId: 2 }],
      onMarkReadByIds: mark, onOpenPoints: vi.fn(),
    };
    const diplomacy = { ...EMPTY_DIPLOMACY, viewer_user_id: 7, viewer_faction_id: 1,
      season_id: 1, map_generation: 2, points_generation: '3',
      point_proposals: [{ id: 9, from_faction_id: 1, to_faction_id: 2, from_faction_name: '赤', to_faction_name: '青', amount: 100, created_at: '' }] };
    for (const stale of [EMPTY_DIPLOMACY, { ...diplomacy, viewer_user_id: 8 },
        { ...diplomacy, map_generation: 3 }, { ...diplomacy, point_proposals: [{ ...diplomacy.point_proposals[0], id: 8 }] }]) {
      renderModal({ ...props, diplomacy: stale });
      await flushEffects();
      vi.advanceTimersByTime(3000);
      render(null, container as unknown as Element);
      await flushEffects();
      expect(mark).not.toHaveBeenCalled();
    }
    renderModal({ ...props, diplomacy });
    await flushEffects();
    vi.advanceTimersByTime(2500);
    expect(mark).toHaveBeenCalledWith(new Set(['p']));
  });

  it('別タブへ切り替えてモーダルを閉じても、非表示タブの未読通知は既読化されない', async () => {
    let items = [
      makeNotif('w1', 'war', '開戦通知', false),
      makeNotif('d1', 'ceasefire', '停戦通知', false),
    ];
    const markedBatches: string[][] = [];
    const onMarkReadByIds = vi.fn((ids: ReadonlySet<string>) => {
      markedBatches.push([...ids]);
      items = items.map((n) => (ids.has(n.id) ? { ...n, read: true } : n));
      renderModal({ notifications: items, onMarkReadByIds });
    });

    renderModal({ notifications: items, onMarkReadByIds });
    await flushEffects();

    // 2.5秒未満で「戦争・侵略」タブへ切り替え
    vi.advanceTimersByTime(500);
    await clickTab('戦争・侵略');

    // 2.5秒経過で表示中の w1 のみ既読化され、外交タブの d1 は未読のまま
    vi.advanceTimersByTime(2500);
    await flushEffects();
    expect(markedBatches).toEqual([['w1']]);

    // モーダルを閉じても非表示タブの d1 は既読化されない
    render(null, container as unknown as Element);
    await flushEffects();
    expect(markedBatches).toEqual([['w1']]);
  });

  it('タブを離脱してすぐ再訪した場合、古い自動既読タイマーが持ち越されず2.5秒が再計測される', async () => {
    let items = [makeNotif('w1', 'war', '開戦通知', true)];
    const markedBatches: string[][] = [];
    const onMarkReadByIds = vi.fn((ids: ReadonlySet<string>) => {
      markedBatches.push([...ids]);
      items = items.map((n) => (ids.has(n.id) ? { ...n, read: true } : n));
      renderModal({ notifications: items, onMarkReadByIds });
    });

    renderModal({ notifications: items, onMarkReadByIds });
    await flushEffects();

    // 「戦争・侵略」タブ表示中に新しい外交未読通知 d2 が届く
    await clickTab('戦争・侵略');
    items = [makeNotif('d2', 'ceasefire', '新着停戦', false), ...items];
    renderModal({ notifications: items, onMarkReadByIds });
    await flushEffects();

    // 0s: 外交タブを開く -> 0.1s: 勢力タブへ離脱 -> 2.4s: 外交タブへ再訪
    await clickTab('外交');
    vi.advanceTimersByTime(100);
    await clickTab('勢力');
    vi.advanceTimersByTime(2300);
    await clickTab('外交');

    // 初回訪問から2.5秒時点（再訪から0.1秒）ではまだ既読化されない
    vi.advanceTimersByTime(100);
    await flushEffects();
    expect(markedBatches).toEqual([]);

    // 再訪から2.4秒未満でもまだ既読化されず、2.5秒到達で既読化される
    vi.advanceTimersByTime(2300);
    await flushEffects();
    expect(markedBatches).toEqual([]);

    vi.advanceTimersByTime(100);
    await flushEffects();
    expect(markedBatches).toEqual([['d2']]);
  });

  it('トースト通知の ON/OFF トグルで設定を切り替えられる', async () => {
    setToastDisabled(false);
    renderModal();
    await flushEffects();

    const getToggle = () =>
      container.findAll(
        (el) => el.tagName === 'BUTTON' && el.getAttribute('aria-label') === 'トースト通知'
      )[0];

    expect(getToggle().textContent).toBe('ON');
    expect(isToastDisabled()).toBe(false);

    getToggle().click();
    await flushEffects();
    expect(getToggle().textContent).toBe('OFF');
    expect(isToastDisabled()).toBe(true);

    getToggle().click();
    await flushEffects();
    expect(getToggle().textContent).toBe('ON');
    expect(isToastDisabled()).toBe(false);
  });

  it('browserNotifFeedback をトーストOFF時にもインライン表示する', async () => {
    setToastDisabled(true);
    renderModal({
      browserNotifFeedback: {
        text: 'ブラウザの通知権限がブロックされています。ブラウザの設定から許可してください',
        tone: 'error',
      },
    });
    await flushEffects();

    const alerts = container.findAll((el) => el.getAttribute('role') === 'alert');
    expect(alerts.some((el) => el.textContent.includes('ブラウザの通知権限がブロックされています'))).toBe(true);
    setToastDisabled(false);
  });

  it('先行購読者がいる状態で描画から購読開始の間に他タブ変更が起きても表示と操作が一致する', async () => {
    const storageMap = new Map<string, string>();
    const storageHandlers: Array<(ev: StorageEvent) => void> = [];
    const origAdd = (fakeWin as Record<string, unknown>).addEventListener;
    const origRemove = (fakeWin as Record<string, unknown>).removeEventListener;
    vi.stubGlobal('localStorage', {
      getItem: (k: string) => storageMap.get(k) ?? null,
      setItem: (k: string, v: string) => storageMap.set(k, String(v)),
      removeItem: (k: string) => storageMap.delete(k),
    });
    Object.assign(fakeWin, {
      addEventListener: (type: string, cb: (ev: StorageEvent) => void) => {
        if (type === 'storage') storageHandlers.push(cb);
      },
      removeEventListener: (type: string, cb: (ev: StorageEvent) => void) => {
        if (type === 'storage') {
          const idx = storageHandlers.indexOf(cb);
          if (idx >= 0) storageHandlers.splice(idx, 1);
        }
      },
    });

    const unsubOther = subscribeToastDisabled(vi.fn());
    setToastDisabled(false);
    try {
      // 1) 初回描画（この時点では ON）
      renderModal();
      const getToggle = () =>
        container.findAll(
          (el) => el.tagName === 'BUTTON' && el.getAttribute('aria-label') === 'トースト通知'
        )[0];
      expect(getToggle().textContent).toBe('ON');
      expect(getToggle().getAttribute('aria-pressed')).toBe('true');

      // 2) useEffect の購読開始前に別タブが OFF に変更して storage イベントが先行購読者へ届く
      storageMap.set('seiryokuzu_toast_disabled', '1');
      for (const h of [...storageHandlers]) {
        h({ key: 'seiryokuzu_toast_disabled', newValue: '1' } as StorageEvent);
      }
      expect(isToastDisabled()).toBe(true);

      // 3) useEffect が実行されて購読開始 -> OFF に同期される
      await flushEffects();
      expect(getToggle().textContent).toBe('OFF');
      expect(getToggle().getAttribute('aria-pressed')).toBe('false');

      // 4) 次のクリックで正しく ON へ反転する
      getToggle().click();
      await flushEffects();
      expect(getToggle().textContent).toBe('ON');
      expect(getToggle().getAttribute('aria-pressed')).toBe('true');
      expect(isToastDisabled()).toBe(false);
    } finally {
      unsubOther();
      setToastDisabled(false);
      Object.assign(fakeWin, { addEventListener: origAdd, removeEventListener: origRemove });
    }
  });

  it('トースト設定の保存失敗時に警告を表示し、保存成功後に解除する', async () => {
    let shouldFail = true;
    const map = new Map<string, string>();
    vi.stubGlobal('localStorage', {
      getItem: (k: string) => map.get(k) ?? null,
      setItem: (k: string, v: string) => {
        if (shouldFail) throw new Error('QuotaExceededError');
        map.set(k, String(v));
      },
      removeItem: (k: string) => {
        if (shouldFail) throw new Error('SecurityError');
        map.delete(k);
      },
    });
    setToastDisabled(false);
    renderModal();
    await flushEffects();

    const getToggle = () =>
      container.findAll(
        (el) => el.tagName === 'BUTTON' && el.getAttribute('aria-label') === 'トースト通知'
      )[0];
    const hasSaveWarning = () =>
      container
        .findAll((el) => el.getAttribute('role') === 'alert')
        .some((el) => el.textContent.includes('このタブのみ適用'));

    getToggle().click();
    await flushEffects();
    expect(getToggle().textContent).toBe('OFF');
    expect(hasSaveWarning()).toBe(true);

    shouldFail = false;
    getToggle().click();
    await flushEffects();
    expect(getToggle().textContent).toBe('ON');
    expect(hasSaveWarning()).toBe(false);
  });
});
