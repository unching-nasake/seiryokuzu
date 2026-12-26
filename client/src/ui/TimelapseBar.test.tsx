import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TimelapseFrameMeta } from '../shared/protocol';
import { FakeDocument, FakeEventTarget, FakeHTMLElement } from './testFakeDom';
import { TimelapseBar, type TimelapseBarProps } from './TimelapseBar';

let mockIsMobile = false;
let mockIsTouchUi = false;

vi.mock('./useCompactViewport', () => ({
  useCompactViewport: () => ({ isMobile: mockIsMobile, isTouchUi: mockIsTouchUi }),
}));

const SAMPLE_FRAMES: TimelapseFrameMeta[] = [
  { id: 1, tick_number: 10, board_width: 100, board_height: 100, created_at: '2026-01-01T00:00:00Z' },
  { id: 2, tick_number: 20, board_width: 100, board_height: 100, created_at: '2026-01-01T01:00:00Z' },
];

function makeProps(overrides: Partial<TimelapseBarProps> = {}): TimelapseBarProps {
  return {
    timelapseFrames: SAMPLE_FRAMES,
    timelapseIndex: 0,
    timelapsePlaying: false,
    timelapseSpeed: 1,
    timelapseLoading: false,
    onClose: vi.fn(),
    onSeekIndex: vi.fn(),
    onPrev: vi.fn(),
    onTogglePlay: vi.fn(),
    onNext: vi.fn(),
    onSelectSpeed: vi.fn(),
    onDownload: vi.fn(),
    onCancelDownload: vi.fn(),
    onToggleShowLeaderboard: vi.fn(),
    onToggleShortcuts: vi.fn(),
    ...overrides,
  };
}

