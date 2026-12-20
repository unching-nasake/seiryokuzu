import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../../shared/api';
import type { FactionDetail } from '../../../shared/protocol';
import { FakeDocument } from '../../testFakeDom';
import { FactionPolicyTab } from './FactionPolicyTab';

type AnyFakeEl = {
  nodeType: number;
  tagName?: string;
  value?: string;
  disabled?: boolean;
  textContent?: string;
  data?: string;
  getAttribute?: (name: string) => string | null;
  childNodes?: AnyFakeEl[];
  listeners?: Map<string, Array<(ev: unknown) => void>>;
  l?: Record<string, (ev: unknown) => void>;
};

function findAll(root: AnyFakeEl, pred: (el: AnyFakeEl) => boolean): AnyFakeEl[] {
  const out: AnyFakeEl[] = [];
  const walk = (node: AnyFakeEl) => {
    if (pred(node)) out.push(node);
    for (const child of node.childNodes ?? []) walk(child);
  };
  walk(root);
  return out;
}

function getText(node: AnyFakeEl): string {
  if (node.nodeType === 3) return node.data ?? node.textContent ?? '';
  return (node.childNodes ?? []).map(getText).join('');
}

function dispatchFake(el: AnyFakeEl, type: string): void {
  const ev = {
    type,
    bubbles: true,
    target: el,
    currentTarget: el,
    defaultPrevented: false,
    propagationStopped: false,
    preventDefault() { ev.defaultPrevented = true; },
    stopPropagation() { ev.propagationStopped = true; },
  };
  const capType = type[0].toUpperCase() + type.slice(1);
  const listeners = el.listeners?.get(type) ?? el.listeners?.get(capType) ?? [];
  if (listeners.length > 0) {
    for (const cb of listeners) {
      cb.call(el, { ...ev, type: el.listeners?.has(type) ? type : capType });
    }
    return;
  }
  const propHandler = el.l?.[type] ?? el.l?.[type.toLowerCase()];
  if (propHandler) propHandler(ev);
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function makeDetail(name: string): FactionDetail {
  return {
    id: 10,
    name,
    color_id: 1,
    leader_user_id: 1,
    initial_core_used: 1,
    territory_count: 10,
    core_count: 1,
    allow_auto_paint: true,
    allow_member_declare_war: false,
    allow_member_recolor: false,
    join_policy: 0,
    members: [],
  };
}

function setup() {
  const fakeDoc = new FakeDocument();
  vi.stubGlobal('document', fakeDoc);
  const container = fakeDoc.createElement('div');
  const busyRef = { current: false };
  const mountedRef = { current: true };
  const onDetailNameUpdated = vi.fn();
  const onReloadDetail = vi.fn(async () => {});
  const onRefresh = vi.fn(async () => {});
  const onToast = vi.fn();

  const renderTab = (name: string) => {
    act(() => {
      render(
        h(FactionPolicyTab, {
          actor: { id: 1, faction_id: 10, logout_id: 'sess-1' },
          detail: makeDetail(name),
          myFactionId: 10,
          isLeader: true,
          canEditPerms: true,
          maxNameLen: 16,
          isPhaseLocked: false,
          busy: false,
          busyRef,
          mountedRef,
          setBusy: () => {},
          onDetailNameUpdated,
          onReloadDetail,
          onRefresh,
          onUpdateFactionSettings: async () => true,
          onToast,
        }),
        container as unknown as Element
      );
    });
  };

  return {
    container: container as unknown as AnyFakeEl,
    renderTab,
    onDetailNameUpdated,
    onReloadDetail,
    onRefresh,
    onToast,
  };
}

it('更新通知が先に到着してA→Bへ変わった場合、入力値Cと旧名Aを保持し最新名Bを表示する', async () => {
  const renameSpy = vi.spyOn(api, 'renameFaction').mockResolvedValue({
    ok: true,
    name: 'C',
    changed: true,
  });
  const env = setup();
  env.renderTab('A');

  const input = findAll(env.container, (el) => el.tagName === 'INPUT')[0];
  act(() => {
    input.value = 'C';
    dispatchFake(input, 'input');
  });

  // 更新通知が先着し、detail.name が B へ更新される
  env.renderTab('B');

  const inputAfter = findAll(env.container, (el) => el.tagName === 'INPUT')[0];
  expect(inputAfter.value).toBe('C');
  const alertEl = findAll(env.container, (el) => el.getAttribute?.('role') === 'alert')[0];
  expect(alertEl).toBeTruthy();
  expect(getText(alertEl)).toContain('B');
  expect(getText(alertEl)).toContain('A');

  // 未確認のままでは送信できない
  const form = findAll(env.container, (el) => el.tagName === 'FORM')[0];
  await act(async () => {
    dispatchFake(form, 'submit');
  });
  expect(renameSpy).not.toHaveBeenCalled();

  // 最新名を確認し直してから保存すると expectedName='B' で送信される
  const confirmBtn = findAll(
    env.container,
    (el) => el.tagName === 'BUTTON' && getText(el).includes('最新名を確認し直す')
  )[0];
  act(() => {
    dispatchFake(confirmBtn, 'click');
  });
  expect(findAll(env.container, (el) => el.tagName === 'INPUT')[0].value).toBe('C');
  await act(async () => {
    dispatchFake(form, 'submit');
  });
  expect(renameSpy).toHaveBeenCalledWith(
    10,
    'C',
    { id: 1, faction_id: 10, logout_id: 'sess-1' },
    'B'
  );
  expect(env.onDetailNameUpdated).toHaveBeenCalledWith(10, 'C');
});

it('送信が先着して409が返った場合、入力値Cを残しつつ最新名Bを表示し確認後の保存で成功する', async () => {
  const renameSpy = vi
    .spyOn(api, 'renameFaction')
    .mockRejectedValueOnce(
      new ApiError(409, '勢力名が変更されています', 'entity_target_mismatch', {
        current_name: 'B',
      })
    )
    .mockResolvedValueOnce({
      ok: true,
      name: 'C',
      changed: true,
    });
  const env = setup();
  env.renderTab('A');

  const input = findAll(env.container, (el) => el.tagName === 'INPUT')[0];
  act(() => {
    input.value = 'C';
    dispatchFake(input, 'input');
  });

  const form = findAll(env.container, (el) => el.tagName === 'FORM')[0];
  await act(async () => {
    dispatchFake(form, 'submit');
    for (let i = 0; i < 6; i++) await Promise.resolve();
  });

  expect(renameSpy).toHaveBeenNthCalledWith(
    1,
    10,
    'C',
    { id: 1, faction_id: 10, logout_id: 'sess-1' },
    'A'
  );
  expect(env.onDetailNameUpdated).toHaveBeenCalledWith(10, 'B');
  expect(env.onReloadDetail).toHaveBeenCalledWith(10, true);
  expect(env.onRefresh).toHaveBeenCalled();

  // 入力値Cは残り、最新名Bが表示される
  expect(findAll(env.container, (el) => el.tagName === 'INPUT')[0].value).toBe('C');
  const alertEl = findAll(env.container, (el) => el.getAttribute?.('role') === 'alert')[0];
  expect(getText(alertEl)).toContain('B');

  // 最新名を確認し直して再送信
  const confirmBtn = findAll(
    env.container,
    (el) => el.tagName === 'BUTTON' && getText(el).includes('最新名を確認し直す')
  )[0];
  act(() => {
    dispatchFake(confirmBtn, 'click');
  });
  await act(async () => {
    dispatchFake(form, 'submit');
    for (let i = 0; i < 6; i++) await Promise.resolve();
  });
  expect(renameSpy).toHaveBeenNthCalledWith(
    2,
    10,
    'C',
    { id: 1, faction_id: 10, logout_id: 'sess-1' },
    'B'
  );
});

it('競合中に最新名と同じ値を入力した場合は変更なし扱いで送信しない', async () => {
  const renameSpy = vi.spyOn(api, 'renameFaction');
  const env = setup();
  env.renderTab('A');

  const input = findAll(env.container, (el) => el.tagName === 'INPUT')[0];
  act(() => {
    input.value = 'C';
    dispatchFake(input, 'input');
  });
  env.renderTab('B');

  const inputAfter = findAll(env.container, (el) => el.tagName === 'INPUT')[0];
  act(() => {
    inputAfter.value = 'B';
    dispatchFake(inputAfter, 'input');
  });
  expect(findAll(env.container, (el) => el.getAttribute?.('role') === 'alert')).toHaveLength(0);
  const form = findAll(env.container, (el) => el.tagName === 'FORM')[0];
  await act(async () => {
    dispatchFake(form, 'submit');
  });
  expect(renameSpy).not.toHaveBeenCalled();
});
