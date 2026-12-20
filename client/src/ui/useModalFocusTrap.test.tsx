import { options, render } from 'preact';
import { useRef } from 'preact/hooks';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useModalFocusTrap } from './useModalFocusTrap';

class MockHtmlElement {
  tabIndex = 0;
  tagName: string;
  open = false;
  children: MockHtmlElement[] = [];
  parent: MockHtmlElement | null = null;
  attributes = new Map<string, string>();
  isConnected = true;
  private readonly doc: MockDocument;

  constructor(doc: MockDocument, tagName: string) {
    this.doc = doc;
    this.tagName = tagName.toUpperCase();
  }

  get parentElement(): MockHtmlElement | null {
    return this.parent;
  }

  closest(selector: string): MockHtmlElement | null {
    const tag = selector.toUpperCase();
    let cur: MockHtmlElement | null = this;
    while (cur) {
      if (cur.tagName === tag) return cur;
      cur = cur.parent;
    }
    return null;
  }

  appendChild(child: MockHtmlElement): MockHtmlElement {
    child.parent = this;
    this.children.push(child);
    return child;
  }

  contains(other: unknown): boolean {
    if (!(other instanceof MockHtmlElement)) return false;
    let cur: MockHtmlElement | null = other;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parent;
    }
    return false;
  }

  focus(): void {
    this.doc.activeElement = this;
  }

  hasAttribute(name: string): boolean {
    return this.attributes.has(name);
  }

  getAttribute(name: string): string | null {
    return this.attributes.get(name) ?? null;
  }

  getAttributeNames(): string[] {
    return Array.from(this.attributes.keys());
  }

  getClientRects(): unknown[] {
    return [{}];
  }

  querySelectorAll(): MockHtmlElement[] {
    const out: MockHtmlElement[] = [];
    const walk = (el: MockHtmlElement) => {
      for (const child of el.children) {
        if (child.tagName === 'BUTTON' || child.tagName === 'SUMMARY') {
          out.push(child);
        }
        walk(child);
      }
    };
    walk(this);
    return out;
  }
}

class MockDocument {
  activeElement: MockHtmlElement | null = null;
  private listeners: Array<(e: KeyboardEvent) => void> = [];

  addEventListener(type: string, fn: EventListenerOrEventListenerObject): void {
    if (type === 'keydown' && typeof fn === 'function') {
      this.listeners.push(fn as (e: KeyboardEvent) => void);
    }
  }

  removeEventListener(type: string, fn: EventListenerOrEventListenerObject): void {
    if (type === 'keydown' && typeof fn === 'function') {
      this.listeners = this.listeners.filter((l) => l !== fn);
    }
  }

  dispatchKey(key: string, shiftKey = false): { defaultPrevented: boolean } {
    let defaultPrevented = false;
    const ev = {
      key,
      shiftKey,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      preventDefault: () => {
        defaultPrevented = true;
      },
    } as unknown as KeyboardEvent;
    for (const listener of [...this.listeners]) {
      listener(ev);
    }
    return { defaultPrevented };
  }

  dispatchTab(shiftKey = false): { defaultPrevented: boolean } {
    return this.dispatchKey('Tab', shiftKey);
  }
}

