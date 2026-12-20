import { afterEach, describe, expect, it, vi } from 'vitest';
import { restoreModalOpenerFocus } from './useGameSessionActions';

class MockElement {
  isConnected = true;
  visible = true;
  focusCalls = 0;
  private readonly doc: { activeElement: MockElement | null };

  constructor(doc: { activeElement: MockElement | null }, visible = true) {
    this.doc = doc;
    this.visible = visible;
  }

  getClientRects() {
    return this.visible ? [{}] : [];
  }

  focus() {
    this.focusCalls += 1;
    if (this.visible && this.isConnected) {
      this.doc.activeElement = this;
    }
  }
}

describe('restoreModalOpenerFocus', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  function setupDom(menuBtnVisible: boolean) {
    const doc = {
      activeElement: null as MockElement | null,
      body: null as unknown as MockElement,
      documentElement: null as unknown as MockElement,
    };
    const body = new MockElement(doc, true);
    doc.body = body;
    doc.documentElement = new MockElement(doc, true);
    doc.activeElement = body;
    const menuBtn = new MockElement(doc, menuBtnVisible);
    const header = {
      querySelector: (selector: string) =>
        selector === '.mobile-quick-bar button[aria-expanded]' ? menuBtn : null,
    } as unknown as HTMLElement;

    vi.stubGlobal('window', {
      getComputedStyle: (el: MockElement) => ({
        display: el.visible ? 'inline-flex' : 'none',
        visibility: 'visible',
      }),
    });
    vi.stubGlobal('document', doc);

    return { doc, body, menuBtn, header };
  }

  it('スマホで起点のヘルプボタンが非表示なら見えているメニューボタンにフォーカスを戻す', () => {
    const { doc, menuBtn, header } = setupDom(true);
    const helpBtn = new MockElement(doc, false);

    restoreModalOpenerFocus(helpBtn as unknown as HTMLElement, true, header);

    expect(doc.activeElement).toBe(menuBtn);
    expect(menuBtn.focusCalls).toBe(1);
    expect(helpBtn.focusCalls).toBe(0);
  });

  it('PCで起点のヘルプボタンが可視ならメニューボタンではなくヘルプボタンにフォーカスを戻す', () => {
    const { doc, menuBtn, header } = setupDom(false);
    const helpBtn = new MockElement(doc, true);

    restoreModalOpenerFocus(helpBtn as unknown as HTMLElement, false, header);

    expect(doc.activeElement).toBe(helpBtn);
    expect(helpBtn.focusCalls).toBe(1);
    expect(menuBtn.focusCalls).toBe(0);
  });

  it('スマホメニュー経由で起点が body でも見えているメニューボタンにフォーカスを戻す', () => {
    const { doc, body, menuBtn, header } = setupDom(true);
    body.visible = true;
    body.isConnected = true;

    restoreModalOpenerFocus(body as unknown as HTMLElement, true, header);

    expect(doc.activeElement).toBe(menuBtn);
    expect(menuBtn.focusCalls).toBe(1);
  });

  it('キーボードショートカット等（メニュー経由でない・起点が body）ではメニューボタンにフォーカスを奪わない', () => {
    const { doc, body, menuBtn, header } = setupDom(true);
    body.visible = true;
    body.isConnected = true;

    restoreModalOpenerFocus(body as unknown as HTMLElement, false, header);

    expect(doc.activeElement).toBe(body);
    expect(menuBtn.focusCalls).toBe(0);
  });

  it('PCで開いた後にスマホ幅へリサイズして起点が非表示になった場合は見えているメニューボタンに戻す', () => {
    const { doc, menuBtn, header } = setupDom(true);
    const helpBtn = new MockElement(doc, false);

    restoreModalOpenerFocus(helpBtn as unknown as HTMLElement, false, header);

    expect(doc.activeElement).toBe(menuBtn);
    expect(menuBtn.focusCalls).toBe(1);
  });
});
