import { ComponentType, options, render } from 'preact';
import { useRef } from 'preact/hooks';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { createLazyModal } from './createLazyModal';
import { createLazyToolbar } from '../lazyControls';

interface FakeEvent {
  type: string;
  key?: string;
  keyCode?: number;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  isComposing?: boolean;
  bubbles?: boolean;
  target: unknown;
  currentTarget: unknown;
  defaultPrevented: boolean;
  propagationStopped: boolean;
  immediatePropagationStopped: boolean;
  preventDefault: () => void;
  stopPropagation: () => void;
  stopImmediatePropagation: () => void;
}

class FakeNode {
  nodeType = 1;
  parentNode: FakeNode | null = null;
  childNodes: FakeNode[] = [];
  nextSibling: FakeNode | null = null;
  ownerDocument: FakeDocument;

  constructor(ownerDocument: FakeDocument) {
    this.ownerDocument = ownerDocument;
  }

  get firstChild(): FakeNode | null {
    return this.childNodes[0] ?? null;
  }

  get isConnected(): boolean {
    let cur: FakeNode | null = this;
    while (cur) {
      if (cur === this.ownerDocument.body || cur === this.ownerDocument.documentElement) {
        return true;
      }
      cur = cur.parentNode;
    }
    return false;
  }

  contains(other: unknown): boolean {
    if (!(other instanceof FakeNode)) return false;
    let cur: FakeNode | null = other;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }

  insertBefore(newChild: FakeNode, refChild: FakeNode | null): FakeNode {
    if (newChild.parentNode) {
      newChild.parentNode.removeChild(newChild);
    }
    newChild.parentNode = this;
    const idx = refChild ? this.childNodes.indexOf(refChild) : -1;
    if (idx === -1) {
      this.childNodes.push(newChild);
    } else {
      this.childNodes.splice(idx, 0, newChild);
    }
    this.syncSiblings();
    return newChild;
  }

  appendChild(child: FakeNode): FakeNode {
    return this.insertBefore(child, null);
  }

  removeChild(child: FakeNode): FakeNode {
    const idx = this.childNodes.indexOf(child);
    if (idx >= 0) {
      this.childNodes.splice(idx, 1);
      child.parentNode = null;
      child.nextSibling = null;
      this.syncSiblings();
    }
    return child;
  }

  private syncSiblings(): void {
    for (let i = 0; i < this.childNodes.length; i += 1) {
      this.childNodes[i].nextSibling = this.childNodes[i + 1] ?? null;
    }
  }
}

class FakeText extends FakeNode {
  nodeType = 3;
  data: string;

  constructor(ownerDocument: FakeDocument, data: string) {
    super(ownerDocument);
    this.data = data;
  }
}

class FakeHTMLElement extends FakeNode {
  tagName: string;
  attributes = new Map<string, string>();
  style: Record<string, string> = {};
  tabIndex = 0;
  disabled = false;
  type = '';
  className = '';
  onclick: unknown = null;
  onkeydown: unknown = null;
  private listeners = new Map<string, Array<{ cb: (e: FakeEvent) => void; capture: boolean }>>();

  constructor(ownerDocument: FakeDocument, tagName: string) {
    super(ownerDocument);
    this.tagName = tagName.toUpperCase();
  }

  setAttribute(name: string, value: string): void {
    const str = String(value);
    this.attributes.set(name, str);
    if (name === 'tabindex') {
      this.tabIndex = Number(str);
    } else if (name === 'disabled') {
      this.disabled = true;
    } else if (name === 'type') {
      this.type = str;
    } else if (name === 'class') {
      this.className = str;
    }
  }

  getAttribute(name: string): string | null {
    return this.attributes.get(name) ?? null;
  }

  removeAttribute(name: string): void {
    this.attributes.delete(name);
    if (name === 'disabled') {
      this.disabled = false;
    }
  }

  addEventListener(
    type: string,
    cb: (e: FakeEvent) => void,
    optionsOrCapture?: boolean | { capture?: boolean }
  ): void {
    const capture =
      typeof optionsOrCapture === 'boolean' ? optionsOrCapture : Boolean(optionsOrCapture?.capture);
    const list = this.listeners.get(type) ?? [];
    list.push({ cb, capture });
    this.listeners.set(type, list);
  }

  removeEventListener(
    type: string,
    cb: (e: FakeEvent) => void,
    optionsOrCapture?: boolean | { capture?: boolean }
  ): void {
    const capture =
      typeof optionsOrCapture === 'boolean' ? optionsOrCapture : Boolean(optionsOrCapture?.capture);
    const list = this.listeners.get(type);
    if (!list) return;
    this.listeners.set(
      type,
      list.filter((item) => item.cb !== cb || item.capture !== capture)
    );
  }

