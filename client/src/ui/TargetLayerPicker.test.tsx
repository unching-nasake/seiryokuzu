import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeDocument, FakeHTMLElement } from './testFakeDom';
import {
  buildTargetLayerPresets,
  stepTargetLayer,
  TargetLayerPickerPanel,
  type TargetLayerPickerPanelProps,
} from './TargetLayerPicker';

describe('buildTargetLayerPresets', () => {
  it('maxLayers <= 10 では 1..maxLayers を連番で返す', () => {
    expect(buildTargetLayerPresets(1)).toEqual([1]);
    expect(buildTargetLayerPresets(5)).toEqual([1, 2, 3, 4, 5]);
    expect(buildTargetLayerPresets(10)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
  });

  it('maxLayers > 10 では代表値と上限値を重複なく昇順で返す', () => {
    expect(buildTargetLayerPresets(15)).toEqual([1, 2, 3, 5, 10, 15]);
    expect(buildTargetLayerPresets(20)).toEqual([1, 2, 3, 5, 10, 15, 20]);
    expect(buildTargetLayerPresets(42)).toEqual([1, 2, 3, 5, 10, 15, 20, 25, 30, 42]);
    expect(buildTargetLayerPresets(100)).toEqual([1, 2, 3, 5, 10, 15, 20, 25, 30, 50, 75, 100]);
  });
});

describe('stepTargetLayer', () => {
  it('plus_one モードで 0 からの増減が正しく動作する', () => {
    expect(stepTargetLayer(0, 1, 100, 'plus_one')).toBe(1);
    expect(stepTargetLayer(0, 10, 100, 'plus_one')).toBe(10);
    expect(stepTargetLayer(0, 10, 6, 'plus_one')).toBe(6);
    expect(stepTargetLayer(0, -1, 100, 'plus_one')).toBe(1);
  });

  it('rule_max モードで 0 からの増減がルール上限基準で動作する', () => {
    expect(stepTargetLayer(0, -1, 100, 'rule_max')).toBe(99);
    expect(stepTargetLayer(0, -10, 100, 'rule_max')).toBe(90);
    expect(stepTargetLayer(0, -10, 5, 'rule_max')).toBe(1);
    expect(stepTargetLayer(0, 1, 100, 'rule_max')).toBe(100);
  });

  it('通常値からの増減が 1..maxLayers にクランプされる', () => {
    expect(stepTargetLayer(1, -1, 100, 'plus_one')).toBe(1);
    expect(stepTargetLayer(5, -10, 100, 'plus_one')).toBe(1);
    expect(stepTargetLayer(95, 10, 100, 'plus_one')).toBe(100);
    expect(stepTargetLayer(25, 1, 100, 'plus_one')).toBe(26);
  });
});

describe('TargetLayerPickerPanel UI', () => {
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

  function renderPanel(overrides: Partial<TargetLayerPickerPanelProps> = {}) {
    const props: TargetLayerPickerPanelProps = {
      value: 0,
      maxLayers: 100,
      zeroMode: 'plus_one',
      zeroLabel: '+1層 (通常)',
      title: '目標層を選択',
      onChange: vi.fn(),
      onClose: vi.fn(),
      ...overrides,
    };
    render(<TargetLayerPickerPanel {...props} />, container as unknown as Element);
    return props;
  }

  it('プリセットボタン押下で値を反映しパネルを閉じる', async () => {
    const props = renderPanel({ value: 0, maxLayers: 100 });
    await flushEffects();

    const btn50 = container.findAll(
      (el) => el.tagName === 'BUTTON' && el.textContent === '50層'
    )[0];
    expect(btn50).toBeDefined();
    btn50.click();
    await flushEffects();

    expect(props.onChange).toHaveBeenCalledWith(50);
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });

  it('±10 / ±1 ボタンでパネルを閉じずに値を増減できる', async () => {
    const props = renderPanel({ value: 25, maxLayers: 100 });
    await flushEffects();

    const plus10 = container.findAll(
      (el) => el.tagName === 'BUTTON' && el.getAttribute('aria-label') === '10層増やす'
    )[0];
    expect(plus10).toBeDefined();
    plus10.click();
    await flushEffects();

    expect(props.onChange).toHaveBeenCalledWith(35);
    expect(props.onClose).not.toHaveBeenCalled();
  });

  it('maxLayers < 15 では ±10 ボタンを表示しない', async () => {
    renderPanel({ value: 3, maxLayers: 10 });
    await flushEffects();

    const tenBtns = container.findAll(
      (el) =>
        el.tagName === 'BUTTON' &&
        (el.getAttribute('aria-label') === '10層増やす' ||
          el.getAttribute('aria-label') === '10層減らす')
    );
    expect(tenBtns).toHaveLength(0);
  });

  it('直接入力で有効値は即時反映し、範囲外は blur でクランプされる', async () => {
    const props = renderPanel({ value: 10, maxLayers: 50 });
    await flushEffects();

    const input = container.findAll((el) => el.tagName === 'INPUT')[0];
    expect(input).toBeDefined();

    input.triggerInput('37');
    await flushEffects();
    expect(props.onChange).toHaveBeenCalledWith(37);

    input.triggerInput('999');
    input.triggerBlur();
    await flushEffects();
    expect(props.onChange).toHaveBeenCalledWith(50);
  });

  it('ルール上限超過の値がある場合は補足メッセージを表示する', async () => {
    renderPanel({ value: 80, maxLayers: 50, zeroMode: 'rule_max', zeroLabel: 'ルール上限まで (50層)' });
    await flushEffects();

    expect(container.textContent).toContain('現在の設定は 80層 ですが、ルール上限（50層）が適用されます。');
  });

  it('直接入力欄の Enter で確定・閉鎖し、キーリピートは重複確定しない', async () => {
    const props = renderPanel({ value: 10, maxLayers: 50 });
    await flushEffects();

    const input = container.findAll((el) => el.tagName === 'INPUT')[0];
    expect(input).toBeDefined();
    input.triggerInput('25');

    const repeatEv = input.triggerKeyDown({ key: 'Enter', repeat: true });
    expect(repeatEv.defaultPrevented).toBe(true);
    expect(repeatEv.propagationStopped).toBe(true);
    expect(props.onClose).not.toHaveBeenCalled();

    const firstEv = input.triggerKeyDown({ key: 'Enter', repeat: false });
    expect(firstEv.defaultPrevented).toBe(true);
    expect(firstEv.propagationStopped).toBe(true);
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });
});
