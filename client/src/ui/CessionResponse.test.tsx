import { h, render } from 'preact';
import { useState } from 'preact/hooks';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import { api } from '../shared/api';
import { setToastDisabled } from '../shared/toast';
import { useToastManager } from './useToastManager';
import { useCessionController } from './hooks/useCessionController';
import { FakeDocument } from './testFakeDom';
import { FactionModal, type FactionModalProps } from './FactionModal';
import { NotificationsModal, type NotificationsModalProps } from './modals/NotificationsModal';
import { CessionConfirmModal, CessionPreviewBar } from './CessionControls';

vi.mock('./useModalFocusTrap', () => ({ useModalFocusTrap: () => {} }));
vi.mock('./modals/faction/FactionPolicyTab', () => ({ FactionPolicyTab: () => null }));
vi.mock('../shared/sound', () => ({ playErrorSound: vi.fn(), playNoticeSound: vi.fn() }));

const a = {
  id: 101, from_faction_id: 20, to_faction_id: 10, mode: 'partial' as const,
  cell_count: 1, core_count: 0, bbox: null, created_at: '2026-01-01T00:00:00Z',
};
const b = { ...a, id: 102, from_faction_id: 30 };
const detail = (p = a, x = 0) => ({
  ...p, confirmation_token: String(x), proposed_cell_count: 1, proposed_core_count: 0,
  active_spans: [[0, x, x]], lost_spans: [], active_cell_count: 1, active_core_count: 0,
  lost_cell_count: 0, from_total_territory: 5, member_count: 1, would_lose_all_on_partial: false,
});