  getListeners(type: string, capture: boolean): Array<(e: FakeEvent) => void> {
    return (this.listeners.get(type) ?? [])
      .filter((item) => item.capture === capture)
      .map((item) => item.cb);
  }

  focus(): void {
    if (this.isConnected) {
      this.ownerDocument.activeElement = this;
    }
  }

  click(): void {
    const event = createFakeEvent('click', this, { bubbles: true });
    this.ownerDocument.dispatchDomEvent(this, event);
  }

  getClientRects(): unknown[] {
    return this.isConnected ? [{}] : [];
  }

  get textContent(): string {
    let out = '';
    for (const child of this.childNodes) {
      if (child instanceof FakeText) {
        out += child.data;
      } else if (child instanceof FakeHTMLElement) {
        out += child.textContent;
      }
    }
    return out;
  }

  querySelectorAll(selector: string): FakeHTMLElement[] {
    const parts = selector.split(',').map((s) => s.trim());
    const result: FakeHTMLElement[] = [];
    const walk = (node: FakeNode) => {
      for (const child of node.childNodes) {
        if (child instanceof FakeHTMLElement) {
          if (parts.some((p) => matchesSimpleSelector(child, p))) {
            result.push(child);
          }
          walk(child);
        }
      }
    };
    walk(this);
    return result;
  }
}

function matchesSimpleSelector(el: FakeHTMLElement, selector: string): boolean {
  if (selector.startsWith('button:not(:disabled)')) {
    return el.tagName === 'BUTTON' && !el.disabled;
  }
  if (selector.startsWith('a[href]')) {
    return el.tagName === 'A' && el.getAttribute('href') !== null;
  }
  if (selector.startsWith('input:not(:disabled)')) {
    return el.tagName === 'INPUT' && !el.disabled && el.type !== 'hidden';
  }
  if (selector.startsWith('select:not(:disabled)')) {
    return el.tagName === 'SELECT' && !el.disabled;
  }
  if (selector.startsWith('textarea:not(:disabled)')) {
    return el.tagName === 'TEXTAREA' && !el.disabled;
  }
  if (selector === '[tabindex]:not([tabindex="-1"])') {
    const attr = el.getAttribute('tabindex');
    return attr !== null && attr !== '-1';
  }
  return false;
}

class FakeEventTarget {
  private listeners = new Map<string, Array<{ cb: (e: FakeEvent) => void; capture: boolean }>>();

  addEventListener(
    type: string,
    cb: (e: FakeEvent) => void,
    optionsOrCapture?: boolean | { capture?: boolean }
  ): void {
    const capture =
      typeof optionsOrCapture === 'boolean' ? optionsOrCapture : Boolean(optionsOrCapture?.capture);
    const list = this.listeners.get(type) ?? [];
    list.push({ cb, capture });
    this.listeners.set(type, list);
  }

  removeEventListener(
    type: string,
    cb: (e: FakeEvent) => void,
    optionsOrCapture?: boolean | { capture?: boolean }
  ): void {
    const capture =
      typeof optionsOrCapture === 'boolean' ? optionsOrCapture : Boolean(optionsOrCapture?.capture);
    const list = this.listeners.get(type);
    if (!list) return;
    this.listeners.set(
      type,
      list.filter((item) => item.cb !== cb || item.capture !== capture)
    );
  }

  getListeners(type: string, capture: boolean): Array<(e: FakeEvent) => void> {
    return (this.listeners.get(type) ?? [])
      .filter((item) => item.capture === capture)
      .map((item) => item.cb);
  }
}

class FakeDocument extends FakeEventTarget {
  documentElement: FakeHTMLElement;
  body: FakeHTMLElement;
  activeElement: FakeHTMLElement;
  private win: FakeWindow | null = null;

  constructor() {
    super();
    this.documentElement = new FakeHTMLElement(this, 'html');
    this.body = new FakeHTMLElement(this, 'body');
    this.documentElement.appendChild(this.body);
    this.activeElement = this.body;
  }

  attachWindow(win: FakeWindow): void {
    this.win = win;
  }

  createElement(tagName: string): FakeHTMLElement {
    return new FakeHTMLElement(this, tagName);
  }

  createElementNS(_ns: string, tagName: string): FakeHTMLElement {
    return new FakeHTMLElement(this, tagName);
  }

  createTextNode(text: string): FakeText {
    return new FakeText(this, text);
  }

