import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import { USERNAME_MAX_LEN, USERNAME_MIN_LEN } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement, FakeNode } from '../testFakeDom';
import { AuthModal } from './AuthModal';

vi.mock('../useModalFocusTrap', () => ({
  useModalFocusTrap: () => {},
}));

function findElements(root: FakeNode, pred: (el: FakeHTMLElement) => boolean): FakeHTMLElement[] {
  const out: FakeHTMLElement[] = [];
  const walk = (node: FakeNode) => {
    if (node instanceof FakeHTMLElement) {
      if (pred(node)) out.push(node);
      for (const ch of node.childNodes) walk(ch);
    }
  };
  walk(root);
  return out;
}

describe('AuthModal registration policy handling', () => {
  let fakeDoc: FakeDocument;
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

  beforeEach(() => {
    fakeDoc = new FakeDocument();
    container = fakeDoc.createElement('div');
    fakeDoc.body.appendChild(container);
    vi.stubGlobal('document', fakeDoc);
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    });
    rafQueue = [];
    prevRaf = options.requestAnimationFrame;
    options.requestAnimationFrame = (cb) => {
      rafQueue.push(cb);
    };
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    options.requestAnimationFrame = prevRaf;
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('登録条件が未取得・取得失敗のときは登録を保留して再試行を案内し、ログインは妨げない', async () => {
    const onRetry = vi.fn();
    const registerSpy = vi.spyOn(api, 'register');
    const loginSpy = vi.spyOn(api, 'login').mockResolvedValue({
      ok: true,
      user: { id: 1, username: 'alice', ap: 100 } as Awaited<ReturnType<typeof api.login>>['user'],
    });
    const onAuthSuccess = vi.fn();

    render(
      <AuthModal
        registrationPolicyStatus="error"
        onRetryRegistrationPolicy={onRetry}
        onClose={() => {}}
        onAuthSuccess={onAuthSuccess}
        onToast={() => {}}
      />,
      container as unknown as Element
    );
    await flushEffects();

    expect(container.textContent).toContain('登録条件を取得できませんでした');
    const submitBtn = findElements(container, (el) => el.tagName === 'BUTTON' && el.textContent.includes('登録して開始'))[0];
    expect(submitBtn).toBeDefined();
    expect(submitBtn.disabled).toBe(true);

    const retryBtn = findElements(container, (el) => el.tagName === 'BUTTON' && el.textContent.includes('再試行'))[0];
    expect(retryBtn).toBeDefined();
    retryBtn.click();
    expect(onRetry).toHaveBeenCalledOnce();
    expect(registerSpy).not.toHaveBeenCalled();

    // ログインへ切り替えると送信ボタンが有効になりログインできる
    const toggleBtn = findElements(container, (el) => el.tagName === 'BUTTON' && el.textContent.includes('ログインへ切替'))[0];
    toggleBtn.click();
    await flushEffects();

    const loginSubmitBtn = findElements(
      container,
      (el) => el.tagName === 'BUTTON' && el.textContent.trim() === 'ログイン'
    )[0];
    expect(loginSubmitBtn).toBeDefined();
    expect(loginSubmitBtn.disabled).toBe(false);

    const usernameInput = findElements(
      container,
      (el) => el.tagName === 'INPUT' && el.getAttribute('id') === 'auth-username'
    )[0];
    usernameInput.triggerInput('alice');
    await flushEffects();

    const form = findElements(container, (el) => el.tagName === 'FORM')[0];
    const formListeners = (
      form as unknown as { listeners: Map<string, Array<(e: unknown) => void>> }
    ).listeners;
    const submitHandlers = formListeners.get('submit') ?? formListeners.get('Submit') ?? [];
    expect(submitHandlers.length).toBeGreaterThan(0);
    submitHandlers[0].call(form, {
      type: formListeners.has('submit') ? 'submit' : 'Submit',
      preventDefault: () => {},
    });
    await flushEffects();
    expect(loginSpy).toHaveBeenCalledOnce();
    expect(onAuthSuccess).toHaveBeenCalledOnce();
  });

  it('補助文字を含む登録名でUTF-16属性による途中制限をせずコードポイント数で表示と登録可否を一致させる', async () => {
    const validMaxName = '🌱'.repeat(USERNAME_MAX_LEN);
    const overMaxName = '🌱'.repeat(USERNAME_MAX_LEN + 1);
    const registerSpy = vi.spyOn(api, 'register').mockResolvedValue({
      ok: true,
      user: { id: 2, username: validMaxName, ap: 100 } as Awaited<ReturnType<typeof api.register>>['user'],
    });
    render(
      <AuthModal
        registrationPolicyStatus="ready"
        onClose={() => {}}
        onAuthSuccess={() => {}}
        onToast={() => {}}
      />,
      container as unknown as Element
    );
    await flushEffects();

    const usernameInput = findElements(
      container,
      (el) => el.tagName === 'INPUT' && el.getAttribute('id') === 'auth-username'
    )[0];
    const passwordInput = findElements(
      container,
      (el) => el.tagName === 'INPUT' && el.getAttribute('id') === 'auth-password'
    )[0];
    // UTF-16 の minLength / maxLength 属性が付いていないこと
    expect(usernameInput.getAttribute('minlength')).toBeNull();
    expect(usernameInput.getAttribute('maxlength')).toBeNull();

    // 補助文字で上限+1文字 -> 上限超過表示かつ登録拒否
    usernameInput.triggerInput(overMaxName);
    passwordInput.triggerInput('password123');
    await flushEffects();
    expect(container.textContent).toContain(`${USERNAME_MAX_LEN + 1} / ${USERNAME_MAX_LEN}`);

    const form = findElements(container, (el) => el.tagName === 'FORM')[0];
    const formListeners = (
      form as unknown as { listeners: Map<string, Array<(e: unknown) => void>> }
    ).listeners;
    const triggerSubmit = () => {
      const handlers = formListeners.get('submit') ?? formListeners.get('Submit') ?? [];
      handlers[0].call(form, {
        type: formListeners.has('submit') ? 'submit' : 'Submit',
        preventDefault: () => {},
      });
    };

    triggerSubmit();
    await flushEffects();
    expect(registerSpy).not.toHaveBeenCalled();
    expect(container.textContent).toContain(`${USERNAME_MIN_LEN}〜${USERNAME_MAX_LEN}文字`);

    // 補助文字で上限ちょうど（UTF-16 では 2倍のユニット数）-> 上限表示かつ登録成功
    usernameInput.triggerInput(validMaxName);
    await flushEffects();
    expect(container.textContent).toContain(`${USERNAME_MAX_LEN} / ${USERNAME_MAX_LEN}`);
    triggerSubmit();
    await flushEffects();
    expect(registerSpy).toHaveBeenCalledWith(validMaxName, 'password123', undefined, undefined);
  });

  it('送信中は onBusyChange(true) を通知し、完了後に onBusyChange(false) を通知する', async () => {
    let resolveLogin!: (value: Awaited<ReturnType<typeof api.login>>) => void;
    vi.spyOn(api, 'login').mockImplementation(
      () => new Promise((resolve) => { resolveLogin = resolve; })
    );
    const onBusyChange = vi.fn();
    render(
      <AuthModal
        registrationPolicyStatus="ready"
        onBusyChange={onBusyChange}
        onClose={() => {}}
        onAuthSuccess={() => {}}
        onToast={() => {}}
      />,
      container as unknown as Element
    );
    await flushEffects();

    const toggleBtn = findElements(
      container,
      (el) => el.tagName === 'BUTTON' && el.textContent.includes('ログインへ切替')
    )[0];
    toggleBtn.click();
    await flushEffects();

    const usernameInput = findElements(
      container,
      (el) => el.tagName === 'INPUT' && el.getAttribute('id') === 'auth-username'
    )[0];
    usernameInput.triggerInput('alice');
    await flushEffects();

    const form = findElements(container, (el) => el.tagName === 'FORM')[0];
    const formListeners = (
      form as unknown as { listeners: Map<string, Array<(e: unknown) => void>> }
    ).listeners;
    const handlers = formListeners.get('submit') ?? formListeners.get('Submit') ?? [];
    handlers[0].call(form, {
      type: formListeners.has('submit') ? 'submit' : 'Submit',
      preventDefault: () => {},
    });
    expect(onBusyChange).toHaveBeenCalledWith(true);

    resolveLogin({
      ok: true,
      user: { id: 1, username: 'alice', ap: 100 } as Awaited<ReturnType<typeof api.login>>['user'],
    });
    await flushEffects();
    expect(onBusyChange).toHaveBeenLastCalledWith(false);
  });
});