afterEach(() => {
  act(() => render(null, document.body));
  setToastDisabled(false);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function mount(initial: 'faction' | 'notifications') {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', { setTimeout, clearTimeout });
  setToastDisabled(true);
  const get = vi.spyOn(api, 'getCessionProposal');
  const requests: { signal: AbortSignal; finish: (data: unknown, status?: number) => void }[] = [];
  // abort 後も応答を返せるようにして、順序の逆転を再現する。
  vi.stubGlobal('fetch', vi.fn((url: string, opts: RequestInit) => {
    if (!url.includes('/cession/')) throw new Error(url);
    return new Promise<Response>(resolve => requests.push({
      signal: opts.signal!,
      finish: (data, status = 200) => resolve(Response.json(data, { status })),
    }));
  }));
  const user = { id: 1, faction_id: 10, logout_id: 'session', permissions: { is_leader: true } };
  const factions = [10, 20, 30].map(id => ({
    id, name: '国' + id, color_id: 1, territory_count: 5, core_count: 1, member_count: 1,
  }));
  vi.spyOn(api, 'getFactionDetail').mockResolvedValue({
    ...factions[0], leader_user_id: 1, initial_core_used: 0, allow_auto_paint: true, members: [],
  });
  const deps = {
    stateRef: { current: { user, boardWidth: 10, boardHeight: 10 } },
    buffersRef: { current: null }, factionMapRef: { current: new Map(factions.map(f => [f.id, f])) },
    user, factions, myFaction: factions[0], seasonPhase: 'active', boardLoaded: true,
    boardSummarySeq: 0, actionSeq: 0, unmountedRef: { current: false },
    timelapseModeRef: { current: false }, multiSelectRunningRef: { current: false },
    autoPaintEditActiveRef: { current: false }, selectedInfoRef: { current: null },
    resetCessionStateRef: { current: vi.fn() }, exitMultiSelectModeRef: { current: vi.fn() },
    focusLogAreaSpansRef: { current: vi.fn() }, forceRefreshMetadataRef: { current: vi.fn() },
    setPinnedFactionId: vi.fn(), setSelectedCell: vi.fn(), notifyInspectListeners: vi.fn(),
    requestOverlayRedraw: vi.fn(),
  };
  function Screen({ proposals }: { proposals: typeof a[] }) {
    const [modal, setModal] = useState<typeof initial | null>(initial);
    const { addToast, toasts } = useToastManager();
    const diplomacy = { wars: [], truces: [], alliances: [], ceasefire_proposals: [], cession_proposals: proposals };
    const closeModal = () => setModal(null);
    const ctrl = useCessionController({
      ...deps, diplomacy, modal, addToast, closeModal,
    } as unknown as Parameters<typeof useCessionController>[0]);
    const common = {
      user: deps.user, factions, diplomacy, phase: 'active', onClose: closeModal,
      cessionBusy: ctrl.cessionBusy, cessionFeedback: ctrl.cessionFeedback,
      cessionResponseId: ctrl.cessionResponseId, onInspectCession: ctrl.inspectCessionProposal,
      onCancelCessionPreview: ctrl.cancelPendingCessionPreview,
      onRequestRespondCession: ctrl.handleRespondCessionDirect,
    };
    const preview = ctrl.cessionPreview;
    const confirm = ctrl.cessionConfirm;
    return <>
      <button onClick={() => setModal(initial)}>再表示</button>
      {modal === 'faction' && h(FactionModal, {
        ...common, refreshSeq: 1, initialTab: 'cession', initialCoreQuota: 1,
      } as unknown as FactionModalProps)}
      {modal === 'notifications' && h(NotificationsModal, {
        ...common, notifications: [], onMarkAllRead: vi.fn(),
      } as unknown as NotificationsModalProps)}
      {preview && h(CessionPreviewBar, {
        detail: preview, myFactionId: 10, isLeader: true, isViceLeader: false, isPhaseLocked: false,
        factionMap: deps.factionMapRef.current, busy: ctrl.cessionBusy, feedback: ctrl.mapCessionFeedback,
        onClose: ctrl.resetCessionState, onAcceptClick: () =>
          ctrl.handleRespondCessionDirect(proposals.find(p => p.id === preview.id)!, true),
      } as unknown as Parameters<typeof CessionPreviewBar>[0])}
      {confirm && confirm.kind !== 'propose' && (
        <CessionConfirmModal
          {...confirm}
          fromFactionName={'国' + confirm.fromFactionId}
          toFactionName={'国' + confirm.toFactionId}
          fromColorId={1}
          toColorId={1}
          annexationMembers={null}
          busy={ctrl.cessionBusy}
          onCancel={() => ctrl.setCessionConfirm(null)}
          onConfirm={ctrl.confirmCessionAction}
        />
      )}
      {toasts.length > 0 && <div>トースト表示中</div>}
    </>;
  }
  const draw = (proposals: typeof a[]) => act(async () => {
    render(<Screen proposals={proposals} />, document.body);
  });
  await draw([a, b]);
  const button = (label: string, index = 0) => {
    const matches = doc.body.findButtons().filter(el => el.textContent.trim().startsWith(label));
    if (!matches[index]) throw new Error(doc.body.findButtons().map(el => el.textContent).join('/'));
    return matches[index];
  };
  const click = (label: string, index = 0) => act(async () => { button(label, index).click(); });
  const finish = (index: number, data: unknown, status = 200) =>
    act(async () => {
      requests[index].finish(data, status);
      await Promise.allSettled([get.mock.results[index].value]);
    });
  const changeUser = (next: typeof user) => {
    deps.user = deps.stateRef.current.user = next;
    return draw([a, b]);
  };
  return { draw, button, click, requests, finish, text: () => doc.body.textContent, user, changeUser };
}

it.each(['faction', 'notifications'] as const)('%s で離脱後の旧応答を破棄し、別の提案を再確認する', async source => {
  const ui = await mount(source);
  await ui.click('承認');
  expect(ui.text()).toContain('割譲内容を確認中');
  await ui.click('承認');
  expect(ui.requests).toHaveLength(1);
  await ui.click(source === 'faction' ? '方針・設定' : '閉じる');
  expect(ui.requests[0].signal.aborted).toBe(true);
  await ui.click(source === 'faction' ? '領土割譲' : '再表示');
  await ui.click('承認', 1);
  await ui.finish(0, detail());
  expect(ui.text()).not.toContain('承認確認');
  expect(ui.text()).toContain('割譲内容を確認中');
  await ui.finish(1, { error: 'HTTP 500' }, 500);
  expect(ui.text()).toMatch(/500.*再度操作/);
  expect(ui.text()).not.toContain('トースト表示中');
  await ui.click('承認');
  expect(ui.text()).not.toContain('500');
  await ui.finish(2, detail());
  expect(ui.text()).toContain('承認確認');
});

it('提案失効後も通知内に理由を残し、次の操作に旧エラーを持ち越さない', async () => {
  const ui = await mount('notifications');
  await ui.click('承認');
  await ui.draw([a]);
  expect(ui.requests[0].signal.aborted).toBe(false);
  await ui.draw([]);
  expect(ui.requests[0].signal.aborted).toBe(true);
  expect(ui.text()).toContain('一覧を確認');
  await ui.draw([b]);
  await ui.click('却下');
  await ui.finish(0, { error: '旧エラー' }, 500);
  expect(ui.text()).not.toMatch(/旧エラー|一覧を確認/);
  expect(ui.requests[1].signal.aborted).toBe(false);
  await ui.finish(1, detail(b));
  expect(ui.text()).toContain('却下確認');
});

it('マップ承認で同数の範囲変更を再確認し、閉じた後に応答を反映しない', async () => {
  const ui = await mount('notifications');
  await ui.click('マップで確認');
  await ui.finish(0, detail());
  await ui.click('承認して');
  expect(ui.text()).toContain('割譲を処理中');
  await ui.click('承認して');
  expect(ui.requests).toHaveLength(2);
  await ui.finish(1, detail(a, 1));
  expect(ui.text()).toContain('再度承認');
  expect(ui.text()).not.toMatch(/承認確認|トースト表示中/);
  await ui.click('承認して');
  await ui.click('閉じる');
  expect(ui.requests[2].signal.aborted).toBe(true);
  await ui.click('再表示');
  await ui.finish(2, detail(a, 1));
  expect(ui.text()).not.toMatch(/承認確認|再度承認/);
  expect(ui.button('承認').disabled).toBe(false);
});

it('勢力タブの権限喪失で取得を中断し、案内を別ユーザーに引き継がない', async () => {
  const ui = await mount('faction');
  await ui.click('承認');
  await ui.changeUser({ ...ui.user, permissions: { is_leader: false } });
  expect(ui.requests[0].signal.aborted).toBe(true);
  expect(ui.text()).toContain('操作権限が変更');
  await ui.changeUser({ ...ui.user, id: 2 });
  await ui.finish(0, detail());
  expect(ui.text()).not.toMatch(/操作権限が変更|承認確認/);
});

it('通知の取得失敗はセッション切替で消え、元のセッションでも復活しない', async () => {
  const ui = await mount('notifications');
  await ui.click('承認');
  await ui.finish(0, { error: 'HTTP 500' }, 500);
  expect(ui.text()).toContain('500');
  await ui.changeUser({ ...ui.user, logout_id: 'another' });
  expect(ui.text()).not.toContain('500');
  await ui.changeUser(ui.user);
  expect(ui.text()).not.toContain('500');
});