describe('useModalFocusTrap', () => {
  const origRaf = options.requestAnimationFrame;

  afterEach(() => {
    options.requestAnimationFrame = origRaf;
    vi.unstubAllGlobals();
  });

  it('二重モーダル表示中は最前面モーダルのみが Tab を制御し、背面モーダルへフォーカスを奪われない', async () => {
    options.requestAnimationFrame = (cb) => {
      cb();
    };
    const doc = new MockDocument();
    vi.stubGlobal('HTMLElement', MockHtmlElement);
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', {
      getComputedStyle: () => ({ display: 'block', visibility: 'visible' }),
    });

    const parentModal = new MockHtmlElement(doc, 'div');
    const parentBtn1 = parentModal.appendChild(new MockHtmlElement(doc, 'button'));
    const parentBtn2 = parentModal.appendChild(new MockHtmlElement(doc, 'button'));

    const childModal = new MockHtmlElement(doc, 'div');
    const childBtn1 = childModal.appendChild(new MockHtmlElement(doc, 'button'));
    const childBtn2 = childModal.appendChild(new MockHtmlElement(doc, 'button'));
    // 色パレットなど、矢印キーでのみ移動するボタンはTab循環の末尾に含めない。
    childModal.appendChild(new MockHtmlElement(doc, 'button')).tabIndex = -1;

    const triggerBtn = new MockHtmlElement(doc, 'button');
    triggerBtn.focus();

    function Harness({ showChild }: { showChild: boolean }) {
      const parentRef = useRef<HTMLElement | null>(parentModal as unknown as HTMLElement);
      const childRef = useRef<HTMLElement | null>(childModal as unknown as HTMLElement);
      useModalFocusTrap(parentRef, true);
      useModalFocusTrap(childRef, showChild);
      return null;
    }

    const flushEffects = async () => {
      await new Promise((r) => setTimeout(r, 0));
    };

    const host = {
      nodeType: 1,
      childNodes: [] as unknown[],
      firstChild: null,
      getAttributeNames: () => [] as string[],
      insertBefore() {},
      appendChild() {},
      removeChild() {},
    } as unknown as Element;

    render(<Harness showChild={false} />, host);
    await flushEffects();
    expect(doc.activeElement).toBe(parentBtn1);

    // 親モーダル内で Tab 循環
    parentBtn2.focus();
    const parentTab = doc.dispatchTab(false);
    expect(parentTab.defaultPrevented).toBe(true);
    expect(doc.activeElement).toBe(parentBtn1);

    // 子モーダルを重ねて開く
    render(<Harness showChild={true} />, host);
    await flushEffects();
    expect(doc.activeElement).toBe(childBtn1);

    // 子モーダル内の先頭ボタンから通常の Tab（ブラウザ既定移動を阻害しないこと）
    const childMidTab = doc.dispatchTab(false);
    expect(childMidTab.defaultPrevented).toBe(false);
    expect(doc.activeElement).toBe(childBtn1);

    // 子モーダル末尾ボタンで Tab → 子モーダル先頭へ循環（親に奪われない）
    childBtn2.focus();
    const childWrapTab = doc.dispatchTab(false);
    expect(childWrapTab.defaultPrevented).toBe(true);
    expect(doc.activeElement).toBe(childBtn1);

    // 子モーダル先頭ボタンで Shift+Tab → 子モーダル末尾へ循環
    const childShiftTab = doc.dispatchTab(true);
    expect(childShiftTab.defaultPrevented).toBe(true);
    expect(doc.activeElement).toBe(childBtn2);

    // 子モーダルを閉じると親モーダルへフォーカス復帰
    render(<Harness showChild={false} />, host);
    await flushEffects();
    expect(doc.activeElement).toBe(parentBtn1);

    // 親モーダルも閉じると元のトリガー要素へ復帰
    render(null, host);
    await flushEffects();
    expect(doc.activeElement).toBe(triggerBtn);
  });

  it('表示中の details の先頭 summary をフォーカス順に含め、閉じた内側は除外する', async () => {
    options.requestAnimationFrame = (cb) => {
      cb();
    };
    const doc = new MockDocument();
    vi.stubGlobal('HTMLElement', MockHtmlElement);
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', {
      getComputedStyle: () => ({ display: 'block', visibility: 'visible' }),
    });

    const modal = new MockHtmlElement(doc, 'div');
    const closeBtn = modal.appendChild(new MockHtmlElement(doc, 'button'));

    const candidatesDetails = modal.appendChild(new MockHtmlElement(doc, 'details'));
    const candidatesSummary = candidatesDetails.appendChild(new MockHtmlElement(doc, 'summary'));
    candidatesDetails.appendChild(new MockHtmlElement(doc, 'summary')); // 2番目は無効
    const hiddenInsideBtn = candidatesDetails.appendChild(new MockHtmlElement(doc, 'button'));

    const timelineDetails = modal.appendChild(new MockHtmlElement(doc, 'details'));
    const timelineSummary = timelineDetails.appendChild(new MockHtmlElement(doc, 'summary'));
    const nestedDetails = timelineDetails.appendChild(new MockHtmlElement(doc, 'details'));
    nestedDetails.appendChild(new MockHtmlElement(doc, 'summary'));

    const triggerBtn = new MockHtmlElement(doc, 'button');
    triggerBtn.focus();

    function Harness() {
      const ref = useRef<HTMLElement | null>(modal as unknown as HTMLElement);
      useModalFocusTrap(ref, true);
      return null;
    }

    const flushEffects = async () => {
      await new Promise((r) => setTimeout(r, 0));
    };

    const host = {
      nodeType: 1,
      childNodes: [] as unknown[],
      firstChild: null,
      getAttributeNames: () => [] as string[],
      insertBefore() {},
      appendChild() {},
      removeChild() {},
    } as unknown as Element;

    render(<Harness />, host);
    await flushEffects();
    expect(doc.activeElement).toBe(closeBtn);

    // 「閉じる」で Shift+Tab → 末尾の有効 summary（「戦争の変遷」）へ移動
    expect(doc.dispatchTab(true).defaultPrevented).toBe(true);
    expect(doc.activeElement).toBe(timelineSummary);

    // Enter / Space はネイティブの開閉を阻害しない
    expect(doc.dispatchKey('Enter').defaultPrevented).toBe(false);
    expect(doc.dispatchKey(' ').defaultPrevented).toBe(false);

    // 末尾 summary で Tab → 「閉じる」へ循環
    expect(doc.dispatchTab(false).defaultPrevented).toBe(true);
    expect(doc.activeElement).toBe(closeBtn);

    // 候補 summary へフォーカスして Tab しても内部ボタンへ閉じず通常移動できる
    candidatesSummary.focus();
    expect(doc.dispatchTab(false).defaultPrevented).toBe(false);
    expect(doc.activeElement).toBe(candidatesSummary);

    // 閉じた details を開くと内部ボタンもフォーカス対象に入る
    candidatesDetails.open = true;
    hiddenInsideBtn.focus();
    expect(doc.dispatchTab(false).defaultPrevented).toBe(false);
    expect(doc.activeElement).toBe(hiddenInsideBtn);

    // 閉鎖時にトリガー要素へ復帰
    render(null, host);
    await flushEffects();
    expect(doc.activeElement).toBe(triggerBtn);
  });
});
