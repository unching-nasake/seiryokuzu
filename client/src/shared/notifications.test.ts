import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServerNotificationItem } from './api';
import {
  applyNotificationsReadEvent,
  arrayBufferToBase64Url,
  BG_SOUND_DEDUP_KEY,
  BROWSER_NOTIF_DEDUP_KEY,
  claimBrowserNotifSlot,
  clearBrowserNotifDedupStorage,
  clearStoredLastFaction,
  clearStoredNotifications,
  computeNotificationBadgeCount,
  computeNotifTag,
  computeReadSyncPlan,
  extractPushSubscriptionKeys,
  filterNotificationsByCategory,
  getNotificationCategory,
  trimNotificationsByCategory,
  hashNotifFingerprint,
  hasAnyVisibleTab,
  LAST_FACTION_STORAGE_KEY,
  loadStoredLastFaction,
  loadStoredNotifications,
  mergeServerNotifications,
  NOTIF_STORAGE_KEY,
  NOTIFICATION_CATEGORY_TABS,
  pruneAndParseVisibleTabs,
  reconcileCeasefireItems,
  reconcileCessionItems,
  reconcileJoinRequestItems,
  resolveNotificationHighlight,
  sameNotificationEvent,
  sanitizeHighlightCells,
  saveStoredLastFaction,
  saveStoredNotifications,
  setTabVisiblePresence,
  setTabVisiblePresenceAsync,
  summarizeNotificationCategories,
  urlBase64ToUint8Array,
  VISIBLE_TABS_STORAGE_KEY,
} from './notifications';
import type { DiplomacyState, NotificationItem, UserProfile } from './protocol';

function createMemoryStorage(): Storage {
  const store = new Map<string, string>();
  return {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      return store.has(key) ? (store.get(key) ?? null) : null;
    },
    key(index: number) {
      return Array.from(store.keys())[index] ?? null;
    },
    removeItem(key: string) {
      store.delete(key);
    },
    setItem(key: string, value: string) {
      store.set(key, String(value));
    },
  };
}

function makeUser(overrides?: Partial<UserProfile>): UserProfile {
  return {
    id: 1,
    username: 'テストユーザー',
    ap: 50,
    max_ap: 100,
    faction_id: 10,
    auto_paint_enabled: false,
    permissions: {
      is_leader: true,
      is_vice_leader: false,
      can_declare_war: true,
      can_ceasefire: true,
      can_manage_members: true,
      can_recolor: true,
    },
    incoming_join_requests: [],
    outgoing_join_request_faction_ids: [],
    ...overrides,
  };
}

function makeDiplomacy(overrides?: Partial<DiplomacyState>): DiplomacyState {
  return {
    wars: [],
    ceasefire_proposals: [],
    truces: [],
    ...overrides,
  };
}

