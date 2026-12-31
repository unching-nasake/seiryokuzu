import type { ComponentChild } from 'preact';
import { describe, expect, it, vi } from 'vitest';
import { TopNavBar, type TopNavBarProps } from './TopNavBar';

interface VNodeLike {
  type?: unknown;
  props?: {
    class?: string;
    href?: string;
    title?: string;
    'aria-label'?: string;
    children?: ComponentChild;
  };
}

function asVNode(node: ComponentChild): VNodeLike | null {
  return typeof node === 'object' && node !== null && 'props' in node ? (node as VNodeLike) : null;
}

function childrenOf(node: VNodeLike | null): ComponentChild[] {
  const c = node?.props?.children;
  if (Array.isArray(c)) return c;
  return c === undefined || c === null ? [] : [c];
}

function findByClass(node: ComponentChild, className: string): VNodeLike | null {
  const vn = asVNode(node);
  if (!vn) return null;
  if (typeof vn.props?.class === 'string' && vn.props.class.split(/\s+/).includes(className)) {
    return vn;
  }
  for (const child of childrenOf(vn)) {
    const found = findByClass(child, className);
    if (found) return found;
  }
  return null;
}

function collectHelpButtons(node: ComponentChild, out: VNodeLike[] = []): VNodeLike[] {
  const vn = asVNode(node);
  if (!vn) return out;
  if (vn.type === 'button' && (vn.props?.['aria-label'] ?? '').includes('ヘルプ')) {
    out.push(vn);
  }
  for (const child of childrenOf(vn)) {
    collectHelpButtons(child, out);
  }
  return out;
}

function collectLinks(node: ComponentChild, out: VNodeLike[] = []): VNodeLike[] {
  const vn = asVNode(node);
  if (!vn) return out;
  if (vn.type === 'a') {
    out.push(vn);
  }
  for (const child of childrenOf(vn)) {
    collectLinks(child, out);
  }
  return out;
}