  dispatchDomEvent(target: FakeHTMLElement, event: FakeEvent): void {
    const chain: FakeHTMLElement[] = [];
    let cur: FakeNode | null = target;
    while (cur) {
      if (cur instanceof FakeHTMLElement) {
        chain.unshift(cur);
      }
      cur = cur.parentNode;
    }

    const runPhase = (
      currentTarget: unknown,
      cbs: Array<(e: FakeEvent) => void>
    ) => {
      event.currentTarget = currentTarget;
      for (const cb of cbs) {
        if (event.immediatePropagationStopped) break;
        cb.call(currentTarget, event);
      }
    };

    // Capture phase: window -> document -> ancestors
    if (this.win && !event.propagationStopped) {
      runPhase(this.win, this.win.getListeners(event.type, true));
    }
    if (!event.propagationStopped) {
      runPhase(this, this.getListeners(event.type, true));
    }
    for (let i = 0; i < chain.length - 1; i += 1) {
      if (event.propagationStopped) break;
      runPhase(chain[i], chain[i].getListeners(event.type, true));
    }

    // Target phase
    if (!event.propagationStopped) {
      const targetCapture = target.getListeners(event.type, true);
      const targetBubble = target.getListeners(event.type, false);
      runPhase(target, [...targetCapture, ...targetBubble]);
    }

    // Bubble phase
    if (event.bubbles !== false) {
      for (let i = chain.length - 2; i >= 0; i -= 1) {
        if (event.propagationStopped) break;
        runPhase(chain[i], chain[i].getListeners(event.type, false));
      }
      if (!event.propagationStopped) {
        runPhase(this, this.getListeners(event.type, false));
      }
      if (this.win && !event.propagationStopped) {
        runPhase(this.win, this.win.getListeners(event.type, false));
      }
    }
  }
}

class FakeWindow extends FakeEventTarget {
  document: FakeDocument;
  location = { reload: vi.fn() };

  constructor(document: FakeDocument) {
    super();
    this.document = document;
    document.attachWindow(this);
  }

  getComputedStyle(): { display: string; visibility: string } {
    return { display: 'block', visibility: 'visible' };
  }

  dispatchEvent(event: FakeEvent): void {
    const capture = this.getListeners(event.type, true);
    const bubble = this.getListeners(event.type, false);
    event.currentTarget = this;
    for (const cb of [...capture, ...bubble]) {
      if (event.immediatePropagationStopped) break;
      cb(event);
    }
  }
}

