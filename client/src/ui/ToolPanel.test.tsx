import type { UserProfile } from '../shared/protocol';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { FakeDocument, FakeEventTarget } from './testFakeDom';
import { ToolPanel } from './ToolPanel';

it('スマホ幅で操作パネルを開閉でき、畳んだままPC幅にしても操作できる', () => {
  const doc = new FakeDocument();
  const win = Object.assign(new FakeEventTarget(), { innerWidth: 768 });
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', win);
  const root = doc.body as unknown as Element;
  const noop = vi.fn();
  const onOpenHelpModal = vi.fn();
  try {
    const show = (user: UserProfile | null) => act(() => {
      render(
        <ToolPanel
          actionMode={0} availableAp={10} phase="active" user={user} onOpenAuthModal={noop}
          onOpenHelpModal={onOpenHelpModal}
          canRecolor={false} effectivePaintColorId={null} myFactionColorId={null}
          paintPaletteOpen={false} eyedropperActive={false} selectedColorId={0}
          recentColors={[]} isAutoPaintRunning={user?.faction_id === 1} hasAutoPaintDraft={user?.faction_id === 1}
          autoPaintButtonTitle="" confirmTapMode={true}
          subscribeInspect={() => noop} getActiveInfo={() => null}
          onSelectPaintMode={noop} onSelectRecolorMode={noop} onOpenAutoPaintModal={noop}
          onResetPaintColorToFaction={noop} onTogglePaintPalette={noop} onToggleEyedropper={noop}
          onSelectPaintColor={noop} onSelectRecolorColor={noop} onZoomIn={noop} onZoomOut={noop}
          onToggleConfirmTapMode={noop} onEnterMultiSelect={noop}
        />,
        root
      );
    });
    const checkRoles = () => {
      show(null);
      expect(doc.body.textContent).toBe('＋－遊び方ログイン / 登録');
      const helpBtn = doc.body.findAll((el) => el.getAttribute('aria-label') === '遊び方：ゲームルールを開く')[0];
      expect(helpBtn).toBeDefined();
      show({ faction_id: 0 } as UserProfile);
      expect(doc.body.textContent).toContain('複数選択');
      expect(doc.body.textContent).toContain('自動 OFF');
      show({ faction_id: 1 } as UserProfile);
      expect(doc.body.textContent).toContain('塗る');
      expect(doc.body.textContent).toContain('自動 ON下書きあり');
      const auto = doc.body.findAll((el) => el.className.includes('mode-btn-autopaint-draft'))[0];
      expect(auto.getAttribute('aria-label')).toContain('稼働中、未保存の下書きあり');
    };
    checkRoles();
    show(null);
    const helpBtn = doc.body.findAll((el) => el.getAttribute('aria-label') === '遊び方：ゲームルールを開く')[0];
    act(() => helpBtn.click());
    expect(onOpenHelpModal).toHaveBeenCalledTimes(1);
    show({ faction_id: 0 } as UserProfile);
    const toggle = doc.body.findAll((el) => el.className.includes('tool-panel-toggle'))[0];
    expect(doc.body.textContent).toContain('複数選択');
    expect(toggle.textContent).toBe('×');
    expect(toggle.getAttribute('aria-label')).toBe('操作パネルを折りたたむ');
    act(() => toggle.click());
    expect(doc.body.textContent).toBe('▲ 操作');
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    act(() => toggle.click());
    expect(doc.body.textContent).toContain('複数選択');
    expect(toggle.getAttribute('aria-expanded')).toBe('true');

    act(() => toggle.click());
    win.innerWidth = 769;
    act(() => {
      for (const listener of win.getListeners('resize')) {
        listener({
          type: 'resize', target: win, currentTarget: win, defaultPrevented: false,
          propagationStopped: false, preventDefault: noop, stopPropagation: noop,
        });
      }
    });
    expect(doc.body.textContent).toContain('複数選択');
    expect(doc.body.textContent).not.toContain('畳む');
    checkRoles();
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});