describe('TopNavBar ヘルプボタンとGitHubリンク非表示', () => {
  const baseProps = {
    headerRef: { current: null },
    mapMenuRef: { current: null },
    season: {
      season_id: 1,
      season_number: 1,
      phase: 'active',
      tick_number: 1,
      max_ticks: 100,
      next_tick_unix: 0,
    },
    tickIntervalMin: 60,
    wsConnected: true,
    onlineUserCount: 3,
    user: null,
    myFaction: null,
    diplomacyWarCount: 0,
    incomingJoinRequestCount: 0,
    ceasefireOfferCount: 0,
    allianceActionCount: 0,
    notificationBadgeCount: 0,
    isAutoPaintRunning: false,
    multiSelectRunning: false,
    timelapseMode: false,
    soundMuted: false,
    logoutBusy: false,
    logoutUnconfirmed: false,
    mobileMenuOpen: true,
    mapSettingsOpen: false,
    overlayMode: 0,
    showCoreMarker: true,
    showBorders: true,
    showFactionNames: true,
    showGrid: true,
    showMinimap: true,
    onOpenOnlineModal: vi.fn(),
    onScheduleJitteredMetadataRefresh: vi.fn(),
    onOpenAutoPaintModal: vi.fn(),
    onOpenHelpModal: vi.fn(),
    onToggleMobileMenu: vi.fn(),
    onToggleMapSettings: vi.fn(),
    onSelectOverlayMode: vi.fn(),
    onToggleShowCoreMarker: vi.fn(),
    onToggleShowBorders: vi.fn(),
    onToggleShowFactionNames: vi.fn(),
    onToggleShowGrid: vi.fn(),
    onToggleShowMinimap: vi.fn(),
    onOpenFactionModal: vi.fn(),
    onOpenDiplomacyModal: vi.fn(),
    onOpenRankingModal: vi.fn(),
    onOpenLogsModal: vi.fn(),
    onOpenNotificationsModal: vi.fn(),
    onToggleTimelapse: vi.fn(),
    onToggleSoundMuted: vi.fn(),
    onOpenAuthModal: vi.fn(),
    onLogout: vi.fn(),
  } as unknown as TopNavBarProps;

  const loggedInUser = {
    id: 1,
    username: 'tester',
    faction_id: 0,
    ap: 10,
    max_ap: 20,
    last_ap_refill_unix: 0,
  };

  it.each([
    { label: 'ゲスト', user: null },
    { label: 'ログイン中', user: loggedInUser },
  ])('$label時にヘルプボタンが1つだけあり、ナビ全体のどこにもGitHubリンクがない', ({ user }) => {
    const tree = TopNavBar({ ...baseProps, user } as unknown as TopNavBarProps);

    // 全体でヘルプボタンは1つだけ（クイックバー側には存在せず、nav-actions 内にある）
    const quickBar = findByClass(tree, 'mobile-quick-bar');
    expect(quickBar).not.toBeNull();
    expect(collectHelpButtons(quickBar)).toHaveLength(0);

    const navActions = findByClass(tree, 'nav-actions');
    expect(navActions).not.toBeNull();
    expect(findByClass(navActions, 'nav-more')).not.toBeNull();
    expect(findByClass(tree, 'quick-map-mode')).toBeNull();

    const allHelpBtns = collectHelpButtons(tree);
    expect(allHelpBtns).toHaveLength(1);
    expect(collectHelpButtons(navActions)).toEqual(allHelpBtns);
    expect(allHelpBtns[0].props?.['aria-label']).toBe('ヘルプ：遊び方・ゲームルールを開く');
    expect(allHelpBtns[0].props?.title).toContain('(?)');

    // ナビ全体を再帰走査し、階層や要素順に依存せず GitHub リンクが存在しないことを確認
    const githubLinks = collectLinks(tree).filter((n) => (n.props?.href ?? '').includes('github.com'));
    expect(githubLinks).toHaveLength(0);
  });

  it('スマホ版では「その他」で折りたたまずにランキング・ログ・タイムラプス・ヘルプを直接表示する', () => {
    const tree = TopNavBar({ ...baseProps, isMobile: true });
    const navActions = findByClass(tree, 'nav-actions');
    expect(navActions).not.toBeNull();
    expect(findByClass(navActions, 'nav-more')).toBeNull();
    expect(findByClass(navActions, 'nav-more-links')).toBeNull();

    const text = textOf(navActions);
    expect(text).not.toContain('その他');
    expect(text).toContain('ランキング');
    expect(text).toContain('ログ');
    expect(text).toContain('タイムラプス');
    expect(text).toContain('ヘルプ');
    expect(collectHelpButtons(tree)).toHaveLength(1);
  });
});

function collectOverlayModeLabels(node: ComponentChild): string[] {
  const modesContainer = findByClass(node, 'map-settings-modes');
  if (!modesContainer) return [];
  const labels: string[] = [];
  for (const child of childrenOf(modesContainer)) {
    const btn = asVNode(child);
    if (!btn || btn.type !== 'button') continue;
    const firstDiv = asVNode(childrenOf(btn)[0]);
    const text = firstDiv?.props?.children;
    if (typeof text === 'string') labels.push(text);
  }
  return labels;
}

