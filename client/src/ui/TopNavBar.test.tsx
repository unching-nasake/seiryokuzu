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

describe('TopNavBar ヘルプボタン', () => {
  it('ヘルプボタンが GitHub の右隣に1つだけあり、アクセシブル名に「ヘルプ」と説明が含まれる', () => {
    const tree = TopNavBar({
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
    } as unknown as TopNavBarProps);

    // 全体でヘルプボタンは1つだけ（クイックバー側には存在しない）
    const quickBar = findByClass(tree, 'mobile-quick-bar');
    expect(quickBar).not.toBeNull();
    expect(collectHelpButtons(quickBar)).toHaveLength(0);

    const allHelpBtns = collectHelpButtons(tree);
    expect(allHelpBtns).toHaveLength(1);
    expect(allHelpBtns[0].props?.['aria-label']).toBe('ヘルプ：遊び方・ゲームルールを開く');
    expect(allHelpBtns[0].props?.title).toContain('(?)');

    // nav-actions 内で GitHub リンクの直後に配置されている
    const navActions = findByClass(tree, 'nav-actions');
    expect(navActions).not.toBeNull();
    const items = childrenOf(navActions).map(asVNode).filter((n): n is VNodeLike => n !== null);
    const githubIdx = items.findIndex((n) => n.type === 'a' && (n.props?.href ?? '').includes('github.com'));
    const helpIdx = items.findIndex((n) => n === allHelpBtns[0]);
    expect(githubIdx).toBeGreaterThanOrEqual(0);
    expect(helpIdx).toBe(githubIdx + 1);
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

  it('勢力参加中ユーザーでもトップバーに勢力ポイントピルを表示しない', () => {
    const tree = TopNavBar({
      ...baseProps(),
      season: {
        ...baseProps().season,
        point_unit: 'Pt',
      },
      myFaction: {
        id: 1,
        name: 'テスト勢力',
        color_id: 1,
        points: -50,
        settlement_net: -10,
        ap_refill_halved: true,
      } as TopNavBarProps['myFaction'],
    });
    const text = JSON.stringify(tree);
    expect(text).not.toContain('勢力ポイント:');
    expect(text).not.toContain('赤字: AP半減');
    expect(text).not.toContain('Pt ');
  });
});