describe('TimelapseBar 折りたたみ操作', () => {
  let doc: FakeDocument;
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
    mockIsMobile = false;
    mockIsTouchUi = false;
    doc = new FakeDocument();
    container = doc.createElement('div');
    doc.body.appendChild(container);
    rafQueue = [];
    prevRaf = options.requestAnimationFrame;
    options.requestAnimationFrame = (cb) => {
      rafQueue.push(cb);
    };
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', new FakeEventTarget());
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    options.requestAnimationFrame = prevRaf;
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('1000目盛りは100回のコマ送りで再生成せず、総数と目盛りの変更で更新する', () => {
    const markers = Array.from({ length: 1000 }, (_, index) => ({ index, kind: 'war' as const }));
    const builds = vi.spyOn(markers, 'map');
    const frames = Array.from({ length: 1000 }, () => SAMPLE_FRAMES[0]);
    const props = makeProps({ eventMarkers: markers, timelapseFrames: frames });
    const root = container as unknown as Element;
    for (let i = 0; i <= 100; i++) {
      render(<TimelapseBar {...props} timelapseIndex={i} timelapseLoading={!!(i % 2)} />, root);
    }
    expect(builds).toHaveBeenCalledTimes(1);
    render(<TimelapseBar {...props} timelapseFrames={[...frames, frames[0]]} />, root);
    expect(builds).toHaveBeenCalledTimes(2);
    render(<TimelapseBar {...props} eventMarkers={[{ index: 10, kind: 'other' }]} />, root);
    expect(container.findAll((el) => el.className.includes('kind-other'))).toHaveLength(1);
  });

  const findButtonByText = (text: string): FakeHTMLElement | undefined =>
    container.findAll((el) => el.tagName === 'BUTTON' && el.textContent.includes(text))[0];

  it('保存失敗をトーストに依存せず操作バーに表示し解除できる', () => {
    const root = container as unknown as Element;
    const props = makeProps();
    render(<TimelapseBar {...props} downloadError="容量上限" />, root);
    expect(container.textContent).toContain('容量上限');
    render(<TimelapseBar {...props} downloadError={null} />, root);
    expect(container.textContent).not.toContain('容量上限');
  });

  it('先頭の読み込みに失敗した場合は架空のTickや撮影日時を表示しない', () => {
    const props = makeProps({
      standaloneMode: true, hasDisplayedFrame: false, timelapseLoadFailed: true, onRetryFrame: vi.fn(),
    });
    render(<TimelapseBar {...props} />, container as unknown as Element);
    expect(container.textContent).toContain('未表示');
    expect(container.textContent).toContain('(0 / 2)');
    expect(container.textContent).not.toContain('Tick #10');
    expect(container.textContent).not.toContain(' · ');
    findButtonByText('再読込')?.click();
    expect(props.onRetryFrame).toHaveBeenCalledOnce();
  });

  it('表示番号が同じでも今期と過去分を内部IDで区別し、期間を日本時間で表示する', () => {
    const season = {
      season_number: 1, start_unix: Date.parse('2026-12-31T15:00:00Z') / 1000,
      end_unix: Date.parse('2027-03-30T15:00:00Z') / 1000,
      max_layers: 10, assimilation_required_ticks: 10,
    };
    const props = makeProps({
      seasons: [{ ...season, season_id: 8 }, { ...season, season_id: 7 }],
      selectedSeasonId: 7, switching: true,
    });
    render(<TimelapseBar {...props} />, container as unknown as Element);
    const choices = container.findAll((el) => el.tagName === 'OPTION');
    expect(choices.map((el) => el.textContent)).toEqual([
      'シーズン #1（現在）', 'シーズン #1（2027/01〜2027/03）',
    ]);
    expect(choices.map((el) => Number(el.value))).toEqual([8, 7]);
    expect(findButtonByText('HTML保存')?.disabled).toBe(true);
  });

  it('PC幅では初期展開され、「▼ 畳む」でシークバーや速度ボタンが隠れてコンパクト表示になる', async () => {
    const props = makeProps();
    render(<TimelapseBar {...props} />, container as unknown as Element);
    await flushEffects();

    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).not.toContain('toolbar-collapsed');
    expect(container.findAll((el) => el.tagName === 'INPUT' && el.type === 'range').length).toBe(1);
    expect(findButtonByText('2x')).toBeDefined();

    const collapseBtn = findButtonByText('▼ 畳む');
    expect(collapseBtn).toBeDefined();
    collapseBtn!.click();
    await flushEffects();

    expect(aside.className).toContain('toolbar-collapsed');
    expect(container.findAll((el) => el.tagName === 'INPUT' && el.type === 'range').length).toBe(0);
    expect(findButtonByText('2x')).toBeUndefined();
    expect(findButtonByText('▶ 再生')).toBeDefined();
    expect(findButtonByText('戻る')).toBeDefined();
    expect(findButtonByText('▲ 操作')).toBeDefined();

    // 折りたたみ中も再生・戻るボタンが動作する
    findButtonByText('▶ 再生')!.click();
    expect(props.onTogglePlay).toHaveBeenCalledTimes(1);
    findButtonByText('戻る')!.click();
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });

  it('折りたたむ際に開いていたショートカット一覧を閉じ、shortcutsOpen=true で自動展開する', async () => {
    const onToggleShortcuts = vi.fn();
    const baseProps = makeProps({ shortcutsOpen: true, onToggleShortcuts });
    render(<TimelapseBar {...baseProps} />, container as unknown as Element);
    await flushEffects();

    findButtonByText('▼ 畳む')!.click();
    expect(onToggleShortcuts).toHaveBeenCalledWith(false);

    // 親が shortcutsOpen=false に更新した状態を再現
    render(<TimelapseBar {...baseProps} shortcutsOpen={false} />, container as unknown as Element);
    await flushEffects();
    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).toContain('toolbar-collapsed');

    // キーボードショートカット(?)等で shortcutsOpen=true になると自動展開される
    render(<TimelapseBar {...baseProps} shortcutsOpen={true} />, container as unknown as Element);
    await flushEffects();
    expect(aside.className).not.toContain('toolbar-collapsed');
    expect(container.findAll((el) => el.tagName === 'INPUT' && el.type === 'range').length).toBe(1);
  });

  it('モバイル幅では初期折りたたみとなり、ダウンロード中は中断ボタンが表示される', () => {
    mockIsMobile = true;
    const onCancelDownload = vi.fn();
    render(
      <TimelapseBar
        {...makeProps({
          downloading: true,
          downloadProgress: 42,
          onCancelDownload,
        })}
      />,
      container as unknown as Element
    );

    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).toContain('toolbar-collapsed');
    const cancelBtn = findButtonByText('保存中 42% (中断)');
    expect(cancelBtn).toBeDefined();
    cancelBtn!.click();
    expect(onCancelDownload).toHaveBeenCalledTimes(1);
  });

  it('画面幅縮小で自動折りたたみされた際に設定メニューとショートカット一覧を閉じる', async () => {
    const onToggleShortcuts = vi.fn();
    const baseProps = makeProps({
      standaloneMode: true,
      shortcutsOpen: false,
      onToggleShortcuts,
    });
    render(<TimelapseBar {...baseProps} />, container as unknown as Element);
    await flushEffects();

    // スタンドアロン設定メニューを開く
    findButtonByText('設定')!.click();
    await flushEffects();
    expect(
      container.findAll((el) => el.className.includes('timelapse-settings-menu')).length
    ).toBe(1);

    // モバイル幅へ縮小すると自動折りたたみされ、再展開しても設定メニューは閉じたまま
    mockIsMobile = true;
    mockIsTouchUi = true;
    render(<TimelapseBar {...baseProps} />, container as unknown as Element);
    await flushEffects();

    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).toContain('toolbar-collapsed');
    findButtonByText('▲ 操作')!.click();
    await flushEffects();
    expect(
      container.findAll((el) => el.className.includes('timelapse-settings-menu')).length
    ).toBe(0);

    // PC幅へ戻してショートカット一覧を開いた状態でモバイル幅へ縮小すると閉じられる
    mockIsMobile = false;
    mockIsTouchUi = false;
    render(<TimelapseBar {...baseProps} shortcutsOpen={true} />, container as unknown as Element);
    await flushEffects();
    mockIsMobile = true;
    mockIsTouchUi = true;
    render(<TimelapseBar {...baseProps} shortcutsOpen={true} />, container as unknown as Element);
    await flushEffects();

    expect(aside.className).toContain('toolbar-collapsed');
    expect(onToggleShortcuts).toHaveBeenCalledWith(false);
  });

  it('スタンドアロン設定メニューから重ね塗り層数モード(2)を選択できる', async () => {
    const onSelectOverlayMode = vi.fn();
    render(
      <TimelapseBar
        {...makeProps({
          standaloneMode: true,
          overlayMode: 0,
          onSelectOverlayMode,
        })}
      />,
      container as unknown as Element
    );
    await flushEffects();

    findButtonByText('設定')!.click();
    await flushEffects();

    const layerModeBtn = findButtonByText('重ね塗り層数');
    expect(layerModeBtn).toBeDefined();
    layerModeBtn!.click();
    expect(onSelectOverlayMode).toHaveBeenCalledWith(2);
  });

  it('タッチUI(スマホ)ではショートカットボタン・ポップオーバーおよびスタンドアロン設定のキー表記を非表示にする', async () => {
    mockIsMobile = true;
    mockIsTouchUi = true;
    const onToggleShortcuts = vi.fn();
    render(
      <TimelapseBar
        {...makeProps({
          standaloneMode: true,
          shortcutsOpen: true,
          onToggleShortcuts,
        })}
      />,
      container as unknown as Element
    );
    await flushEffects();

    // タッチUIでは shortcutsOpen=true でも自動展開されず、ショートカットを閉じる
    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).toContain('toolbar-collapsed');
    expect(onToggleShortcuts).toHaveBeenCalledWith(false);

    // バーを手動展開してもショートカットボタンとポップオーバーは表示されない
    findButtonByText('▲ 操作')!.click();
    await flushEffects();
    expect(
      container.findAll((el) => el.className.includes('timelapse-shortcuts-btn')).length
    ).toBe(0);
    expect(
      container.findAll((el) => el.className.includes('timelapse-shortcuts-popover')).length
    ).toBe(0);

    // スタンドアロン設定メニュー内に (N) / (L) が含まれない
    findButtonByText('設定')!.click();
    await flushEffects();
    const menu = container.findAll((el) => el.className.includes('timelapse-settings-menu'))[0];
    expect(menu).toBeDefined();
    expect(menu.textContent).toContain('勢力名をマップに表示');
    expect(menu.textContent).toContain('リーダーボードを表示');
    expect(menu.textContent).not.toContain('(N)');
    expect(menu.textContent).not.toContain('(L)');
  });

  it('PC環境ではショートカットボタンおよびスタンドアロン設定のキー表記が表示される', async () => {
    mockIsMobile = false;
    mockIsTouchUi = false;
    render(
      <TimelapseBar
        {...makeProps({
          standaloneMode: true,
        })}
      />,
      container as unknown as Element
    );
    await flushEffects();

    expect(
      container.findAll((el) => el.className.includes('timelapse-shortcuts-btn')).length
    ).toBe(1);

    findButtonByText('設定')!.click();
    await flushEffects();
    const menu = container.findAll((el) => el.className.includes('timelapse-settings-menu'))[0];
    expect(menu).toBeDefined();
    expect(menu.textContent).toContain('(N)');
    expect(menu.textContent).toContain('(L)');
  });

  it('横向きスマホ・タブレット(isMobile=false, isTouchUi=true)でもショートカットを非表示・自動クローズし、設定メニューを閉じない', async () => {
    mockIsMobile = false;
    mockIsTouchUi = true;
    const onToggleShortcuts = vi.fn();
    const baseProps = makeProps({
      standaloneMode: true,
      shortcutsOpen: false,
      onToggleShortcuts,
    });
    render(<TimelapseBar {...baseProps} />, container as unknown as Element);
    await flushEffects();

    // 広幅なので初期展開されているが、ショートカットボタンは非表示
    const aside = container.findAll((el) => el.tagName === 'ASIDE')[0];
    expect(aside.className).not.toContain('toolbar-collapsed');
    expect(
      container.findAll((el) => el.className.includes('timelapse-shortcuts-btn')).length
    ).toBe(0);

    // 設定メニューを開いた状態で shortcutsOpen=true になっても、設定メニューは開いたままショートカットだけ閉じる
    findButtonByText('設定')!.click();
    await flushEffects();
    render(<TimelapseBar {...baseProps} shortcutsOpen={true} />, container as unknown as Element);
    await flushEffects();

    expect(onToggleShortcuts).toHaveBeenCalledTimes(1);
    expect(onToggleShortcuts).toHaveBeenCalledWith(false);
    const menu = container.findAll((el) => el.className.includes('timelapse-settings-menu'))[0];
    expect(menu).toBeDefined();
    expect(menu.textContent).not.toContain('(N)');
    expect(menu.textContent).not.toContain('(L)');
  });

  it('単一フレームで読込失敗したときも再読込ボタンから再試行できる', () => {
    const onRetryFrame = vi.fn();
    render(
      <TimelapseBar
        {...makeProps({
          timelapseFrames: [SAMPLE_FRAMES[0]],
          timelapseIndex: 0,
          timelapseLoading: false,
          timelapseLoadFailed: true,
          onRetryFrame,
        })}
      />,
      container as unknown as Element
    );

    const retryBtn = findButtonByText('再読込');
    expect(retryBtn).toBeDefined();
    retryBtn!.click();
    expect(onRetryFrame).toHaveBeenCalledTimes(1);
  });

  it('外交データあり時に交戦線トグル（デフォルトOFF）とシークバーのイベントマーカーを表示する', () => {
    const onToggleShowWarLines = vi.fn();
    render(
      <TimelapseBar
        {...makeProps({
          hasDiplomacyData: true,
          onToggleShowWarLines,
          eventMarkers: [{ index: 1, kind: 'war' }],
        })}
      />,
      container as unknown as Element
    );

    const warLineBtn = findButtonByText('交戦線');
    expect(warLineBtn).toBeDefined();
    expect(warLineBtn!.getAttribute('aria-pressed')).toBe('false');
    warLineBtn!.click();
    expect(onToggleShowWarLines).toHaveBeenCalledWith(true);

    const markers = container.findAll((el) => el.className.includes('kind-war'));
    expect(markers.length).toBe(1);
  });

  it('連続再生中は短い読込を表示せず、250ms以上待つ場合だけ知らせる', async () => {
    vi.useFakeTimers();
    const props = makeProps({ timelapsePlaying: true, timelapseLoading: true });
    const show = (loading: boolean) =>
      render(<TimelapseBar {...props} timelapseLoading={loading} />, container as unknown as Element);
    const slot = () => container.findAll(el => el.className.includes('timelapse-loading-slot'))[0].textContent;
    try {
      show(true);
      await vi.advanceTimersByTimeAsync(120);
      expect(slot()).toBe('');
      show(false);
      show(true);
      await vi.advanceTimersByTimeAsync(249);
      expect(slot()).toBe('');
      await vi.advanceTimersByTimeAsync(1);
      expect(slot()).toContain('読み込み中');
      show(false);
      expect(slot()).toBe('');
    } finally { vi.useRealTimers(); }
  });

  it('読み込み中表示の切り替え中も固定幅スロットを維持してレイアウトを安定させる', () => {
    const props = makeProps({ timelapseLoading: false });
    render(<TimelapseBar {...props} />, container as unknown as Element);

    const idleSlot = container.findAll((el) => el.className.includes('timelapse-loading-slot'));
    expect(idleSlot.length).toBe(1);
    expect(idleSlot[0].textContent).toBe('');

    render(<TimelapseBar {...props} timelapseLoading={true} />, container as unknown as Element);
    const loadingSlot = container.findAll((el) => el.className.includes('timelapse-loading-slot'));
    expect(loadingSlot.length).toBe(1);
    expect(loadingSlot[0].textContent).toContain('読み込み中...');

    render(
      <TimelapseBar {...props} timelapseLoading={false} timelapseLoadFailed={true} onRetryFrame={vi.fn()} />,
      container as unknown as Element
    );
    const retrySlot = container.findAll((el) => el.className.includes('timelapse-loading-slot'));
    expect(retrySlot.length).toBe(1);
    expect(retrySlot[0].textContent).toContain('再読込');
  });

  it('外交データなし（旧録画）では交戦線トグルを表示しない', () => {
    render(
      <TimelapseBar
        {...makeProps({
          hasDiplomacyData: false,
          onToggleShowWarLines: vi.fn(),
        })}
      />,
      container as unknown as Element
    );
    expect(findButtonByText('交戦線')).toBeUndefined();
  });

  it('openError があるときはインラインでエラー表示し再試行・閉じるを実行できる', () => {
    const onRetryOpen = vi.fn();
    const onDismissOpenError = vi.fn();
    render(
      <TimelapseBar
        {...makeProps({
          openError: { message: '切替失敗', seasonId: 2 },
          onRetryOpen,
          onDismissOpenError,
        })}
      />,
      container as unknown as Element
    );
    const alerts = container.findAll((el) => el.getAttribute('role') === 'alert');
    expect(alerts).toHaveLength(1);
    expect(alerts[0].textContent).toContain('切替失敗');

    findButtonByText('再試行')!.click();
    expect(onRetryOpen).toHaveBeenCalledWith(2);

    findButtonByText('閉じる')!.click();
    expect(onDismissOpenError).toHaveBeenCalledOnce();
  });
});