describe('TopNavBar 表示モード一覧', () => {
  const baseProps = (): TopNavBarProps =>
    ({
      headerRef: { current: null },
      mapMenuRef: { current: null },
      season: {
        season_id: 1,
        season_number: 1,
        phase: 'active',
        tick_number: 1,
        max_ticks: 100,
        next_tick_unix: 0,
      },
      tickIntervalMin: 60,
      wsConnected: true,
      onlineUserCount: 3,
      user: null,
      myFaction: null,
      diplomacyWarCount: 0,
      incomingJoinRequestCount: 0,
      ceasefireOfferCount: 0,
      allianceActionCount: 0,
      notificationBadgeCount: 0,
      isAutoPaintRunning: false,
      multiSelectRunning: false,
      timelapseMode: false,
      soundMuted: false,
      logoutBusy: false,
      logoutUnconfirmed: false,
      mobileMenuOpen: true,
      mapSettingsOpen: true,
      overlayMode: 0,
      showCoreMarker: true,
      showFactionNames: true,
      showGrid: true,
      showMinimap: true,
      onOpenOnlineModal: vi.fn(),
      onScheduleJitteredMetadataRefresh: vi.fn(),
      onOpenAutoPaintModal: vi.fn(),
      onOpenHelpModal: vi.fn(),
      onToggleMobileMenu: vi.fn(),
      onToggleMapSettings: vi.fn(),
      onSelectOverlayMode: vi.fn(),
      onToggleShowCoreMarker: vi.fn(),
      onToggleShowFactionNames: vi.fn(),
      onToggleShowGrid: vi.fn(),
      onToggleShowMinimap: vi.fn(),
      onOpenFactionModal: vi.fn(),
      onOpenDiplomacyModal: vi.fn(),
      onOpenRankingModal: vi.fn(),
      onOpenLogsModal: vi.fn(),
      onOpenNotificationsModal: vi.fn(),
      onToggleTimelapse: vi.fn(),
      onToggleSoundMuted: vi.fn(),
      onOpenAuthModal: vi.fn(),
      onLogout: vi.fn(),
    }) as unknown as TopNavBarProps;

  it('トーストに依存せず保存ボタンの横で失敗理由と再試行操作を提供する', () => {
    for (const mapSaveError of ['盤面の同期が完了していません', 'PNGに変換できません']) {
      const onSaveMap = vi.fn();
      const tree = TopNavBar({ ...baseProps(), mapSaveError, onSaveMap });
      expect(findByClass(tree, 'map-save-error')?.props?.children).toBe(mapSaveError);
      const button = findByClass(tree, 'map-save-image');
      expect(button?.props).toMatchObject({ disabled: false, onClick: onSaveMap });
      expect(asVNode(childrenOf(button)[0])?.props?.children).toBe('PNG保存を再試行');
    }
  });

  it('ライブ盤面でのみ画像を保存できる', () => {
    const props = { ...baseProps(), onSaveMap: vi.fn() };
    expect(findByClass(TopNavBar(props), 'map-save-image')?.props)
      .toMatchObject({ onClick: props.onSaveMap, disabled: false });
    expect(findByClass(TopNavBar({ ...props, savingMap: true }), 'map-save-image')?.props)
      .toMatchObject({ disabled: true });
    expect(findByClass(TopNavBar({ ...props, timelapseMode: true }), 'map-save-image')).toBeNull();
  });

  it('勢力未参加ユーザーには外交を除く7モードが指定順で表示される', () => {
    const tree = TopNavBar(baseProps());
    expect(collectOverlayModeLabels(tree)).toEqual([
      '標準',
      '勢力色',
      '重ね塗り層数',
      '開発度',
      '中核/同化',
      '同盟',
      '保護国',
    ]);
  });

  it('勢力参加中ユーザーには外交を含む全8モードが指定順で表示される', () => {
    const tree = TopNavBar({
      ...baseProps(),
      myFaction: { id: 1, name: 'テスト勢力', color_id: 1 } as TopNavBarProps['myFaction'],
    });
    expect(collectOverlayModeLabels(tree)).toEqual([
      '標準',
      '勢力色',
      '重ね塗り層数',
      '開発度',
      '中核/同化',
      '同盟',
      '保護国',
      '外交',
    ]);
  });

  it('タイムラプス再生中は開発度と外交が候補から非表示になる', () => {
    const tree = TopNavBar({
      ...baseProps(),
      timelapseMode: true,
      myFaction: { id: 1, name: 'テスト勢力', color_id: 1 } as TopNavBarProps['myFaction'],
    });
    expect(collectOverlayModeLabels(tree)).toEqual([
      '標準',
      '勢力色',
      '重ね塗り層数',
      '中核/同化',
      '同盟',
      '保護国',
    ]);
  });

});

function findAllByClass(node: ComponentChild, className: string, out: VNodeLike[] = []): VNodeLike[] {
  const vn = asVNode(node);
  if (!vn) return out;
  if (typeof vn.props?.class === 'string' && vn.props.class.split(/\s+/).includes(className)) {
    out.push(vn);
  }
  for (const child of childrenOf(vn)) {
    findAllByClass(child, className, out);
  }
  return out;
}

function textOf(node: ComponentChild): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  const vn = asVNode(node);
  if (!vn) return '';
  return childrenOf(vn).map(textOf).join('');
}