describe('notifications: プライバシー・重複抑止・可視タブ排他', () => {
  beforeEach(() => {
    vi.stubGlobal('localStorage', createMemoryStorage());
    vi.stubGlobal('sessionStorage', createMemoryStorage());
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-11-28T12:00:00.000Z'));
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('hashNotifFingerprint は16桁の決定論的ハッシュを返し平文を含まない', () => {
    const fp = '1:war:開戦！:「赤帝国」が「青王国」へ宣戦布告しました';
    const h1 = hashNotifFingerprint(fp);
    const h2 = hashNotifFingerprint(fp);
    const hDiff = hashNotifFingerprint('1:war:開戦！:「赤帝国」が「緑共和国」へ宣戦布告しました');

    expect(h1).toMatch(/^[0-9a-f]{16}$/);
    expect(h1).toBe(h2);
    expect(h1).not.toBe(hDiff);
    expect(h1).not.toContain('赤帝国');
    expect(h1).not.toContain('青王国');
  });

  it('computeNotifTag は決定論的なタグを返す', () => {
    const tag1 = computeNotifTag('fp-a');
    const tag2 = computeNotifTag('fp-a');
    const tagB = computeNotifTag('fp-b');
    expect(tag1).toMatch(/^seiryokuzu-notif-[0-9a-f]+$/);
    expect(tag1).toBe(tag2);
    expect(tag1).not.toBe(tagB);
  });

  it('pruneAndParseVisibleTabs / setTabVisiblePresence / hasAnyVisibleTab はTTL超過を除外して判定する', () => {
    const now = Date.now();
    const parsed = pruneAndParseVisibleTabs(
      JSON.stringify({
        fresh: now - 5_000,
        expired: now - 30_000,
        futureSkew: now + 10_000,
        invalid: 'bad',
      }),
      now
    );
    expect(Object.keys(parsed)).toEqual(['fresh']);

    setTabVisiblePresence('tab-1', true);
    setTabVisiblePresence('tab-2', true);
    expect(hasAnyVisibleTab('tab-1')).toBe(true);
    expect(hasAnyVisibleTab('tab-3')).toBe(true);

    setTabVisiblePresence('tab-2', false);
    expect(hasAnyVisibleTab('tab-1')).toBe(false);

    setTabVisiblePresence('tab-1', false);
    expect(localStorage.getItem(VISIBLE_TABS_STORAGE_KEY)).toBeNull();
  });

  it.each(['取得', '拒否'])('終了済みタブの表示状態は遅いロック%sで復活しない', async mode => {
    let finish!: () => void;
    vi.stubGlobal('navigator', { locks: {
      request: (_name: string, update: () => void) => new Promise<void>((resolve, reject) => {
        finish = () => {
          if (mode === '拒否') reject(new Error('unavailable'));
          else { update(); resolve(); }
        };
      }),
    } });
    setTabVisiblePresence('other', true);
    setTabVisiblePresenceAsync('closing', true);
    setTabVisiblePresence('closing', false);
    finish();
    await Promise.resolve();
    expect(hasAnyVisibleTab('other')).toBe(false);
    expect(hasAnyVisibleTab('closing')).toBe(true);
  });

  it('壊れた重複抑止情報を次の通知で修復する', () => {
    for (const storageKey of [BROWSER_NOTIF_DEDUP_KEY, BG_SOUND_DEDUP_KEY]) {
      localStorage.setItem(storageKey, '{');
      expect(claimBrowserNotifSlot('event', { storageKey })).toBe(true);
      expect(claimBrowserNotifSlot('event', { storageKey })).toBe(false);
    }
  });

  it('claimBrowserNotifSlot は3秒間の重複を抑止しハッシュのみ保存、最大30件保持してクリア可能', () => {
    const secretFp = '5:war:秘密プレイヤー:秘密勢力';
    expect(claimBrowserNotifSlot(secretFp)).toBe(true);
    expect(claimBrowserNotifSlot(secretFp)).toBe(false);

    const raw = localStorage.getItem(BROWSER_NOTIF_DEDUP_KEY) ?? '';
    expect(raw).not.toContain('秘密プレイヤー');
    expect(raw).not.toContain('秘密勢力');

    vi.advanceTimersByTime(3001);
    expect(claimBrowserNotifSlot(secretFp)).toBe(true);

    // 他可視タブが存在する場合、requireNoVisibleTab: true は抑止される
    setTabVisiblePresence('other-tab', true);
    expect(
      claimBrowserNotifSlot('another-event', {
        requireNoVisibleTab: true,
        excludeTabId: 'self-tab',
      })
    ).toBe(false);
    setTabVisiblePresence('other-tab', false);

    // 30件を超える場合は直近30件へトリムされる
    for (let i = 0; i < 40; i++) {
      expect(claimBrowserNotifSlot(`bulk-${i}`, { storageKey: BG_SOUND_DEDUP_KEY })).toBe(true);
    }
    const storedSound = JSON.parse(localStorage.getItem(BG_SOUND_DEDUP_KEY) ?? '{}') as {
      entries?: unknown[];
    };
    expect(storedSound.entries?.length).toBe(30);

    clearBrowserNotifDedupStorage();
    expect(localStorage.getItem(BROWSER_NOTIF_DEDUP_KEY)).toBeNull();
    expect(localStorage.getItem(BG_SOUND_DEDUP_KEY)).toBeNull();
    expect(claimBrowserNotifSlot(secretFp)).toBe(true);
  });
});

describe('notifications: Web Push 鍵エンコード・抽出', () => {
  it('urlBase64ToUint8Array と arrayBufferToBase64Url が65バイト公開鍵を往復変換できる', () => {
    const keyBytes = new Uint8Array(65);
    keyBytes[0] = 0x04;
    for (let i = 1; i < 65; i++) {
      keyBytes[i] = (i * 19 + 251) & 0xff;
    }
    const b64u = arrayBufferToBase64Url(keyBytes.buffer);
    expect(b64u).not.toContain('=');
    expect(b64u).toMatch(/^[A-Za-z0-9_-]+$/);

    const decoded = urlBase64ToUint8Array(b64u);
    expect(Array.from(decoded)).toEqual(Array.from(keyBytes));
    expect(arrayBufferToBase64Url(null)).toBe('');
  });

  it('extractPushSubscriptionKeys は有効な購読から鍵を抽出し欠損時は null を返す', () => {
    const p256 = new Uint8Array([4, 250, 251, 255]).buffer;
    const auth = new Uint8Array([1, 2, 254, 255]).buffer;
    const validSub = {
      endpoint: 'https://fcm.googleapis.com/fcm/send/abc',
      getKey(name: 'p256dh' | 'auth') {
        return name === 'p256dh' ? p256 : auth;
      },
    } as unknown as PushSubscription;

    expect(extractPushSubscriptionKeys(validSub)).toEqual({
      endpoint: 'https://fcm.googleapis.com/fcm/send/abc',
      p256dh: arrayBufferToBase64Url(p256),
      auth: arrayBufferToBase64Url(auth),
    });

    const missingAuth = {
      endpoint: 'https://fcm.googleapis.com/fcm/send/abc',
      getKey(name: 'p256dh' | 'auth') {
        return name === 'p256dh' ? p256 : null;
      },
    } as unknown as PushSubscription;
    expect(extractPushSubscriptionKeys(missingAuth)).toBeNull();

    const emptyEndpoint = {
      endpoint: '',
      getKey(name: 'p256dh' | 'auth') {
        return name === 'p256dh' ? p256 : auth;
      },
    } as unknown as PushSubscription;
    expect(extractPushSubscriptionKeys(emptyEndpoint)).toBeNull();
  });
});

describe('notifications: sessionStorage 永続化と不正値フィルタ', () => {
  beforeEach(() => {
    vi.stubGlobal('localStorage', createMemoryStorage());
    vi.stubGlobal('sessionStorage', createMemoryStorage());
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('保存済み支払要求は外交先着・履歴再取得後とも要対応1件だけを数える', () => {
    const history = [{ id: 4, kind: 'diplomacy', title: '支払要求', message: '要求',
      action_kind: 'point_request' as const, action_target_id: 8, read: false, created_at: '2026-11-28T10:00:00Z' }];
    saveStoredNotifications({ userId: 1, seasonId: 3, items: mergeServerNotifications([], history).merged });
    const stored = loadStoredNotifications()!.items;
    const diplomacy = makeDiplomacy({ point_proposals: [{ id: 8, from_faction_id: 10, to_faction_id: 20,
      from_faction_name: 'A', to_faction_name: 'B', amount: 50, created_at: history[0].created_at }] });
    for (const notifications of [stored, mergeServerNotifications(stored, history).merged]) {
      expect(notifications).toMatchObject([{ actionKind: 'point_request', actionTargetId: 8 }]);
      expect(computeNotificationBadgeCount({ user: makeUser(), phase: 'active', diplomacy, notifications }))
        .toMatchObject({ badgeCount: 1, unreadOther: 0 });
      expect(computeNotificationBadgeCount({ user: null, phase: 'active', diplomacy, notifications }).badgeCount).toBe(0);
    }
  });

  it('saveStoredNotifications / loadStoredNotifications は serverId を保持し不正値除外とカテゴリ別30件上限を行う', () => {
    const rawMixed = {
      userId: 7,
      seasonId: 3,
      items: [
        {
          id: 'srv:101',
          serverId: 101,
          kind: 'join_request',
          title: '参加申請',
          message: 'u2 から申請',
          createdAt: '2026-11-28T10:00:00Z',
          read: false,
          actionKind: 'join_request',
          actionTargetId: 2,
        },
        // 不正 kind は除外
        {
          id: 'bad-kind',
          kind: 'unknown',
          title: 'x',
          message: 'y',
          createdAt: '2026-11-28T10:00:00Z',
          read: false,
        },
        // 無効な serverId は除去されてアイテム自体は復元
        {
          id: 'loc:1',
          serverId: -5,
          kind: 'info',
          title: 'フェーズ',
          message: 'msg',
          createdAt: '2026-11-28T10:00:00Z',
          read: true,
        },
      ],
    };
    sessionStorage.setItem(NOTIF_STORAGE_KEY, JSON.stringify(rawMixed));
    const loaded = loadStoredNotifications();
    expect(loaded).not.toBeNull();
    expect(loaded?.items).toHaveLength(2);
    expect(loaded?.items[0].serverId).toBe(101);
    expect(loaded?.items[1].serverId).toBeUndefined();

    // 同一カテゴリ35件と他カテゴリ2件を保存時は、各カテゴリ最大30件（計32件）を保持する
    const many: NotificationItem[] = [
      ...Array.from({ length: 35 }, (_, idx) => ({
        id: `w-${idx}`,
        kind: 'war' as const,
        title: `W${idx}`,
        message: `M${idx}`,
        createdAt: '2026-11-28T10:00:00Z',
        read: false,
      })),
      {
        id: 'd-1',
        kind: 'ceasefire' as const,
        title: '停戦提案',
        message: 'M',
        createdAt: '2026-11-28T09:00:00Z',
        read: false,
      },
      {
        id: 'f-1',
        kind: 'faction' as const,
        title: '勢力',
        message: 'M',
        createdAt: '2026-11-28T08:00:00Z',
        read: false,
      },
    ];
    saveStoredNotifications({ userId: 7, seasonId: 3, items: many });
    const reloaded = loadStoredNotifications();
    expect(reloaded?.items).toHaveLength(32);
    expect(reloaded?.items.filter((i) => i.kind === 'war')).toHaveLength(30);
    expect(reloaded?.items.some((i) => i.id === 'd-1')).toBe(true);
    expect(reloaded?.items.some((i) => i.id === 'f-1')).toBe(true);

    // 空配列保存で削除、破損JSONでnull
    saveStoredNotifications({ userId: 7, seasonId: 3, items: [] });
    expect(sessionStorage.getItem(NOTIF_STORAGE_KEY)).toBeNull();
    sessionStorage.setItem(NOTIF_STORAGE_KEY, '{broken');
    expect(loadStoredNotifications()).toBeNull();

    clearStoredNotifications();
    expect(sessionStorage.getItem(NOTIF_STORAGE_KEY)).toBeNull();
  });

  it('saveStoredLastFaction / loadStoredLastFaction はユーザー・シーズン一致時のみ復元する', () => {
    saveStoredLastFaction(7, 3, 12);
    expect(loadStoredLastFaction(7, 3)).toBe(12);
    expect(loadStoredLastFaction(8, 3)).toBe(0);
    expect(loadStoredLastFaction(7, 4)).toBe(0);
    expect(loadStoredLastFaction(null, 3)).toBe(0);

    saveStoredLastFaction(7, 3, 0);
    expect(sessionStorage.getItem(LAST_FACTION_STORAGE_KEY)).toBeNull();

    saveStoredLastFaction(7, 3, 15);
    clearStoredLastFaction();
    expect(loadStoredLastFaction(7, 3)).toBe(0);
  });
});

describe('notifications: サーバー通知マージ', () => {
  it('ライブWS通知と60秒以内の同一サーバー通知を重複統合し、ローカル既読を優先同期する', () => {
    const prev: NotificationItem[] = [
      // サーバー一覧から消えた旧サーバー行は取り除かれる
      {
        id: 'srv:1',
        serverId: 1,
        kind: 'info',
        title: '削除済み',
        message: 'old',
        createdAt: '2026-11-28T09:00:00Z',
        read: false,
      },
      // ローカル既読済みのライブ通知（25秒差のサーバー通知と統合）
      {
        id: 'ws-live-1',
        kind: 'war',
        title: '開戦！',
        message: '「A」が「B」へ宣戦布告しました',
        createdAt: '2026-11-28T11:00:25Z',
        read: true,
      },
      // 70秒差の同一文言通知（別件として両方残る）
      {
        id: 'ws-live-2',
        kind: 'war',
        title: '開戦！',
        message: '「A」が「B」へ宣戦布告しました',
        createdAt: '2026-11-28T10:58:40Z',
        read: false,
      },
      // クライアント限定（フェーズ遷移）は保持される
      {
        id: 'local-phase',
        kind: 'info',
        title: '開催フェーズ開始',
        message: '開始しました',
        createdAt: '2026-11-28T11:05:00Z',
        read: false,
      },
    ];

    const serverItems: ServerNotificationItem[] = [
      {
        id: 50,
        kind: 'war',
        title: '開戦！',
        message: '「A」が「B」へ宣戦布告しました',
        action_kind: null,
        action_target_id: null,
        read: false,
        created_at: '2026-11-28T11:00:00Z',
      },
      {
        id: 51,
        kind: 'join_request',
        title: '参加申請',
        message: '新メンバー から参加申請が届きました',
        action_kind: 'join_request',
        action_target_id: 99,
        read: false,
        created_at: '2026-11-28T11:06:00Z',
      },
    ];

    const res = mergeServerNotifications(prev, serverItems);
    expect(res.syncReadIds).toEqual([50]);
    expect(res.removedIds).toContain('srv:1');
    expect(res.removedIds).toContain('ws-live-1');
    expect(res.addedServerIds).toEqual(['srv:51', 'srv:50']);
    expect(res.merged.map((n) => n.id)).toEqual([
      'srv:51',
      'local-phase',
      'srv:50',
      'ws-live-2',
    ]);
    expect(res.merged.find((n) => n.id === 'srv:50')?.read).toBe(true);
    expect(res.merged.find((n) => n.id === 'srv:51')?.actionTargetId).toBe(99);
  });

  it('同時刻の通知は serverId 降順で並び、各カテゴリ30件を超える古い通知を切り捨てる（他カテゴリは押し出されない）', () => {
    const serverItems: ServerNotificationItem[] = [
      {
        id: 1,
        kind: 'ceasefire',
        title: '古い停戦提案',
        message: 'body',
        action_kind: null,
        action_target_id: null,
        read: false,
        created_at: '2026-11-28T11:00:00Z',
      },
      ...Array.from({ length: 32 }, (_, i) => ({
        id: i + 2,
        kind: 'war',
        title: `侵攻#${i + 1}`,
        message: 'body',
        action_kind: null,
        action_target_id: null,
        read: false,
        created_at: '2026-11-28T12:00:00Z',
      })),
    ];
    const res = mergeServerNotifications([], serverItems);
    expect(res.merged).toHaveLength(31);
    expect(res.merged[0].serverId).toBe(33);
    expect(res.merged[29].serverId).toBe(4);
    expect(res.merged[30].serverId).toBe(1);
    expect(res.removedIds).toEqual(['srv:3', 'srv:2']);
  });
});

describe('notifications: 要対応通知の整合（Reconciliation）', () => {
  it('reconcileJoinRequestItems はリクエスト開始以前の解決済み・権限喪失通知のみ既読化する', () => {
    const seqMap = new Map<string, number>([
      ['jr-old-resolved', 2],
      ['jr-old-active', 3],
      ['jr-newer-than-req', 6],
    ]);
    const list: NotificationItem[] = [
      {
        id: 'jr-old-resolved',
        kind: 'join_request',
        title: '参加申請',
        message: 'u2',
        createdAt: '2026-11-28T10:00:00Z',
        read: false,
        actionKind: 'join_request',
        actionTargetId: 2,
      },
      {
        id: 'jr-old-active',
        kind: 'join_request',
        title: '参加申請',
        message: 'u3',
        createdAt: '2026-11-28T10:01:00Z',
        read: false,
        actionKind: 'join_request',
        actionTargetId: 3,
      },
      {
        id: 'jr-newer-than-req',
        kind: 'join_request',
        title: '参加申請',
        message: 'u4',
        createdAt: '2026-11-28T10:02:00Z',
        read: false,
        actionKind: 'join_request',
        actionTargetId: 4,
      },
    ];

    const meActive = makeUser({
      incoming_join_requests: [
        { id: 10, faction_id: 10, user_id: 3, username: 'u3', created_at: '2026-11-28T10:01:00Z' },
      ],
    });
    const res1 = reconcileJoinRequestItems(list, seqMap, meActive, 4);
    expect(res1.map((n) => n.read)).toEqual([true, false, false]);
    expect(reconcileJoinRequestItems(res1, seqMap, meActive, 4)).toBe(res1);

    // メンバー管理権限を失った場合も seq <= 4 の通知は既読化、seq=6 は維持
    const meRevoked = makeUser({
      permissions: {
        is_leader: false,
        is_vice_leader: false,
        can_declare_war: false,
        can_ceasefire: false,
        can_manage_members: false,
        can_recolor: false,
      },
      incoming_join_requests: [],
    });
    const res2 = reconcileJoinRequestItems(res1, seqMap, meRevoked, 4);
    expect(res2.map((n) => n.read)).toEqual([true, true, false]);
  });

  it('reconcileCeasefireItems は提案解決・権限喪失・無所属化時にシーケンス境界を守って既読化する', () => {
    const seqMap = new Map<string, number>([
      ['cf-resolved', 2],
      ['cf-active', 3],
      ['cf-newer', 8],
    ]);
    const list: NotificationItem[] = [
      {
        id: 'cf-resolved',
        kind: 'ceasefire',
        title: '停戦提案',
        message: 'from 20',
        createdAt: '2026-11-28T10:00:00Z',
        read: false,
        actionKind: 'ceasefire_offer',
        actionTargetId: 20,
      },
      {
        id: 'cf-active',
        kind: 'ceasefire',
        title: '停戦提案',
        message: 'from 30',
        createdAt: '2026-11-28T10:01:00Z',
        read: false,
        actionKind: 'ceasefire_offer',
        actionTargetId: 30,
      },
      {
        id: 'cf-newer',
        kind: 'ceasefire',
        title: '停戦提案',
        message: 'from 40',
        createdAt: '2026-11-28T10:02:00Z',
        read: false,
        actionKind: 'ceasefire_offer',
        actionTargetId: 40,
      },
    ];
    const diplomacy = makeDiplomacy({
      ceasefire_proposals: [
        { id: 1, from_faction_id: 30, to_faction_id: 10, created_at: '2026-11-28T10:01:00Z' },
      ],
    });

    const sameSender = [1, 2].map(ceasefireProposalId => ({ ...list[1], ceasefireProposalId }));
    expect(reconcileCeasefireItems(sameSender, seqMap, diplomacy, 10, true, 5)
      .map(n => n.read)).toEqual([false, true]);

    const res1 = reconcileCeasefireItems(list, seqMap, diplomacy, 10, true, 5, 5);
    expect(res1.map((n) => n.read)).toEqual([true, false, false]);

    // 停戦権限喪失・無所属化時（permSeqAtStart = 5）は seq <= 5 を既読化
    const res2 = reconcileCeasefireItems(res1, seqMap, diplomacy, 0, false, 5, 5);
    expect(res2.map((n) => n.read)).toEqual([true, true, false]);
  });
});

describe('notifications: 既読同期計画・WSイベント適用・バッジ集計', () => {
  it('computeReadSyncPlan は残存未読の有無にかかわらず対象 serverId のみ同期し all を立てない', () => {
    const items: NotificationItem[] = [
      {
        id: 'srv:10',
        serverId: 10,
        kind: 'war',
        title: 't1',
        message: 'm1',
        createdAt: '2026-11-28T10:00:00Z',
        read: false,
      },
      {
        id: 'srv:11',
        serverId: 11,
        kind: 'faction',
        title: 't2',
        message: 'm2',
        createdAt: '2026-11-28T10:01:00Z',
        read: false,
      },
      {
        id: 'local-1',
        kind: 'info',
        title: 't3',
        message: 'm3',
        createdAt: '2026-11-28T10:02:00Z',
        read: true,
      },
    ];

    const noop = computeReadSyncPlan(items, new Set(['local-1']));
    expect(noop.changed).toBe(false);
    expect(noop.next).toBe(items);

    const partial = computeReadSyncPlan(items, new Set(['srv:10']));
    expect(partial.changed).toBe(true);
    expect(partial.syncIds).toEqual([10]);
    expect(partial.next[0].read).toBe(true);
    expect(partial.next[1].read).toBe(false);

    const complete = computeReadSyncPlan(partial.next, new Set(['srv:11']));
    expect(complete.changed).toBe(true);
    expect(complete.syncIds).toEqual([11]);
  });

  it('applyNotificationsReadEvent は all / ids 指定および不正ペイロードを正しく処理する', () => {
    const items: NotificationItem[] = [
      {
        id: 'srv:10',
        serverId: 10,
        kind: 'war',
        title: 't1',
        message: 'm1',
        createdAt: '2026-11-28T10:00:00Z',
        read: false,
      },
      {
        id: 'local-unread',
        kind: 'info',
        title: 't2',
        message: 'm2',
        createdAt: '2026-11-28T10:01:00Z',
        read: false,
      },
    ];

    const invalid = applyNotificationsReadEvent(items, { ids: [-1, 'bad'] });
    expect(invalid.changed).toBe(false);
    expect(invalid.remainingUnread).toBe(2);

    const byIds = applyNotificationsReadEvent(items, { all: false, ids: [10] });
    expect(byIds.changed).toBe(true);
    expect(byIds.remainingUnread).toBe(1);
    expect(byIds.next[0].read).toBe(true);
    expect(byIds.next[1].read).toBe(false);

    const allRead = applyNotificationsReadEvent(byIds.next, { all: true });
    expect(allRead.changed).toBe(true);
    expect(allRead.remainingUnread).toBe(0);
    expect(allRead.next.every((n) => n.read)).toBe(true);
  });

  it('未処理の加盟申請は現盟主の主・副主だけに履歴と重複せず残る', () => {
    const diplomacy = makeDiplomacy({ alliances: [{ id: 1, members: [10, 11], color_id: 1, name: 'A' }],
      alliance_requests: [{ id: 1, alliance_id: 1, faction_id: 12 }] });
    for (const read of [false, true]) {
      const notifications: NotificationItem[] = [{ kind: 'faction', title: '同盟加盟申請', id: '1', read, createdAt: '', message: '' }];
      const count = (user: UserProfile) => computeNotificationBadgeCount({ user, diplomacy, notifications, phase: 'active' });
      const leader = makeUser();
      const member = { ...leader.permissions, is_leader: false };
      for (const user of [leader, makeUser({ permissions: { ...member, is_vice_leader: true } })]) {
        expect(count(user)).toMatchObject({ allianceActionCount: 1, badgeCount: 1 });
      }
      for (const user of [makeUser({ permissions: member }), makeUser({ faction_id: 11 }), makeUser({ faction_id: 12 })]) {
        expect(count(user).allianceActionCount).toBe(0);
      }
    }
  });

  it('computeNotificationBadgeCount は active / preparation / frozen フェーズ別に正しく集計する', () => {
    const user = makeUser({
      incoming_join_requests: [
        { id: 1, faction_id: 10, user_id: 101, username: 'a', created_at: '2026-11-28T10:00:00Z' },
        { id: 2, faction_id: 10, user_id: 102, username: 'b', created_at: '2026-11-28T10:01:00Z' },
      ],
    });
    const diplomacy = makeDiplomacy({
      ceasefire_proposals: [
        { id: 3, from_faction_id: 20, to_faction_id: 10, created_at: '2026-11-28T10:00:00Z' },
      ],
    });
    const notifications: NotificationItem[] = [
      {
        id: '1',
        kind: 'join_request',
        title: '参加申請',
        message: 'a',
        createdAt: '2026-11-28T10:00:00Z',
        read: false,
        actionKind: 'join_request',
        actionTargetId: 101,
      },
      {
        id: '2',
        kind: 'war',
        title: '開戦！',
        message: 'war',
        createdAt: '2026-11-28T10:02:00Z',
        read: false,
      },
    ];

    // active: 参加申請(max(2,1)=2) + 停戦提案(max(1,0)=1) + 通常未読(1) = 4
    const activeRes = computeNotificationBadgeCount({
      phase: 'active',
      user,
      diplomacy,
      notifications,
    });
    expect(activeRes.badgeCount).toBe(4);
    const oldInvitation = computeNotificationBadgeCount({
      phase: 'active', user, diplomacy,
      notifications: [...notifications, { ...notifications[1], kind: 'war', title: '参戦要請' }],
    });
    expect(oldInvitation.allianceActionCount).toBe(0);
    expect(oldInvitation.badgeCount).toBe(activeRes.badgeCount);
    const invitations = { ...diplomacy, alliance_invites: [{ id: 1, alliance_id: 2, faction_id: 10 }] };
    for (const read of [false, true]) {
      const result = computeNotificationBadgeCount({
        phase: 'active', user, diplomacy: invitations,
        notifications: [{ ...notifications[1], kind: 'faction', title: '同盟招待', read }],
      });
      expect(result.allianceActionCount).toBe(1);
      expect(result.badgeCount).toBe(4);
    }
    expect(activeRes.canManageJoin).toBe(true);
    expect(activeRes.canManageCeasefire).toBe(true);

    // preparation / frozen: 要対応はロックされて除外、通常未読(1)のみカウント
    const prepRes = computeNotificationBadgeCount({
      phase: 'preparation',
      user,
      diplomacy,
      notifications,
    });
    expect(prepRes.badgeCount).toBe(1);
    expect(prepRes.canManageJoin).toBe(false);
    expect(prepRes.canManageCeasefire).toBe(false);

    const frozenRes = computeNotificationBadgeCount({
      phase: 'frozen',
      user,
      diplomacy,
      notifications,
    });
    expect(frozenRes.badgeCount).toBe(1);
  });

  it('reconcileCessionItems と割譲提案バッジ件数が権限・解決状態に応じて動作する', () => {
    const seqMap = new Map<string, number>([
      ['c1', 1],
      ['c2', 5],
    ]);
    const list: NotificationItem[] = [
      {
        id: 'c1',
        kind: 'cession',
        title: '割譲提案',
        message: 'prop 10',
        createdAt: '2026-11-28T10:00:00Z',
        read: false,
        actionKind: 'cession_offer',
        actionTargetId: 10,
      },
      {
        id: 'c2',
        kind: 'cession',
        title: '割譲提案',
        message: 'prop 20',
        createdAt: '2026-11-28T10:01:00Z',
        read: false,
        actionKind: 'cession_offer',
        actionTargetId: 20,
      },
    ];
    const diplomacy = makeDiplomacy({
      cession_proposals: [
        {
          id: 20,
          from_faction_id: 20,
          to_faction_id: 10,
          mode: 'partial',
          cell_count: 5,
          core_count: 1,
          bbox: [1, 1, 5, 1],
          created_at: '2026-11-28T10:01:00Z',
        },
      ],
    });

    // 提案10は解決済み（一覧にない）なので自動既読、20は残る
    const reconciled = reconcileCessionItems(list, seqMap, diplomacy, 10, true, 3);
    expect(reconciled[0].read).toBe(true);
    expect(reconciled[1].read).toBe(false);

    // 権限がなくなったら全未読の割譲要対応通知を既読化
    const demoted = reconcileCessionItems(reconciled, seqMap, diplomacy, 10, false, 5);
    expect(demoted[1].read).toBe(true);

    // バッジ件数（副主なら可、一般メンバーなら0）
    const viceUser = makeUser({
      permissions: {
        is_leader: false,
        is_vice_leader: true,
        can_declare_war: false,
        can_ceasefire: false,
        can_manage_members: false,
        can_recolor: false,
      },
    });
    const viceBadge = computeNotificationBadgeCount({
      phase: 'active',
      user: viceUser,
      diplomacy,
      notifications: [],
    });
    expect(viceBadge.canManageCession).toBe(true);
    expect(viceBadge.cessionOfferCount).toBe(1);
    expect(viceBadge.badgeCount).toBe(1);

    const plainUser = makeUser({
      permissions: {
        is_leader: false,
        is_vice_leader: false,
        can_declare_war: false,
        can_ceasefire: false,
        can_manage_members: false,
        can_recolor: false,
      },
    });
    const plainBadge = computeNotificationBadgeCount({
      phase: 'active',
      user: plainUser,
      diplomacy,
      notifications: [],
    });
    expect(plainBadge.canManageCession).toBe(false);
    expect(plainBadge.cessionOfferCount).toBe(0);
    expect(plainBadge.badgeCount).toBe(0);
  });

  it('sanitizeHighlightCells / resolveNotificationHighlight / 保存とサーバーマージがハイライト座標を正しく扱う', () => {
    expect(sanitizeHighlightCells(null)).toBeUndefined();
    expect(sanitizeHighlightCells([])).toBeUndefined();
    expect(sanitizeHighlightCells([[-1, 2], ['3', 4], [10, 20], [10, 20], [30, 40]])).toEqual([
      [10, 20],
      [30, 40],
    ]);

    // 新形式（単数）
    expect(
      resolveNotificationHighlight({
        kind: 'war',
        title: '侵略された！',
        message: '「攻撃国」に領土を奪われました！',
        highlightCells: [[12, 34]],
      })
    ).toEqual({
      displayMessage: '「攻撃国」に領土を奪われました！',
      cells: [[12, 34]],
      label: '奪われたマス（1マス）',
    });

    // 新形式（複数）
    expect(
      resolveNotificationHighlight({
        kind: 'war',
        title: '侵略された！',
        message: '「攻撃国」に領土を 3 マス奪われました！',
        highlightCells: [
          [1, 2],
          [3, 4],
          [5, 6],
        ],
      })
    ).toEqual({
      displayMessage: '「攻撃国」に領土を 3 マス奪われました！',
      cells: [
        [1, 2],
        [3, 4],
        [5, 6],
      ],
      label: '奪われたマス（3マス）',
    });

    // 勢力名に座標風の文字が入っていても末尾パターンでなければ誤抽出しない
    expect(
      resolveNotificationHighlight({
        kind: 'war',
        title: '開戦！',
        message: '「国(1, 2)」が「青王国」へ宣戦布告しました',
      })
    ).toEqual({
      displayMessage: '「国(1, 2)」が「青王国」へ宣戦布告しました',
      cells: null,
      label: null,
    });

    // sessionStorage への保存と復元で highlightCells が保持される
    vi.stubGlobal('sessionStorage', createMemoryStorage());
    try {
      const items: NotificationItem[] = [
        {
          id: 'n1',
          kind: 'war',
          title: '侵略された！',
          message: '「攻撃国」に領土を奪われました！',
          createdAt: '2026-11-28T12:00:00.000Z',
          read: false,
          highlightCells: [[15, 25]],
        },
      ];
      saveStoredNotifications({ userId: 1, seasonId: 2, items });
      expect(loadStoredNotifications()?.items[0].highlightCells).toEqual([[15, 25]]);
    } finally {
      vi.unstubAllGlobals();
    }

    // 同一メッセージでも highlightCells が異なる場合は誤マージせず両方残す
    const localOtherCoord: NotificationItem = {
      id: 'loc-other',
      kind: 'war',
      title: '侵略された！',
      message: '「攻撃国」に領土を奪われました！',
      createdAt: '2026-11-28T12:00:00.000Z',
      read: false,
      highlightCells: [[99, 99]],
    };
    const serverItems: ServerNotificationItem[] = [
      {
        id: 77,
        kind: 'war',
        title: '侵略された！',
        message: '「攻撃国」に領土を奪われました！',
        action_kind: null,
        action_target_id: null,
        highlight_cells: [[15, 25]],
        read: false,
        created_at: '2026-11-28T12:00:05.000Z',
      },
    ];
    const merged = mergeServerNotifications([localOtherCoord], serverItems);
    expect(merged.merged).toHaveLength(2);
    expect(merged.merged[0].highlightCells).toEqual([[15, 25]]);
    expect(merged.merged[1].highlightCells).toEqual([[99, 99]]);
  });

  it('reconcileCessionItems と computeNotificationBadgeCount は割譲要求 (direction=request) の受信側のみカウント・既読同期する', () => {
    const seqMap = new Map<string, number>([
      ['req-in', 1],
      ['req-stale', 2],
    ]);
    const list: NotificationItem[] = [
      {
        id: 'req-in',
        kind: 'cession',
        title: '割譲要求',
        message: '「青国」から領土 3 マスの割譲要求が届いています',
        createdAt: '2026-12-01T10:00:00Z',
        read: false,
        actionKind: 'cession_offer',
        actionTargetId: 31,
      },
      {
        id: 'req-stale',
        kind: 'cession',
        title: '割譲要求',
        message: '「緑国」から領土 2 マスの割譲要求が届いています',
        createdAt: '2026-12-01T10:01:00Z',
        read: false,
        actionKind: 'cession_offer',
        actionTargetId: 32,
      },
    ];
    const diplomacy = makeDiplomacy({
      cession_proposals: [
        // 自勢力(10) が割譲元 (from=10) の要求 -> 自勢力にとって受信
        {
          id: 31,
          from_faction_id: 10,
          to_faction_id: 20,
          direction: 'request',
          mode: 'partial',
          cell_count: 3,
          core_count: 0,
          bbox: [1, 1, 3, 1],
          created_at: '2026-12-01T10:00:00Z',
        },
        // 自勢力(10) が要求元 (to=10) として送信中の要求 -> 受信カウントに含めない
        {
          id: 40,
          from_faction_id: 30,
          to_faction_id: 10,
          direction: 'request',
          mode: 'partial',
          cell_count: 4,
          core_count: 0,
          bbox: [4, 4, 7, 4],
          created_at: '2026-12-01T10:02:00Z',
        },
      ],
    });

    const reconciled = reconcileCessionItems(list, seqMap, diplomacy, 10, true, 3);
    expect(reconciled[0].read).toBe(false);
    expect(reconciled[1].read).toBe(true);

    const badge = computeNotificationBadgeCount({
      phase: 'active',
      user: makeUser({ faction_id: 10 }),
      diplomacy,
      notifications: [],
    });
    expect(badge.cessionOfferCount).toBe(1);
    expect(badge.badgeCount).toBe(1);
  });

  it('同盟通知は外交の未読数と保持上限に含める', () => {
    const items: NotificationItem[] = [
      ...[
        '同盟招待', '同盟加盟', '同盟脱退', '同盟除名', '同盟解散', '盟主交代',
        '同盟加盟申請', '同盟加盟申請の結果', '同盟加盟申請の取り下げ',
      ].map(title => ({ kind: 'faction' as const, title })),
      ...['参戦要請', '同盟国の防衛', '同盟防衛'].map(title => ({ kind: 'war' as const, title })),
    ].map(n => ({ ...n, id: n.title, message: '', createdAt: '2026-12-06T00:00:00Z', read: false }));
    expect(filterNotificationsByCategory(items, 'diplomacy')).toEqual(items);
    expect(summarizeNotificationCategories(items).diplomacy).toEqual({ total: 12, unread: 12 });
    expect(trimNotificationsByCategory(items, 1).kept).toEqual([items[0]]);
  });

  it('同盟加盟通知は serverId で厳密に照合し、60秒以内の再加盟へ既読を引き継がない', () => {
    const first: NotificationItem = {
      id: 'srv:101',
      serverId: 101,
      kind: 'faction',
      title: '同盟加盟',
      message: '「勢力C」が同盟に加盟しました。',
      createdAt: '2026-12-27T10:00:00Z',
      read: true,
    };
    const rejoin: NotificationItem = {
      ...first,
      id: 'srv:102',
      serverId: 102,
      createdAt: '2026-12-27T10:00:30Z',
      read: false,
    };
    expect(sameNotificationEvent(first, rejoin)).toBe(false);
    expect(sameNotificationEvent(first, first)).toBe(true);

    const { merged, syncReadIds } = mergeServerNotifications([first], [
      {
        id: 101,
        kind: 'faction',
        title: '同盟加盟',
        message: '「勢力C」が同盟に加盟しました。',
        action_kind: null,
        action_target_id: null,
        proposal_id: null,
        read: true,
        created_at: '2026-12-27T10:00:00Z',
      },
      {
        id: 102,
        kind: 'faction',
        title: '同盟加盟',
        message: '「勢力C」が同盟に加盟しました。',
        action_kind: null,
        action_target_id: null,
        proposal_id: null,
        read: false,
        created_at: '2026-12-27T10:00:30Z',
      },
    ]);
    expect(syncReadIds).toEqual([]);
    expect(merged.find((n) => n.serverId === 101)?.read).toBe(true);
    expect(merged.find((n) => n.serverId === 102)?.read).toBe(false);
  });

  it('getNotificationCategory / filterNotificationsByCategory / summarizeNotificationCategories が全種別を正しく分類・集計する', () => {
    expect(NOTIFICATION_CATEGORY_TABS.map((t) => t.key)).toEqual([
      'all',
      'war',
      'diplomacy',
      'faction',
      'system',
    ]);
    expect(getNotificationCategory({ kind: 'war', title: '' })).toBe('war');
    expect(getNotificationCategory({ kind: 'ceasefire', title: '' })).toBe('diplomacy');
    expect(getNotificationCategory({ kind: 'cession', title: '' })).toBe('diplomacy');
    expect(getNotificationCategory({ kind: 'faction', title: '' })).toBe('faction');
    expect(getNotificationCategory({ kind: 'join_request', title: '' })).toBe('faction');
    expect(getNotificationCategory({ kind: 'info', title: '' })).toBe('system');

    const items: NotificationItem[] = [
      { id: '1', kind: 'war', title: '開戦', message: 'm1', createdAt: '2026-12-06T00:00:00Z', read: false },
      { id: '2', kind: 'war', title: '侵略', message: 'm2', createdAt: '2026-12-06T00:01:00Z', read: true },
      { id: '3', kind: 'ceasefire', title: '停戦', message: 'm3', createdAt: '2026-12-06T00:02:00Z', read: false },
      { id: '4', kind: 'cession', title: '割譲', message: 'm4', createdAt: '2026-12-06T00:03:00Z', read: true },
      { id: '5', kind: 'join_request', title: '申請', message: 'm5', createdAt: '2026-12-06T00:04:00Z', read: false },
      { id: '6', kind: 'faction', title: '勢力', message: 'm6', createdAt: '2026-12-06T00:05:00Z', read: true },
      { id: '7', kind: 'info', title: '通知', message: 'm7', createdAt: '2026-12-06T00:06:00Z', read: false },
    ];

    expect(filterNotificationsByCategory(items, 'all').map((n) => n.id)).toEqual([
      '1',
      '2',
      '3',
      '4',
      '5',
      '6',
      '7',
    ]);
    expect(filterNotificationsByCategory(items, 'war').map((n) => n.id)).toEqual(['1', '2']);
    expect(filterNotificationsByCategory(items, 'diplomacy').map((n) => n.id)).toEqual(['3', '4']);
    expect(filterNotificationsByCategory(items, 'faction').map((n) => n.id)).toEqual(['5', '6']);
    expect(filterNotificationsByCategory(items, 'system').map((n) => n.id)).toEqual(['7']);

    expect(summarizeNotificationCategories(items)).toEqual({
      all: { total: 7, unread: 4 },
      war: { total: 2, unread: 1 },
      diplomacy: { total: 2, unread: 1 },
      faction: { total: 2, unread: 1 },
      system: { total: 1, unread: 1 },
    });

    expect(summarizeNotificationCategories([])).toEqual({
      all: { total: 0, unread: 0 },
      war: { total: 0, unread: 0 },
      diplomacy: { total: 0, unread: 0 },
      faction: { total: 0, unread: 0 },
      system: { total: 0, unread: 0 },
    });
  });

  it('mergeServerNotifications は要対応通知の照合に actionKind と actionTargetId の一致を必須とし、別IDの再提案や対象不明へ既読を引き継がない', () => {
    const localOldCanceled: NotificationItem = {
      id: 'loc-cession-101',
      kind: 'cession',
      title: '割譲提案',
      message: '青国から領土割譲の提案が届きました',
      createdAt: '2026-12-06T00:00:00Z',
      read: true,
      actionKind: 'cession_offer',
      actionTargetId: 101,
    };
    const localUnknownTarget: NotificationItem = {
      id: 'loc-cession-unknown',
      kind: 'cession',
      title: '割譲提案',
      message: '青国から領土割譲の提案が届きました',
      createdAt: '2026-12-06T00:00:10Z',
      read: true,
      actionKind: 'cession_offer',
    };

    const res = mergeServerNotifications(
      [localOldCanceled, localUnknownTarget],
      [
        {
          id: 501,
          kind: 'cession',
          title: '割譲提案',
          message: '青国から領土割譲の提案が届きました',
          created_at: '2026-12-06T00:00:02Z',
          read: false,
          action_kind: 'cession_offer',
          action_target_id: 101,
        },
        {
          id: 502,
          kind: 'cession',
          title: '割譲提案',
          message: '青国から領土割譲の提案が届きました',
          created_at: '2026-12-06T00:00:15Z',
          read: false,
          action_kind: 'cession_offer',
          action_target_id: 102,
        },
        {
          id: 503,
          kind: 'cession',
          title: '割譲提案',
          message: '青国から領土割譲の提案が届きました',
          created_at: '2026-12-06T00:00:20Z',
          read: false,
          action_kind: 'cession_offer',
          action_target_id: null,
        },
      ]
    );

    const bySrvId = new Map(res.merged.filter((n) => n.serverId !== undefined).map((n) => [n.serverId!, n]));
    // 1) 同一 targetId=101 は既読を引き継ぎ DB 同期対象(501)になる
    expect(bySrvId.get(501)?.read).toBe(true);
    expect(res.syncReadIds).toEqual([501]);
    // 2) 別IDの再提案(targetId=102)は同文・近い時刻でも未読のまま
    expect(bySrvId.get(502)?.read).toBe(false);
    // 3) 対象不明(targetId=null)にも既読を移さない
    expect(bySrvId.get(503)?.read).toBe(false);
  });

  it('mergeServerNotifications は共通IDで履歴と照合し、pruneMissingPersisted 時に削除済み永続通知を除きローカル専用と新着を維持する', () => {
    const prev: NotificationItem[] = [
      {
        id: 'srv:601',
        serverId: 601,
        kind: 'war',
        title: '共通IDあり（別タブで既読）',
        message: 'm1',
        createdAt: '2026-12-06T01:00:00Z',
        read: false,
      },
      {
        id: 'srv:602',
        serverId: 602,
        kind: 'war',
        title: '共通IDあり（別タブで削除済み）',
        message: 'm2',
        createdAt: '2026-12-06T01:00:10Z',
        read: false,
      },
      {
        id: 'ws-deleted',
        kind: 'war',
        title: '未紐付け永続通知（別タブで削除済み）',
        message: 'm3',
        createdAt: '2026-12-06T01:00:20Z',
        read: false,
      },
      {
        id: 'ws-new-after-fetch',
        kind: 'war',
        title: 'フェッチ開始後の新着WS通知',
        message: 'm4',
        createdAt: '2026-12-06T01:00:30Z',
        read: false,
      },
      {
        id: 'local-phase',
        localOnly: true,
        kind: 'info',
        title: '開催フェーズ開始',
        message: 'ローカル専用通知',
        createdAt: '2026-12-06T01:00:40Z',
        read: false,
      },
    ];

    const res = mergeServerNotifications(
      prev,
      [
        {
          id: 601,
          kind: 'war',
          title: '共通IDあり（別タブで既読）',
          message: 'm1',
          created_at: '2026-12-06T01:00:00Z',
          read: true,
          action_kind: null,
          action_target_id: null,
        },
      ],
      {
        pruneMissingPersisted: true,
        preserveUnmatchedIds: new Set(['ws-new-after-fetch']),
      }
    );

    expect(res.merged.map((n) => n.id)).toEqual([
      'local-phase',
      'ws-new-after-fetch',
      'srv:601',
    ]);
    expect(res.merged.find((n) => n.id === 'srv:601')?.read).toBe(true);
    expect(res.removedIds).toContain('srv:602');
    expect(res.removedIds).toContain('ws-deleted');
  });

  it('applyNotificationsReadEvent は共通IDで既読化し、照合不能な未紐付け未読永続通知があるときだけ needsRefetch を立てローカル専用を維持する', () => {
    const items: NotificationItem[] = [
      {
        id: 'srv:701',
        serverId: 701,
        kind: 'war',
        title: '共通IDあり',
        message: 'm1',
        createdAt: '2026-12-06T02:00:00Z',
        read: false,
      },
      {
        id: 'ws-unlinked',
        kind: 'war',
        title: '未紐付け永続通知',
        message: 'm2',
        createdAt: '2026-12-06T02:00:05Z',
        read: false,
      },
      {
        id: 'local-only',
        localOnly: true,
        kind: 'info',
        title: '終盤ブースト開始！',
        message: 'm3',
        createdAt: '2026-12-06T02:00:10Z',
        read: false,
      },
    ];

    // 1) 既知の共通IDのみ既読 -> 即時反映され再取得は不要
    const exact = applyNotificationsReadEvent(items, { all: false, ids: [701] });
    expect(exact.changed).toBe(true);
    expect(exact.needsRefetch).toBe(false);
    expect(exact.next.find((n) => n.id === 'srv:701')?.read).toBe(true);
    expect(exact.next.find((n) => n.id === 'local-only')?.read).toBe(false);

    // 2) 未照合IDを含み、未紐付けの未読永続通知がある -> needsRefetch = true
    const unmatched = applyNotificationsReadEvent(exact.next, { all: false, ids: [702] });
    expect(unmatched.changed).toBe(false);
    expect(unmatched.needsRefetch).toBe(true);

    // 3) all: true でもローカル専用通知は維持され、永続通知だけ既読化される
    const allRead = applyNotificationsReadEvent(exact.next, { all: true });
    expect(allRead.changed).toBe(true);
    expect(allRead.needsRefetch).toBe(false);
    expect(allRead.next.find((n) => n.id === 'ws-unlinked')?.read).toBe(true);
    expect(allRead.next.find((n) => n.id === 'local-only')?.read).toBe(false);
    expect(allRead.remainingUnread).toBe(1);

    // 4) 未読がローカル専用のみなら未照合IDでも再取得不要
    const onlyLocalLeft = applyNotificationsReadEvent(allRead.next, { all: false, ids: [999] });
    expect(onlyLocalLeft.needsRefetch).toBe(false);
  });
});

it('旧停戦提案の既読を同文の新提案や識別子なしの履歴へ送らない', () => {
  const row: ServerNotificationItem = { id: 20, kind: 'ceasefire', title: '停戦提案', message: '同文', read: false,
    action_kind: 'ceasefire_offer', action_target_id: 3, created_at: new Date().toISOString() };
  const local = { ...mergeServerNotifications([], [{ ...row, proposal_id: 1 }]).merged[0],
    id: 'local', serverId: undefined, read: true };
  const result = mergeServerNotifications([local], [
    { ...row, proposal_id: 2 }, { ...row, id: 19, proposal_id: 1, read: true },
  ]);
  expect(result.syncReadIds).toEqual([]);
  expect(result.merged.filter(n => !n.read).map(n => n.ceasefireProposalId)).toEqual([2]);
  expect(mergeServerNotifications([local], [row]).syncReadIds).toEqual([]);
});

it('同時刻の講和要求は履歴IDで照合し切断中の新着を未読に保つ', () => {
  const first: NotificationItem = { id:'srv:11', serverId:11, kind:'war', title:'講和会議',
    message:'戦争#1 講和会議：要求が提出されました', createdAt:'2026-12-28T10:00:00Z', read:true };
  expect(sameNotificationEvent(first, {...first})).toBe(true);
  expect(sameNotificationEvent(first, {...first,serverId:12})).toBe(false);
  expect(sameNotificationEvent({...first,serverId:undefined}, {...first,serverId:12})).toBe(false);
  const result = mergeServerNotifications([first], [11,12].map(id => ({ id, kind:'war' as const,
    title:first.title, message:first.message, created_at:first.createdAt, read:id===11,
    action_kind:null, action_target_id:null, proposal_id:null })));
  expect(result.syncReadIds).toEqual([]);
  expect(result.merged.find(n => n.serverId===12)?.read).toBe(false);
});

it.each(['参戦要請', '防衛参戦要請'])('同名戦争の%sは新着順の履歴でも別の要請を既読にしない', title => {
  const first: NotificationItem = { id:'srv:11', serverId:11, kind:'war', title,
    message:'「A・B戦争」への要請', createdAt:'2026-12-28T10:00:00Z', read:true };
  const rows = [12,11].map(id => ({ id, kind:'war' as const, title, message:first.message,
    created_at:first.createdAt, read:id===11, action_kind:null, action_target_id:null, proposal_id:null }));
  const result = mergeServerNotifications([first], rows);
  expect(result.syncReadIds).toEqual([]);
  expect(result.merged.map(n => [n.serverId, n.read])).toEqual([[12,false],[11,true]]);
  expect(sameNotificationEvent(first, result.merged[0])).toBe(false);
  expect(mergeServerNotifications([{...first,serverId:undefined}], rows).syncReadIds).toEqual([]);
});
