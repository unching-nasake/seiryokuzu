import { batchWarTargetIds, sameBatchWarTargets } from './multiSelect/types';
import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeDocument, type FakeEvent, FakeHTMLElement } from './testFakeDom';
import { MultiSelectBar } from './MultiSelectControls';

type MultiSelectBarProps = Parameters<typeof MultiSelectBar>[0];

describe('MultiSelectBar', () => {
  let doc: FakeDocument;
  let container: FakeHTMLElement;
  let rafQueue: Array<() => void>;
  let prevRaf: typeof options.requestAnimationFrame;

  const flushEffects = async () => {
    for (let i = 0; i < 4; i += 1) {
      await Promise.resolve();
    }
    while (rafQueue.length > 0) {
      const batch = rafQueue.splice(0, rafQueue.length);
      for (const cb of batch) cb();
      for (let i = 0; i < 4; i += 1) {
        await Promise.resolve();
      }
    }
  };

  beforeEach(() => {
    doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', {
      innerWidth: 1280,
      innerHeight: 800,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      matchMedia: vi.fn(() => ({
        matches: false,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      })),
    });
    container = doc.createElement('div');
    doc.body.appendChild(container);
    rafQueue = [];
    prevRaf = options.requestAnimationFrame;
    options.requestAnimationFrame = (cb: () => void) => {
      rafQueue.push(cb);
    };
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    options.requestAnimationFrame = prevRaf;
    vi.unstubAllGlobals();
  });

  function renderBar(overrides: Partial<MultiSelectBarProps> = {}) {
    const props: MultiSelectBarProps = {
      actionMode: 1,
      onChangeActionMode: vi.fn(),
      selectedColorId: 10,
      onSelectColor: vi.fn(),
      paintColorId: null,
      onSelectPaintColor: vi.fn(),
      paletteOpen: true,
      onTogglePalette: vi.fn(),
      onClosePalette: vi.fn(),
      myFactionColorId: 42,
      onApplyPaintColorToAll: vi.fn(),
      recentColors: [],
      eyedropperActive: false,
      onToggleEyedropper: vi.fn(),
      selectedCount: 1,
      maxCells: 100,
      plan: null,
      planPending: false,
      availableAp: 10,
      canRecolor: true,
      tool: 'cell',
      targetLayers: null,
      maxLayers: 10,
      onChangeTool: vi.fn(),
      onChangeTargetLayers: vi.fn(),
      running: false,
      progress: null,
      onClear: vi.fn(),
      onExit: vi.fn(),
      onExecute: vi.fn(),
      onCancelRun: vi.fn(),
      ...overrides,
    };
    render(<MultiSelectBar {...props} />, container as unknown as Element);
    return props;
  }

  it.each([
    { name: '既存領土1000マスを1層から3層へ', owned: 1000, claim: 0, seconds: 1149 },
    { name: '既存領土と空き地の混在', owned: 1, claim: 1, seconds: 3 },
    { name: '空き地1マスを3層へ', owned: 0, claim: 1, seconds: 2 },
    { name: '既存領土1マスで所要時間0秒', owned: 1, claim: 0, seconds: 0 },
  ])('塗りの見積に正の所要時間だけを表示する（$name）', ({ owned, claim, seconds }) => {
    const selectedCount = owned + claim;
    const executable = Array.from({ length: selectedCount }, (_, x) => ({
      x, y: 0, key: x, order: x + 1,
      kind: x < owned ? 'reinforce' as const : 'claim' as const,
      startLayers: x < owned ? 1 : 0,
      targetLayers: 3,
      actionCount: x < owned ? 1 : 2,
      costAp: 2, colorId: null, targetFactionId: 0, needsWarConfirm: false,
      isEnclave: false, coreDistance: 0, coreDistanceAddedAp: 0,
    }));
    renderBar({
      actionMode: 0, paletteOpen: false, selectedCount, maxCells: 1000,
      targetLayers: 3, availableAp: 3000, paintMaxPerSec: 1, paintBurst: 1,
      plan: {
        executable, alreadySatisfied: [], skipped: [], targetLayers: 3,
        totalActionCount: owned + claim * 2, totalCostAp: selectedCount * 2,
        counts: { claim, reinforce: selectedCount, capture: 0, recolor: 0 },
        insufficientAp: false, warTargets: [], enclaveCount: 0,
        coreDistancePenaltyCount: 0, reorderedForAdjacency: false,
      },
    });
    const text = container.textContent;
    const actions = claim ? ` (計${owned + claim * 2}回)` : '';
    expect(text).toContain(`実行 ${selectedCount}マス${actions} · 消費`);
    if (seconds > 0) expect(text).toContain(`AP (約${seconds}秒)`);
    else expect(text).not.toContain('秒)');
  });

  it('塊選択ボタンからツールを切り替える', () => {
    const props = renderBar();
    container.findButtons().find(b => b.textContent.includes('塊選択'))!.click();
    expect(props.onChangeTool).toHaveBeenCalledWith('cluster');
  });

  it('層数設定のEscapeは複数選択終了まで伝播しない', async () => {
    const props = renderBar({ actionMode: 0, paletteOpen: false });
    await flushEffects();
    const toggle = container.findButtons().find(b => b.textContent.includes('+1層 (通常)'))!;
    toggle.click();
    await flushEffects();
    Object.assign(doc, { querySelector: () => null });
    const stopPropagation = vi.fn();
    const event = { key: 'Escape', stopPropagation } as unknown as FakeEvent;
    for (const listener of doc.getListeners('keydown')) listener(event);
    await flushEffects();
    expect(stopPropagation).toHaveBeenCalledOnce();
    expect(toggle.textContent).toContain('▾');
    expect(props.onExit).not.toHaveBeenCalled();
    expect(doc.getListeners('keydown')).toHaveLength(0);
  });

  it('256色のうち選択中の色だけがTab移動の対象になる', async () => {
    renderBar({ selectedColorId: 10 });
    await flushEffects();
    const colors = container.findButtons().filter(b => b.className.startsWith('swatch'));
    expect(colors).toHaveLength(256);
    expect(colors.filter(b => b.getAttribute('tabIndex') === '0').map(b => b.getAttribute('aria-label')))
      .toEqual(['変更カラー #10']);
  });

  it('パレット内の「勢力色」ボタン押下で自勢力代表色を選択してパレットを閉じる', async () => {
    const props = renderBar({ selectedColorId: 10, myFactionColorId: 42, paletteOpen: true });
    await flushEffects();

    const factionColorBtn = container.findAll(
      (el) => el.tagName === 'BUTTON' && el.textContent.trim() === '勢力色'
    )[0];
    expect(factionColorBtn).toBeDefined();
    expect(factionColorBtn.className).not.toContain('ms-toggle-active');

    factionColorBtn.click();
    await flushEffects();

    expect(props.onSelectColor).toHaveBeenCalledWith(42);
    expect(props.onClosePalette).toHaveBeenCalledTimes(1);
  });

  it('選択中の変更色が勢力代表色と一致するときラベルとアクティブ状態を表示する', async () => {
    renderBar({ selectedColorId: 42, myFactionColorId: 42, paletteOpen: true });
    await flushEffects();

    const toggleBtn = container.findAll(
      (el) => el.tagName === 'BUTTON' && el.textContent.includes('勢力色 (#42)')
    )[0];
    expect(toggleBtn).toBeDefined();

    const factionColorBtn = container.findAll(
      (el) => el.tagName === 'BUTTON' && el.textContent.trim() === '勢力色'
    )[0];
    expect(factionColorBtn).toBeDefined();
    expect(factionColorBtn.className).toContain('ms-toggle-active');
  });

  it('選択中の変更色が勢力代表色と異なるときは従来通り「色 #N」を表示する', async () => {
    renderBar({ selectedColorId: 10, myFactionColorId: 42, paletteOpen: false });
    await flushEffects();

    const toggleBtn = container.findAll(
      (el) => el.tagName === 'BUTTON' && el.textContent.includes('色 #10')
    )[0];
    expect(toggleBtn).toBeDefined();
  });

  it('勢力未所属（myFactionColorId === null）のときは「勢力色」ボタンを表示しない', async () => {
    renderBar({ selectedColorId: 10, myFactionColorId: null, paletteOpen: true });
    await flushEffects();

    const factionColorButtons = container.findAll(
      (el) => el.tagName === 'BUTTON' && el.textContent.trim() === '勢力色'
    );
    expect(factionColorButtons).toHaveLength(0);
  });

  it('既存の見積がある状態で再計算中になってもチップ行・見積表示を消さずレイアウトを維持する', async () => {
    const plan = {
      executable: [
        {
          x: 1,
          y: 1,
          key: 11,
          kind: 'claim' as const,
          colorId: null,
          costAp: 2,
          actionCount: 1,
          isEnclave: false,
          coreDistance: 0,
          coreDistanceAddedAp: 0,
          targetFactionId: 0,
          needsWarConfirm: false,
          order: 1,
        },
      ],
      alreadySatisfied: [],
      skipped: [{ x: 2, y: 2, key: 22, reason: '隣接なし' }],
      totalCostAp: 2,
      totalActionCount: 1,
      targetLayers: null,
      insufficientAp: false,
      counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };
    renderBar({
      actionMode: 0,
      paletteOpen: false,
      selectedCount: 2,
      plan,
      planPending: true,
      onRemoveSkipped: vi.fn(),
    });
    await flushEffects();

    expect(container.textContent).not.toContain('見積計算中...');
    expect(container.findAll((el) => el.className === 'multi-select-chips')).toHaveLength(1);
    expect(container.textContent).toContain('空き地 1');
    expect(container.textContent).toContain('除外 1');
    const removeSkippedBtn = container.findButtons().find((b) =>
      b.textContent.includes('塗れないマスを一括解除')
    );
    expect(removeSkippedBtn).toBeDefined();
    expect(removeSkippedBtn!.disabled).toBe(true);
  });

  it('初回見積（結果なし）の計算中は「見積計算中...」を表示し空のチップ行を出さない', async () => {
    renderBar({
      actionMode: 0,
      paletteOpen: false,
      selectedCount: 1,
      plan: null,
      planPending: true,
    });
    await flushEffects();

    expect(container.textContent).toContain('見積計算中...');
    expect(container.findAll((el) => el.className === 'multi-select-chips')).toHaveLength(0);
  });

  it('実行ボタンにフォーカスした状態のリピート Enter は既定動作を止め、初回 Enter とクリックは維持する', async () => {
    const props = renderBar({
      actionMode: 0,
      paletteOpen: false,
      selectedCount: 1,
      plan: {
        executable: [
          {
            x: 1,
            y: 1,
            key: 11,
            kind: 'claim',
            costAp: 1,
            targetFactionId: 0,
            needsWarConfirm: false,
            colorId: null,
            isEnclave: false,
            coreDistance: 1,
            coreDistanceAddedAp: 0,
            order: 1,
          },
        ],
        skipped: [],
        totalCostAp: 1,
        targetLayers: null,
        insufficientAp: false,
        counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
        warTargets: [],
        enclaveCount: 0,
        coreDistancePenaltyCount: 0,
        reorderedForAdjacency: false,
      },
    });
    await flushEffects();

    const execBtn = container.findButtons().find((b) =>
      b.textContent.includes('実行') && !b.disabled
    );
    expect(execBtn).toBeDefined();

    const firstEnter = execBtn!.triggerKeyDown({ key: 'Enter', repeat: false });
    expect(firstEnter.defaultPrevented).toBe(false);

    const repeatEnter = execBtn!.triggerKeyDown({ key: 'Enter', repeat: true });
    expect(repeatEnter.defaultPrevented).toBe(true);

    execBtn!.click();
    expect(props.onExecute).toHaveBeenCalledTimes(1);
  });

  it('開発モードで目標値が maxDevelopment を超えても見出しとボタンは正規化した値を表示する', async () => {
    renderBar({
      actionMode: 2,
      targetLayers: 100,
      maxLayers: 100,
      maxDevelopment: 5,
      selectedCount: 1,
      plan: {
        executable: [],
        alreadySatisfied: [],
        skipped: [],
        totalCostAp: 0,
        targetLayers: 5,
        insufficientAp: false,
        counts: { claim: 0, reinforce: 0, capture: 0, recolor: 0 },
        warTargets: [],
        enclaveCount: 0,
        coreDistancePenaltyCount: 0,
        reorderedForAdjacency: false,
      },
    });
    await flushEffects();
    const text = container.textContent;
    expect(text).toContain('複数選択: 開発度5まで');
    expect(text).toContain('開発度5まで');
    expect(text).not.toContain('開発度100まで');
  });

  it('一括開発で全達成・全対象外・混在・実行可能+対象外を正しく区別して表示する', async () => {
    const basePlan = {
      totalCostAp: 0,
      targetLayers: 3,
      insufficientAp: false,
      counts: { claim: 0, reinforce: 0, capture: 0, recolor: 0 },
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };
    const sat = [{ x: 1, y: 1, key: 11, layers: 3 }];
    const skp = [{ x: 2, y: 1, key: 12, reason: '中核マスのみ開発できます' }];
    const exe = [
      {
        x: 3,
        y: 1,
        key: 13,
        kind: 'develop' as const,
        costAp: 20,
        targetFactionId: 1,
        needsWarConfirm: false,
        colorId: null,
        isEnclave: false,
        coreDistance: 0,
        coreDistanceAddedAp: 0,
        order: 1,
      },
    ];

    // 1. 全達成
    renderBar({ actionMode: 2, targetLayers: 3, maxDevelopment: 5, selectedCount: 1, plan: { ...basePlan, executable: [], alreadySatisfied: sat, skipped: [] } });
    await flushEffects();
    expect(container.textContent).toContain('すべて目標開発度以上に到達済み');
    expect(container.textContent).toContain('※AP消費のみ・自勢力の中核マスのみ対象');
    expect(container.findButtons().find((b) => b.textContent.includes('到達済み'))?.disabled).toBe(true);

    // 2. 全対象外
    renderBar({ actionMode: 2, targetLayers: 3, maxDevelopment: 5, selectedCount: 1, plan: { ...basePlan, executable: [], alreadySatisfied: [], skipped: skp } });
    await flushEffects();
    expect(container.textContent).toContain('開発対象外 (1マス)');
    expect(container.textContent).not.toContain('すべて目標開発度以上に到達済み');
    expect(container.findButtons().find((b) => b.textContent.includes('開発対象外'))?.disabled).toBe(true);

    // 3. 混在（到達済み + 対象外）
    renderBar({ actionMode: 2, targetLayers: 3, maxDevelopment: 5, selectedCount: 2, plan: { ...basePlan, executable: [], alreadySatisfied: sat, skipped: skp } });
    await flushEffects();
    expect(container.textContent).toContain('到達済み 1マス · 開発対象外 1マス');
    expect(container.textContent).not.toContain('すべて目標開発度以上に到達済み');
    expect(container.findButtons().find((b) => b.textContent.includes('到達 1 / 対象外 1'))?.disabled).toBe(true);

    // 4. 実行可能 + 対象外（実行ボタンは有効）
    renderBar({ actionMode: 2, targetLayers: 3, maxDevelopment: 5, selectedCount: 2, availableAp: 50, plan: { ...basePlan, totalCostAp: 20, executable: exe, alreadySatisfied: [], skipped: skp } });
    await flushEffects();
    expect(container.textContent).toContain('開発 1マス · 消費 20 AP (対象外 1マス)');
    const runBtn = container.findButtons().find((b) => b.textContent.includes('一括開発'));
    expect(runBtn).toBeDefined();
    expect(runBtn!.disabled).toBe(false);
  });

  it('折りたたんだ状態で実行しても自動展開されず、中断と手動展開が可能', async () => {
    const props = renderBar({
      actionMode: 0,
      paletteOpen: false,
      running: false,
    });
    await flushEffects();

    const collapseBtn = container.findButtons().find((b) => b.textContent.includes('▼ 畳む'));
    expect(collapseBtn).toBeDefined();
    collapseBtn!.click();
    await flushEffects();

    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).toContain('toolbar-collapsed');

    renderBar({
      ...props,
      actionMode: 0,
      paletteOpen: false,
      running: true,
      progress: {
        total: 3,
        completed: 1,
        succeeded: 1,
        skipped: 0,
        failed: 0,
        currentCell: { x: 1, y: 2 },
        canceling: false,
      },
    });
    await flushEffects();

    expect(aside.className).toContain('toolbar-collapsed');
    const expandBtn = container.findButtons().find((b) => b.textContent.includes('▲ ツール'));
    expect(expandBtn).toBeDefined();
    expect(expandBtn!.disabled).toBe(false);

    const cancelBtn = container.findButtons().find((b) => b.textContent.includes('中断'));
    expect(cancelBtn).toBeDefined();
    expect(cancelBtn!.disabled).toBe(false);
    cancelBtn!.click();
    expect(props.onCancelRun).toHaveBeenCalledTimes(1);

    expandBtn!.click();
    await flushEffects();
    expect(aside.className).not.toContain('toolbar-collapsed');
  });

  it('折りたたみ状態の実行ボタンでEnterを長押ししても、実行開始後のrepeat Enterで誤中断せず再押下で中断できる', async () => {
    const executablePlan = {
      executable: [
        {
          x: 1,
          y: 1,
          key: 11,
          kind: 'claim' as const,
          costAp: 1,
          targetFactionId: 0,
          needsWarConfirm: false,
          colorId: null,
          isEnclave: false,
          coreDistance: 1,
          coreDistanceAddedAp: 0,
          order: 1,
        },
      ],
      alreadySatisfied: [],
      skipped: [],
      totalCostAp: 1,
      totalActionCount: 1,
      targetLayers: null,
      insufficientAp: false,
      counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    const props = renderBar({
      actionMode: 0,
      paletteOpen: false,
      selectedCount: 1,
      plan: executablePlan,
      running: false,
    });
    await flushEffects();

    // 1. 折りたたみ状態にする
    const collapseBtn = container.findButtons().find((b) => b.textContent.includes('▼ 畳む'))!;
    collapseBtn.click();
    await flushEffects();
    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).toContain('toolbar-collapsed');

    // 2. 折りたたみ状態の実行ボタンで初回 Enter を押下（ネイティブ既定クリック再現）
    const execBtn = container.findButtons().find((b) => b.textContent.includes('一括実行') && !b.disabled)!;
    const initialEnter = execBtn.triggerKeyDown({ key: 'Enter', repeat: false });
    expect(initialEnter.defaultPrevented).toBe(false);
    if (!initialEnter.defaultPrevented) {
      execBtn.click();
    }
    expect(props.onExecute).toHaveBeenCalledTimes(1);

    // 3. 実行開始（running: true）へ切り替え
    renderBar({
      ...props,
      actionMode: 0,
      paletteOpen: false,
      selectedCount: 1,
      plan: executablePlan,
      running: true,
      progress: {
        total: 1,
        completed: 0,
        succeeded: 0,
        skipped: 0,
        failed: 0,
        currentCell: { x: 1, y: 1 },
        canceling: false,
      },
    });
    await flushEffects();
    expect(aside.className).toContain('toolbar-collapsed');

    // key を分離しているため、実行ボタンと中断ボタンは別 DOM 要素になる
    const cancelBtn = container.findButtons().find((b) => b.textContent.includes('中断'))!;
    expect(cancelBtn).toBeDefined();
    expect(cancelBtn).not.toBe(execBtn);

    // 4. 押しっぱなしの repeat Enter（中断ボタンに届いても既定動作を止める）
    const repeatOnCancel = cancelBtn.triggerKeyDown({ key: 'Enter', repeat: true });
    expect(repeatOnCancel.defaultPrevented).toBe(true);
    if (!repeatOnCancel.defaultPrevented) {
      cancelBtn.click();
    }
    expect(props.onCancelRun).toHaveBeenCalledTimes(0);

    // 実行ボタン側に残った場合でも repeat Enter は抑止される
    const repeatOnExec = execBtn.triggerKeyDown({ key: 'Enter', repeat: true });
    expect(repeatOnExec.defaultPrevented).toBe(true);
    expect(props.onCancelRun).toHaveBeenCalledTimes(0);

    // 5. 一度離して新しく Enter を押下（repeat: false）するとネイティブ既定クリックで中断される
    const freshEnter = cancelBtn.triggerKeyDown({ key: 'Enter', repeat: false });
    expect(freshEnter.defaultPrevented).toBe(false);
    if (!freshEnter.defaultPrevented) {
      cancelBtn.click();
    }
    expect(props.onCancelRun).toHaveBeenCalledTimes(1);
  });

  it('折りたたみ中でも重ね塗りの進捗(completed/total回)を表示し、完了・中断・エラー後や通常複数マス実行も正しく切り替える', async () => {
    const props = renderBar({
      actionMode: 0,
      paletteOpen: false,
      selectedCount: 1,
      running: false,
    });
    await flushEffects();

    const collapseBtn = container.findButtons().find((b) => b.textContent.includes('▼ 畳む'))!;
    collapseBtn.click();
    await flushEffects();
    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).toContain('toolbar-collapsed');

    // 1. 1マス重ね塗り: selectedCount は 1 のまま progress のみ進行
    renderBar({
      ...props,
      selectedCount: 1,
      running: true,
      progress: {
        total: 99,
        completed: 36,
        succeeded: 36,
        skipped: 0,
        failed: 0,
        currentCell: { x: 2, y: 3 },
        canceling: false,
      },
    });
    await flushEffects();
    expect(aside.className).toContain('toolbar-collapsed');
    expect(container.textContent).toContain('残り 1 マス (36/99回)');
    expect(container.findButtons().find((b) => b.textContent.includes('中断'))).toBeDefined();

    renderBar({
      ...props,
      selectedCount: 1,
      running: true,
      progress: {
        total: 99,
        completed: 37,
        succeeded: 37,
        skipped: 0,
        failed: 0,
        currentCell: { x: 2, y: 3 },
        canceling: false,
      },
    });
    await flushEffects();
    expect(aside.className).toContain('toolbar-collapsed');
    expect(container.textContent).toContain('残り 1 マス (37/99回)');

    // 2. 完了・中断・エラー後 (running: false) は progress が残っていても通常表示に戻る
    renderBar({
      ...props,
      selectedCount: 1,
      running: false,
      progress: {
        total: 99,
        completed: 37,
        succeeded: 37,
        skipped: 0,
        failed: 0,
        currentCell: { x: 2, y: 3 },
        canceling: false,
      },
    });
    await flushEffects();
    expect(aside.className).toContain('toolbar-collapsed');
    expect(container.textContent).toContain('選択 1 / 100 マス');
    expect(container.textContent).not.toContain('(37/99回)');

    // 3. 通常の複数マス実行
    renderBar({
      ...props,
      selectedCount: 3,
      running: true,
      progress: {
        total: 5,
        completed: 2,
        succeeded: 2,
        skipped: 0,
        failed: 0,
        currentCell: { x: 4, y: 5 },
        canceling: false,
      },
    });
    await flushEffects();
    expect(aside.className).toContain('toolbar-collapsed');
    expect(container.textContent).toContain('残り 3 マス (2/5回)');
  });
});

it('一括開戦は確認を開いた時の相手集合だけを承認する', () => {
  const targets = [{ factionId: 2 }, { factionId: 4 }];
  const ids = batchWarTargetIds(targets);
  expect(sameBatchWarTargets(ids, targets.reverse())).toBe(true);
  targets[0].factionId = 3;
  expect(sameBatchWarTargets(ids, targets)).toBe(false);
  expect(sameBatchWarTargets(ids, [{ factionId: 2 }])).toBe(false);
  expect(sameBatchWarTargets(ids, [...targets, { factionId: 4 }])).toBe(false);
  expect(sameBatchWarTargets(ids, [])).toBe(false);
});
