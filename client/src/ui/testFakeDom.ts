/** Node 上の Vitest で Preact UI コンポーネントを検証するための最小疑似 DOM */

export interface FakeEvent {
  type: string;
  bubbles?: boolean;
  target: unknown;
  currentTarget: unknown;
  defaultPrevented: boolean;
  propagationStopped: boolean;
  preventDefault: () => void;
  stopPropagation: () => void;
}

export class FakeNode {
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

export class FakeText extends FakeNode {
  nodeType = 3;
  data: string;

  constructor(ownerDocument: FakeDocument, data: string) {
    super(ownerDocument);
    this.data = data;
  }
}

export class FakeEventTarget {
  private listeners = new Map<string, Array<(e: FakeEvent) => void>>();

  addEventListener(type: string, cb: (e: FakeEvent) => void): void {
    const list = this.listeners.get(type) ?? [];
    list.push(cb);
    this.listeners.set(type, list);
  }

  removeEventListener(type: string, cb: (e: FakeEvent) => void): void {
    const list = this.listeners.get(type);
    if (!list) return;
    this.listeners.set(
      type,
      list.filter((item) => item !== cb)
    );
  }

  getListeners(type: string): Array<(e: FakeEvent) => void> {
    return [...(this.listeners.get(type) ?? [])];
  }
}

export class FakeHTMLElement extends FakeNode {
  tagName: string;
  attributes = new Map<string, string>();
  style: Record<string, string | number> = {};
  tabIndex = 0;
  disabled = false;
  type = '';
  value = '';
  colSpan = 1;
  className = '';
  scrollTop = 0;
  scrollHeight = 0;
  clientHeight = 0;
  onclick: unknown = null;
  onchange: unknown = null;
  oninput: unknown = null;
  onkeydown: unknown = null;
  onblur: unknown = null;
  onscroll: unknown = null;
  private listeners = new Map<string, Array<(e: FakeEvent) => void>>();

  constructor(ownerDocument: FakeDocument, tagName: string) {
    super(ownerDocument);
    this.tagName = tagName.toUpperCase();
  }

  setAttribute(name: string, value: string): void {
    const str = String(value);
    this.attributes.set(name, str);
    if (name === 'disabled') {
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

  addEventListener(type: string, cb: (e: FakeEvent) => void): void {
    const list = this.listeners.get(type) ?? [];
    list.push(cb);
    this.listeners.set(type, list);
  }

  removeEventListener(type: string, cb: (e: FakeEvent) => void): void {
    const list = this.listeners.get(type);
    if (!list) return;
    this.listeners.set(
      type,
      list.filter((item) => item !== cb)
    );
  }

  ontoggle: unknown = null;
  dispatchToggle(): void {
    const ev: FakeEvent = {
      type: 'toggle', target: this, currentTarget: this,
      defaultPrevented: false, propagationStopped: false,
      preventDefault() {}, stopPropagation() {},
    };
    for (const cb of this.listeners.get('toggle') ?? []) cb.call(this, ev);
  }

  dispatchScroll(): void {
    const ev: FakeEvent = {
      type: 'scroll',
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      propagationStopped: false,
      preventDefault: () => {
        ev.defaultPrevented = true;
      },
      stopPropagation: () => {
        ev.propagationStopped = true;
      },
    };
    for (const cb of [...(this.listeners.get('scroll') ?? [])]) {
      cb.call(this, ev);
    }
  }

  click(): void {
    if (this.disabled) return;
    const ev: FakeEvent = {
      type: 'click',
      bubbles: true,
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      propagationStopped: false,
      preventDefault() {
        ev.defaultPrevented = true;
      },
      stopPropagation() {
        ev.propagationStopped = true;
      },
    };
    let cur: FakeNode | null = this;
    while (cur && !ev.propagationStopped) {
      if (cur instanceof FakeHTMLElement) {
        ev.currentTarget = cur;
        for (const cb of [...(cur.listeners.get('click') ?? [])]) {
          cb.call(cur, ev);
        }
      }
      cur = cur.parentNode;
    }
  }

  triggerInput(nextValue: string, type: 'input' | 'change' = 'input'): void {
    this.value = nextValue;
    const ev: FakeEvent = {
      type,
      bubbles: true,
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      propagationStopped: false,
      preventDefault() {
        ev.defaultPrevented = true;
      },
      stopPropagation() {
        ev.propagationStopped = true;
      },
    };
    for (const cb of [...(this.listeners.get(type) ?? [])]) {
      cb.call(this, ev);
    }
    if (type === 'input' && typeof this.oninput === 'function') {
      (this.oninput as (e: FakeEvent) => void).call(this, ev);
    }
  }

  triggerBlur(): void {
    const ev: FakeEvent = {
      type: 'blur',
      bubbles: false,
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      propagationStopped: false,
      preventDefault() {
        ev.defaultPrevented = true;
      },
      stopPropagation() {
        ev.propagationStopped = true;
      },
    };
    for (const cb of [...(this.listeners.get('blur') ?? []), ...(this.listeners.get('focusout') ?? [])]) {
      cb.call(this, ev);
    }
  }

  triggerKeyDown(init: { key: string; repeat?: boolean }): FakeEvent {
    const ev: FakeEvent & { key: string; repeat: boolean } = {
      type: 'keydown',
      bubbles: true,
      key: init.key,
      repeat: Boolean(init.repeat),
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      propagationStopped: false,
      preventDefault() {
        ev.defaultPrevented = true;
      },
      stopPropagation() {
        ev.propagationStopped = true;
      },
    };
    for (const cb of [...(this.listeners.get('keydown') ?? [])]) {
      cb.call(this, ev);
    }
    return ev;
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

  findAll(predicate: (el: FakeHTMLElement) => boolean): FakeHTMLElement[] {
    const out: FakeHTMLElement[] = [];
    const walk = (node: FakeNode) => {
      for (const child of node.childNodes) {
        if (child instanceof FakeHTMLElement) {
          if (predicate(child)) out.push(child);
          walk(child);
        }
      }
    };
    walk(this);
    return out;
  }

  findButtons(): FakeHTMLElement[] {
    return this.findAll((el) => el.tagName === 'BUTTON');
  }
}

export class FakeDocument extends FakeEventTarget {
  hidden = false;
  body: FakeHTMLElement;

  constructor() {
    super();
    this.body = new FakeHTMLElement(this, 'body');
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

  dispatchVisibilityChange(): void {
    const ev: FakeEvent = {
      type: 'visibilitychange',
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      propagationStopped: false,
      preventDefault() {
        ev.defaultPrevented = true;
      },
      stopPropagation() {
        ev.propagationStopped = true;
      },
    };
    for (const cb of this.getListeners('visibilitychange')) {
      cb(ev);
    }
  }
}