function collectTitles(node: ComponentChild, out: string[] = []): string[] {
  const vn = asVNode(node);
  if (!vn) return out;
  if (typeof vn.props?.title === 'string') {
    out.push(vn.props.title);
  }
  for (const child of childrenOf(vn)) {
    collectTitles(child, out);
  }
  return out;
}

describe('TopNavBar 勢力ポイント非表示', () => {
  const makeLoggedInProps = (): TopNavBarProps => {
    const myFaction = {
      id: 1,
      name: 'テスト勢力',
      color_id: 1,
      points: -50,
      settlement_income: 20,
      settlement_upkeep: 30,
      settlement_net: -10,
      ap_refill_halved: true,
    } as TopNavBarProps['myFaction'];
    return {
      headerRef: { current: null },
      mapMenuRef: { current: null },
      season: {
        season_id: 1,
        season_number: 1,
        phase: 'active',
        tick_number: 1,
        max_ticks: 100,
        next_tick_unix: 0,
        point_unit: 'Pt',
        next_point_settlement_in_ticks: 4,
        ap_config: {
          refill_min: 10,
          refill_max: 20,
          max_ap: 100,
          endgame_ap_multiplier: 2,
          endgame_start_ratio: 0.8,
        },
        game_rules: {
          tick_interval_minutes: 5,
          point_settlement_interval_ticks: 10,
        },
      },
      tickIntervalMin: 5,
      wsConnected: true,
      onlineUserCount: 3,
      user: {
        id: 10,
        username: 'tester',
        faction_id: 1,
        ap: 45,
        max_ap: 100,
        auto_paint_mode: 'none',
      },
      myFaction,
      factions: [myFaction!],
      diplomacyWarCount: 0,
      incomingJoinRequestCount: 0,
      ceasefireOfferCount: 0,
      allianceActionCount: 0,
      notificationBadgeCount: 0,
      isAutoPaintRunning: false,
      multiSelectRunning: false,
      timelapseMode: false,
      soundMuted: false,
      logoutBusy: false,
      logoutUnconfirmed: false,
      mobileMenuOpen: true,
      mapSettingsOpen: false,
      overlayMode: 0,
      showCoreMarker: true,
      showFactionNames: true,
      showGrid: true,
      showMinimap: true,
      onOpenOnlineModal: vi.fn(),
      onScheduleJitteredMetadataRefresh: vi.fn(),
      onOpenAutoPaintModal: vi.fn(),
      onOpenHelpModal: vi.fn(),
      onToggleMobileMenu: vi.fn(),
      onToggleMapSettings: vi.fn(),
      onSelectOverlayMode: vi.fn(),
      onToggleShowCoreMarker: vi.fn(),
      onToggleShowFactionNames: vi.fn(),
      onToggleShowGrid: vi.fn(),
      onToggleShowMinimap: vi.fn(),
      onOpenFactionModal: vi.fn(),
      onOpenDiplomacyModal: vi.fn(),
      onOpenRankingModal: vi.fn(),
      onOpenLogsModal: vi.fn(),
      onOpenNotificationsModal: vi.fn(),
      onToggleTimelapse: vi.fn(),
      onToggleSoundMuted: vi.fn(),
      onOpenAuthModal: vi.fn(),
      onLogout: vi.fn(),
    } as unknown as TopNavBarProps;
  };

  it('ログイン済み勢力参加中ユーザーでもトップバーに勢力ポイントを出さず、PC・スマホの個人AP表示と赤字AP補充半減の説明は維持する', () => {
    const tree = TopNavBar(makeLoggedInProps());

    // PC・スマホそれぞれの個人APピルが維持されている
    const navActions = findByClass(tree, 'nav-actions');
    const quickBar = findByClass(tree, 'mobile-quick-bar');
    expect(navActions).not.toBeNull();
    expect(quickBar).not.toBeNull();

    const desktopApPills = findAllByClass(navActions, 'ap-pill');
    const mobileApPills = findAllByClass(quickBar, 'ap-pill');
    expect(desktopApPills).toHaveLength(1);
    expect(mobileApPills).toHaveLength(1);

    for (const pill of [desktopApPills[0], mobileApPills[0]]) {
      expect(textOf(pill)).toContain('AP 45/100');
      expect(pill.props?.title).toContain('赤字のためAP補充半減中（端数切捨）');
      expect(pill.props?.title).toContain('5〜10 AP');
    }

    // 勢力ポイント専用表示・残高金額は描画テキストと全titleに出ない
    const renderedText = textOf(tree);
    expect(renderedText).not.toContain('Pt');
    expect(renderedText).not.toContain('-50');
    expect(renderedText).not.toContain('-10/10T');
    expect(renderedText).not.toContain('赤字: AP半減');

    const titles = collectTitles(tree);
    for (const title of titles) {
      expect(title).not.toContain('勢力ポイント:');
      expect(title).not.toContain('-50');
      expect(title).not.toContain('Pt');
      expect(title).not.toContain('赤字: AP半減');
    }
  });

  it('スマホ版のメニュー閉じるボタンは赤系(btn-exit)を使い、閉じている時は付与しない', () => {
    const openTree = TopNavBar(makeLoggedInProps());
    const openQuickBar = findByClass(openTree, 'mobile-quick-bar');
    const closeBtn = findByClass(openQuickBar, 'btn-exit');
    expect(closeBtn).not.toBeNull();
    expect(closeBtn?.props?.['aria-label']).toBe('メニューを閉じる');
    expect(closeBtn?.props?.class).not.toContain('btn-primary');

    const closedTree = TopNavBar({ ...makeLoggedInProps(), mobileMenuOpen: false });
    const closedQuickBar = findByClass(closedTree, 'mobile-quick-bar');
    expect(findByClass(closedQuickBar, 'btn-exit')).toBeNull();
    const openBtn = findByClass(closedQuickBar, 'btn');
    expect(openBtn?.props?.['aria-label']).toBe('メニューを開く');
    expect(openBtn?.props?.class).not.toContain('btn-primary');
  });

  it.each([
    { label: 'PC', isMobile: false },
    { label: 'スマホ', isMobile: true },
  ])('$label の設定メニューで国境色・敵対点滅の表示切替が配線されている', ({ isMobile }) => {
    const findBorderToggle = (node: unknown): ReturnType<typeof asVNode> => {
      const vnode = asVNode(node as Parameters<typeof asVNode>[0]);
      if (!vnode) return null;
      if (vnode.type === 'label') {
        const labelText = textOf(vnode);
        if (labelText.includes('国境色を表示')) {
          expect(labelText).not.toContain('敵対点滅含む');
          expect(labelText).toContain('(Shift+B)');
          return childrenOf(vnode).map(asVNode).find((child) => child?.type === 'input') ?? null;
        }
      }
      for (const child of childrenOf(vnode)) {
        const hit = findBorderToggle(child);
        if (hit) return hit;
      }
      return null;
    };

    const onToggleShowBorders = vi.fn();
    const onToggleShowCoreMarker = vi.fn();
    const onToggleShowGrid = vi.fn();
    const base = {
      ...makeLoggedInProps(),
      mapSettingsOpen: true,
      isMobile,
      onToggleShowBorders,
      onToggleShowCoreMarker,
      onToggleShowGrid,
    };

    const onInput = findBorderToggle(TopNavBar({ ...base, showBorders: true }))?.props as
      | { checked?: boolean; onChange?: (e: Event) => void }
      | undefined;
    expect(onInput?.checked).toBe(true);
    onInput?.onChange?.({ target: { checked: false } } as unknown as Event);
    expect(onToggleShowBorders).toHaveBeenCalledWith(false);
    expect(onToggleShowCoreMarker).not.toHaveBeenCalled();
    expect(onToggleShowGrid).not.toHaveBeenCalled();

    onToggleShowBorders.mockClear();
    const offInput = findBorderToggle(TopNavBar({ ...base, showBorders: false }))?.props as
      | { checked?: boolean; onChange?: (e: Event) => void }
      | undefined;
    expect(offInput?.checked).toBe(false);
    offInput?.onChange?.({ target: { checked: true } } as unknown as Event);
    expect(onToggleShowBorders).toHaveBeenCalledWith(true);
  });
});