function createFakeEvent(
  type: string,
  target: unknown,
  init: Partial<FakeEvent> = {}
): FakeEvent {
  const ev: FakeEvent = {
    type,
    target,
    currentTarget: target,
    bubbles: init.bubbles ?? true,
    defaultPrevented: false,
    propagationStopped: false,
    immediatePropagationStopped: false,
    preventDefault() {
      ev.defaultPrevented = true;
    },
    stopPropagation() {
      ev.propagationStopped = true;
    },
    stopImmediatePropagation() {
      ev.propagationStopped = true;
      ev.immediatePropagationStopped = true;
    },
    ...init,
  };
  return ev;
}

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe('createLazyModal', () => {
  let fakeDoc: FakeDocument;
  let fakeWin: FakeWindow;
  let container: FakeHTMLElement;
  let triggerBtn: FakeHTMLElement;
  let rafQueue: Array<() => void>;
  let prevDebounce: typeof options.debounceRendering;
  let prevRaf: typeof options.requestAnimationFrame;

  const flushEffects = async () => {
    await Promise.resolve();
    await Promise.resolve();
    while (rafQueue.length > 0) {
      const batch = rafQueue.splice(0, rafQueue.length);
      for (const cb of batch) cb();
      await Promise.resolve();
    }
  };

  beforeEach(() => {
    fakeDoc = new FakeDocument();
    fakeWin = new FakeWindow(fakeDoc);
    container = fakeDoc.createElement('div');
    triggerBtn = fakeDoc.createElement('button');
    fakeDoc.body.appendChild(triggerBtn);
    fakeDoc.body.appendChild(container);
    triggerBtn.focus();

    rafQueue = [];
    prevDebounce = options.debounceRendering;
    prevRaf = options.requestAnimationFrame;
    options.debounceRendering = (cb) => cb();
    options.requestAnimationFrame = (cb) => {
      rafQueue.push(cb);
    };

    vi.stubGlobal('document', fakeDoc);
    vi.stubGlobal('window', fakeWin);
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    options.debounceRendering = prevDebounce;
    options.requestAnimationFrame = prevRaf;
    vi.unstubAllGlobals();
  });

  it('操作バー読込中は実行キーを遮断し、失敗後に再試行でき、再表示では再取得しない', async () => {
    type Props = { exit: () => void };
    const first = createDeferred<ComponentType<Props>>();
    const second = createDeferred<ComponentType<Props>>();
    const load = vi.fn().mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
    const Bar = createLazyToolbar<Props>(load, '編集', p => p.exit);
    const keyboard = vi.fn();
    fakeWin.addEventListener('keydown', keyboard);
    const enter = () => fakeWin.dispatchEvent(createFakeEvent('keydown', fakeWin, { key: 'Enter' }));
    const mount = () => render(<Bar exit={vi.fn()} />, container as unknown as Element);
    expect(load).not.toHaveBeenCalled();
    mount();
    enter();
    expect(keyboard).not.toHaveBeenCalled();
    first.reject(new Error('network'));
    await flushEffects();
    expect(container.textContent).toContain('読み込めません');
    enter();
    expect(keyboard).not.toHaveBeenCalled();
    container.querySelectorAll('button:not(:disabled)').find(b => b.textContent === '再試行')!.click();
    second.resolve(() => <div>編集本体</div>);
    await flushEffects();
    expect(container.textContent).toBe('編集本体');
    enter();
    expect(keyboard).toHaveBeenCalledTimes(1);
    render(null, container as unknown as Element);
    mount();
    expect(container.textContent).toBe('編集本体');
    expect(load).toHaveBeenCalledTimes(2);
  });

  it('操作バーの読込中に戻っても完了後に再表示されず入力制限も残らない', async () => {
    type Props = { exit: () => void };
    const deferred = createDeferred<ComponentType<Props>>();
    const Bar = createLazyToolbar<Props>(() => deferred.promise, '編集', p => p.exit);
    const exit = vi.fn(() => render(null, container as unknown as Element));
    render(<Bar exit={exit} />, container as unknown as Element);
    container.querySelectorAll('button:not(:disabled)').find(b => b.textContent === '戻る')!.click();
    deferred.resolve(() => <div>編集本体</div>);
    await flushEffects();
    expect(exit).toHaveBeenCalledOnce();
    expect(container.textContent).toBe('');
    expect(fakeWin.getListeners('keydown', true)).toHaveLength(0);
  });

  it('チャンク読込完了時にフォールバックのフォーカス復帰が本体モーダルのフォーカスを奪わず、閉鎖時に元ボタンへ復帰する', async () => {
    const deferred = createDeferred<ComponentType<{ onClose: () => void }>>();

    function LoadedModal({ onClose }: { onClose: () => void }) {
      const cardRef = useRef<HTMLDivElement>(null);
      useModalFocusTrap(cardRef);
      return (
        <div ref={cardRef} class="modal-card" tabIndex={-1}>
          <button type="button" onClick={onClose}>
            本体閉じる
          </button>
        </div>
      );
    }

    const LazyModal = createLazyModal<{ onClose: () => void }>(() => deferred.promise, {
      errorMessage: '読込失敗',
      getCloseHandler: (p) => p.onClose,
    });

    const onClose = vi.fn();
    render(<LazyModal onClose={onClose} />, container as unknown as Element);
    await flushEffects();

    // ローディング中はフォールバック内の「閉じる」ボタンへフォーカスが移る
    expect(fakeDoc.activeElement.textContent).toBe('閉じる');
    expect(fakeDoc.activeElement).not.toBe(triggerBtn);

    // チャンク読込完了
    deferred.resolve(LoadedModal);
    await flushEffects();

    // 本体モーダル内のボタンがフォーカスを維持していること（元ボタンへ奪い戻されない）
    expect(fakeDoc.activeElement.textContent).toBe('本体閉じる');

    // 本体モーダルを閉じると元の起動ボタンへフォーカスが復帰すること
    render(null, container as unknown as Element);
    await flushEffects();
    expect(fakeDoc.activeElement).toBe(triggerBtn);
  });

  it('ローディング→エラー遷移でエラーカードへフォーカスが移り、再試行→読込完了→閉鎖後も元ボタンへ復帰する', async () => {
    const firstAttempt = createDeferred<ComponentType<{ onClose: () => void }>>();
    const secondAttempt = createDeferred<ComponentType<{ onClose: () => void }>>();
    let attempt = 0;

    function LoadedModal({ onClose }: { onClose: () => void }) {
      const cardRef = useRef<HTMLDivElement>(null);
      useModalFocusTrap(cardRef);
      return (
        <div ref={cardRef} class="modal-card" tabIndex={-1}>
          <button type="button" onClick={onClose}>
            本体ボタン
          </button>
        </div>
      );
    }

    const LazyModal = createLazyModal<{ onClose: () => void }>(
      () => {
        attempt += 1;
        return attempt === 1 ? firstAttempt.promise : secondAttempt.promise;
      },
      {
        errorMessage: '読込失敗',
        getCloseHandler: (p) => p.onClose,
      }
    );

    render(<LazyModal onClose={vi.fn()} />, container as unknown as Element);
    await flushEffects();
    expect(fakeDoc.activeElement.textContent).toBe('閉じる');

    // エラー遷移: key 分割によりエラーカード最初のボタンへフォーカスが移る
    firstAttempt.reject(new Error('network error'));
    await flushEffects();
    expect(fakeDoc.activeElement.textContent).toBe('ページを再読み込み');

    // 再試行クリックで再びローディング表示へ戻り、「閉じる」へフォーカスが移る
    const buttons = container.querySelectorAll('button:not(:disabled)');
    const retryBtn = buttons.find((b) => b.textContent === '再試行');
    expect(retryBtn).toBeDefined();
    retryBtn!.click();
    await flushEffects();
    expect(fakeDoc.activeElement.textContent).toBe('閉じる');

    // 2回目で読込成功→本体モーダルへフォーカスが移る
    secondAttempt.resolve(LoadedModal);
    await flushEffects();
    expect(fakeDoc.activeElement.textContent).toBe('本体ボタン');

    // 閉鎖時に元の起動ボタンへ復帰する
    render(null, container as unknown as Element);
    await flushEffects();
    expect(fakeDoc.activeElement).toBe(triggerBtn);
  });

  it('ローディング／エラー表示中の Escape で onClose を1回だけ呼び、window bubble リスナと二重発火しない', async () => {
    const firstAttempt = createDeferred<ComponentType<{ onClose: () => void }>>();
    const windowBubbleSpy = vi.fn();
    fakeWin.addEventListener('keydown', windowBubbleSpy);

    const LazyModal = createLazyModal<{ onClose: () => void }>(() => firstAttempt.promise, {
      errorMessage: '読込失敗',
      getCloseHandler: (p) => p.onClose,
    });

    const onClose = vi.fn();
    render(<LazyModal onClose={onClose} />, container as unknown as Element);
    await flushEffects();

    // IME 変換中や修飾キー付きの Escape では閉じない
    fakeDoc.dispatchDomEvent(
      fakeDoc.activeElement,
      createFakeEvent('keydown', fakeDoc.activeElement, { key: 'Escape', isComposing: true })
    );
    fakeDoc.dispatchDomEvent(
      fakeDoc.activeElement,
      createFakeEvent('keydown', fakeDoc.activeElement, { key: 'Escape', ctrlKey: true })
    );
    expect(onClose).not.toHaveBeenCalled();
    expect(windowBubbleSpy).toHaveBeenCalledTimes(2);
    windowBubbleSpy.mockClear();

    // ローディング中の Escape: onClose のみ1回呼ばれ、window bubble へ伝播しない
    fakeDoc.dispatchDomEvent(
      fakeDoc.activeElement,
      createFakeEvent('keydown', fakeDoc.activeElement, { key: 'Escape' })
    );
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(windowBubbleSpy).not.toHaveBeenCalled();

    // エラー表示中の Escape でも同様に onClose が1回だけ呼ばれる
    firstAttempt.reject(new Error('fail'));
    await flushEffects();
    fakeDoc.dispatchDomEvent(
      fakeDoc.activeElement,
      createFakeEvent('keydown', fakeDoc.activeElement, { key: 'Escape' })
    );
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(windowBubbleSpy).not.toHaveBeenCalled();

    // window へ直接ディスパッチされた Escape でも二重発火しない
    fakeWin.dispatchEvent(createFakeEvent('keydown', fakeWin, { key: 'Escape' }));
    expect(onClose).toHaveBeenCalledTimes(3);
    expect(windowBubbleSpy).not.toHaveBeenCalled();
  });

  it('onClose 未設定時は Escape を横取りせず window リスナへ伝播させる', async () => {
    const deferred = createDeferred<ComponentType<Record<string, never>>>();
    const windowBubbleSpy = vi.fn();
    fakeWin.addEventListener('keydown', windowBubbleSpy);

    const LazyModal = createLazyModal<Record<string, never>>(() => deferred.promise, {
      errorMessage: '読込失敗',
    });

    render(<LazyModal />, container as unknown as Element);
    await flushEffects();

    fakeDoc.dispatchDomEvent(
      fakeDoc.activeElement,
      createFakeEvent('keydown', fakeDoc.activeElement, { key: 'Escape' })
    );
    expect(windowBubbleSpy).toHaveBeenCalledTimes(1);
  });
});
