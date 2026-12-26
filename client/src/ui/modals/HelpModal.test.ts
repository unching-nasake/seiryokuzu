import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import type { SeasonStatus } from '../../shared/protocol';
import { DEFAULT_GAME_RULES } from '../admin/adminConfig';
import { FakeDocument, FakeEventTarget, FakeHTMLElement, FakeNode } from '../testFakeDom';
import { ACTION_HELP, computeCoreDistanceExample, formatHelpTickInterval, HelpModal, HELP_TABS } from './HelpModal';

describe('HelpModal helpers', () => {
  describe('HELP_TABS', () => {
    it('用語集タブを含み、重複しないIDが定義されている', () => {
      const ids = HELP_TABS.map((t) => t.id);
      expect(new Set(ids).size).toBe(ids.length);
      expect(HELP_TABS).toContainEqual({ id: 'glossary', label: '用語集' });
    });
  });
  describe('formatHelpTickInterval', () => {
    it('60分のときは1時間表記を返す', () => {
      expect(formatHelpTickInterval(60)).toEqual({
        everyLabel: '1時間ごと',
        perTickLabel: '1時間/Tick',
      });
    });

    it('60分以外の正の値は分表記を返す', () => {
      expect(formatHelpTickInterval(30)).toEqual({
        everyLabel: '30分ごと',
        perTickLabel: '30分/Tick',
      });
      expect(formatHelpTickInterval(15)).toEqual({
        everyLabel: '15分ごと',
        perTickLabel: '15分/Tick',
      });
    });

    it('0以下は1分表記へクランプする', () => {
      expect(formatHelpTickInterval(0)).toEqual({
        everyLabel: '1分ごと',
        perTickLabel: '1分/Tick',
      });
      expect(formatHelpTickInterval(-10)).toEqual({
        everyLabel: '1分ごと',
        perTickLabel: '1分/Tick',
      });
    });
  });

  describe('computeCoreDistanceExample', () => {
    it('標準設定では閾値+1マスで増加する距離とコストを返す', () => {
      expect(computeCoreDistanceExample(1, 15, 10, 1)).toEqual({
        dist: 16,
        cost: 2,
      });
    });

    it('適用開始閾値10・ステップ5・コスト増加数1では距離11で2APを返す', () => {
      expect(computeCoreDistanceExample(1, 10, 5, 1)).toEqual({
        dist: 11,
        cost: 2,
      });
    });

    it('基本コスト3・コスト増加数2では閾値+1マスで+2APされたコストを返す', () => {
      expect(computeCoreDistanceExample(3, 15, 10, 2)).toEqual({
        dist: 16,
        cost: 5,
      });
    });

    it('コスト増加数0（無効）では基本コストのまま返す', () => {
      expect(computeCoreDistanceExample(1, 15, 10, 0)).toEqual({
        dist: 25,
        cost: 1,
      });
    });
  });
});

class HelpFakeElement extends FakeHTMLElement {
  querySelectorAll(selector: string): FakeHTMLElement[] {
    if (selector === 'h3') {
      return this.findAll((el) => el.tagName === 'H3');
    }
    return [];
  }

  querySelector(selector: string): FakeHTMLElement | null {
    return this.findAll(el => '#' + el.getAttribute('id') === selector)[0] ?? null;
  }

  contains(target: unknown): boolean {
    let cur: FakeNode | null = target instanceof FakeNode ? target : null;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }

  focus(): void {
    // テスト環境ではフォーカス移動を no-op とする
  }

  scrollIntoView(): void {
    // テスト環境ではスクロールを no-op とする
  }
}

class HelpFakeDocument extends FakeDocument {
  activeElement: FakeHTMLElement | null = null;

  constructor() {
    super();
    this.body = new HelpFakeElement(this, 'body');
  }

  override createElement(tagName: string): FakeHTMLElement {
    return new HelpFakeElement(this, tagName);
  }

  override createElementNS(_ns: string, tagName: string): FakeHTMLElement {
    return new HelpFakeElement(this, tagName);
  }
}

class NoopMutationObserver {
  observe(): void {}
  disconnect(): void {}
}

describe('HelpModal GitHubリンク', () => {
  const EXPECTED_URL = 'https://github.com/unching-nasake/seiryokuzu';

  it('ゲストの設定取得待ち・失敗・成功とシーズン切替を同じヘルプに反映する', async () => {
    const doc = new HelpFakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', Object.assign(new FakeEventTarget(), { innerWidth: 360 }));
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
    vi.stubGlobal('MutationObserver', NoopMutationObserver);
    const root = doc.body as unknown as Element;
    const season = {
      season_id: 1, phase: 'active', board_width: 250, board_height: 250,
      map_params: { land_ratio_pct: 40, continent_ratio_pct: 80 },
    } as SeasonStatus;
    const response = { ...season, board_width: 345, map_params: { ...season.map_params, land_ratio_pct: 63 },
      game_rules: { ...DEFAULT_GAME_RULES, point_settlement_interval_ticks: 19 } };
    function show(value: SeasonStatus, confirmedSettings: SeasonStatus | null) {
      act(() => render(h(HelpModal, { season: value, confirmedSettings, onClose: vi.fn() }), root));
    }
    const text = () => doc.body.textContent.replace(/\s/g, '');
    try {
      let resolve!: (value: SeasonStatus) => void;
      const pending = new Promise<SeasonStatus>(done => { resolve = done; });
      show(season, null);
      expect(text()).toContain('設定は未確認');
      expect(text()).not.toContain('横250');
      expect(text()).toContain('最初の1マス');
      const dialog = doc.body.findAll(el => el.getAttribute('role') === 'dialog')[0];
      resolve(response);
      show(await pending, response);
      expect(doc.body.findAll(el => el.getAttribute('role') === 'dialog')[0]).toBe(dialog);
      expect(text()).toContain('開幕24時間前に前季終了・凍結');
      expect(text()).toContain('12時間前に準備開始');
      expect(text()).toContain('横345');
      expect(text()).toContain('全体の63%');
      for (const [count, pct] of [[null, 5], [2, 7], [0, 5]] as const) {
        show({ ...response, map_params: { ...response.map_params,
          max_lake_count: count, max_lake_area_pct: pct } }, response);
        if (count === 0) {
          expect(text()).toContain('湖は生成なし');
          expect(text()).not.toContain('湖1つの最大面積');
        } else {
          expect(text()).toContain(count === null ? '湖は個数制限なし' : '湖は最大2個');
          expect(text()).toContain(`埋め戻したときの陸塊面積の${pct}%`);
          expect(text()).toContain(`1,000マスなら最大${pct * 10}マス`);
        }
      }
      expect(text()).toContain('未提供の設定値は標準例');
      const schedule = { ...response, season_start_unix: 4102444800, season_end_unix: 4102531200 };
      show(schedule, response);
      expect(text()).toContain('現在の状態は開催中');
      expect(text()).toContain('日程上の開幕');
      expect(text()).toContain('終了予定');
      expect(text()).toContain('手動での開催・凍結固定');
      for (const phase of ['frozen', 'preparation'] as const) {
        show({ ...schedule, phase, next_season_start_unix: 4102617600 }, response);
        expect(text()).toContain(phase === 'frozen' ? '現在の状態は凍結中' : '現在の状態は準備中');
        expect(text()).toContain('次の開幕予定');
        expect(text()).not.toContain('終了予定');
      }
      show({ ...schedule, phase: 'frozen', tick_number: 3, max_ticks: 3 }, response);
      expect(text()).toContain('Tick上限による早期凍結');
      expect(text()).not.toContain('次の開幕予定');
      show(response, response);
      act(() => doc.body.findAll(el => el.textContent === 'AP・コスト')[0].click());
      expect(text()).toContain('19Tickごと');
      show({ ...response, season_id: 2 }, response);
      expect(text()).not.toContain('19Tickごと');
      expect(text()).toContain('設定は未確認');
      const failed = await Promise.reject(new Error('取得失敗')).catch(() => null);
      show(season, failed);
      expect(text()).toContain('AP設定の標準例');
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });

  it('開いたまま設定が変わっても、日程・費用・図・無効時の案内が追従する', () => {
    const doc = new HelpFakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', Object.assign(new FakeEventTarget(), { innerWidth: 1024 }));
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
    vi.stubGlobal('MutationObserver', NoopMutationObserver);
    const root = doc.body as unknown as Element;
    const rules = {
      ...DEFAULT_GAME_RULES, season_origin_month: 202602, season_start_day: 24, season_start_hour: 13,
      season_start_minute: 47, timelapse_retention: 8, max_development: 3, dev1_core_point_income: 12,
      point_settlement_interval_ticks: 17, point_ap_distribution_cost: 5432, point_ap_distribution_ticks: 36,
      point_ap_grant_cooldown_ticks: 0, ceasefire_proposal_ticks: 9, ceasefire_grace_ticks: 4,
      ceasefire_duration_ticks: 16, protectorate_point_tribute_pct: 23, old_core_ttl_ticks: 7,
      assimilation_required_ticks: 12, recolor_penalty_threshold: 88, recolor_penalty_window_minutes: 3,
    };
    function show(game_rules = rules) {
      const season = { season_id: 1, phase: 'active', game_rules, point_unit: '金', cost_config: { dev_ap_base_cost: 37 } } as SeasonStatus;
      act(() => render(h(HelpModal, { season, confirmedSettings: season, onClose: vi.fn() }), root));
    }
    function select(id: string) {
      const label = HELP_TABS.find(tab => tab.id === id)!.label;
      act(() => doc.body.findAll(el => el.getAttribute('role') === 'tab' && el.textContent === label)[0].click());
    }
    const text = () => doc.body.textContent.replace(/\s/g, '');
    try {
      show();
      expect(text()).toContain('24日13時47分');
      expect(text()).toContain('過去8シーズン');
      select('controls');
      expect(text()).toContain('3分間に色変更が88回');
      for (const [burst, limit] of [[1, 1], [2, 2], [7, 2]]) {
        show({ ...rules, recolor_burst: burst, recolor_global_max_per_sec: 13 });
        expect(text()).toContain(`5分間は毎秒1回分、最大${limit}回分`);
        expect(text()).toContain('毎秒13回分ずつ補充され、最大13回分まで貯まります');
      }
      show({ ...rules, recolor_penalty_threshold: 0, recolor_global_max_per_sec: 0 });
      expect(text()).not.toContain('5分間は毎秒');
      expect(text()).toContain('合算した上限はありません');
      show();
      select('ap');
      for (const value of ['17Tickごと', '5432金', '36Tick分', '待機期間はありません', '74AP', '60金']) {
        expect(text()).toContain(value);
      }
      select('diplomacy');
      show({ ...rules, faction_protection_ticks: 20, ceasefire_duration_ticks: 20 });
      expect(text()).toContain('20Tick保護');
      expect(text()).toContain('再宣戦可能33Tick');
      show({ ...rules, faction_protection_ticks: 0, ceasefire_duration_ticks: 0 });
      expect(text()).toContain('新規設立時の保護はありません');
      expect(text()).toContain('新規の停戦には不可侵期間が付きません');
      expect(text()).toContain('設定が0になっても元の期限まで続きます');
      show({ ...rules, ceasefire_expiry_cooldown_ticks: 7, faction_protection_ticks: 0, ceasefire_duration_ticks: 0 });
      expect(text()).toContain('失効から7Tick後に再提案できます');
      expect(text()).toContain('残り5Tick');
      expect(text()).toContain('保護が残っていれば即座に解除');
      select('controls');
      expect(text()).toContain('保護中・停戦中');
      select('diplomacy');
      show();
      expect(text()).toContain('発効13Tick');
      expect(text()).toContain('再宣戦可能29Tick');
      expect(text()).toContain('黒字の23%');
      const disabled = { ...rules, max_layers: 1, max_development: 1, old_core_ttl_ticks: 0,
        encirclement_capture_ticks: 0, supply_cut_abandon_ticks: 0, protectorate_point_tribute_pct: 0,
        ceasefire_grace_ticks: 0, ceasefire_duration_ticks: 0, faction_protection_ticks: 0 };
      show(disabled);
      expect(text()).toContain('期限と同時に発効');
      expect(text()).toContain('不可侵期間なし');
      expect(text()).not.toContain('黒字の23%');
      select('territory');
      expect(text()).toContain('自動陥落なし');
      expect(text()).toContain('自動消滅なし');
      expect(text()).not.toContain('履歴消滅');
      show();
      expect(text()).toContain('同化開始8Tick');
      expect(text()).toContain('新しい中核19Tick');
      show(disabled);
      select('ap');
      expect(text()).toContain('今季は開発が無効');
      expect(text()).not.toContain('次の開発');
      select('glossary');
      expect(text()).toContain('重ね塗りできません');
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });

  it('各操作の解説見出しへ移動し、通常の再表示では先頭に戻る', () => {
    const doc = new HelpFakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', Object.assign(new FakeEventTarget(), { innerWidth: 1024 }));
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
    vi.stubGlobal('MutationObserver', NoopMutationObserver);
    const root = doc.body as unknown as Element;
    const scroll = vi.spyOn(HelpFakeElement.prototype, 'scrollIntoView');
    const props = { season: { phase: 'active' } as SeasonStatus, onClose: vi.fn() };
    try {
      for (const initialTopic of Object.keys(ACTION_HELP) as (keyof typeof ACTION_HELP)[]) {
        const [, id] = ACTION_HELP[initialTopic];
        act(() => render(h(HelpModal, { ...props, initialTopic }), root));
        const target = doc.body.findAll(el => el.getAttribute('data-jump') === 'true');
        expect(target).toHaveLength(1);
        expect(target[0].getAttribute('id')).toBe(id);
        expect(scroll.mock.contexts.at(-1)).toBe(target[0]);
        act(() => render(null, root));
      }
      act(() => render(h(HelpModal, props), root));
      expect(doc.body.findAll(el => el.getAttribute('aria-selected') === 'true')[0].textContent).toBe('基本の流れ');
      expect(doc.body.findAll(el => el.getAttribute('data-jump') === 'true')).toHaveLength(0);
    } finally {
      render(null, root);
      scroll.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it('フッターに正しいGitHubリンクが1件だけあり、タブ切替後も維持される', () => {
    const doc = new HelpFakeDocument();
    const win = Object.assign(new FakeEventTarget(), {
      innerWidth: 1024,
      getComputedStyle: () => ({ display: 'block', visibility: 'visible' }),
    });
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', win);
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
    vi.stubGlobal('MutationObserver', NoopMutationObserver);

    const root = doc.body as unknown as Element;
    const season = {
      season_id: 1,
      season_number: 1,
      phase: 'active',
      tick_number: 1,
      max_ticks: 100,
      next_tick_unix: 0,
      online_count: 1,
      dev_mode: false,
      board_width: 100,
      board_height: 100,
    } as SeasonStatus;

    const assertFooterGithubLink = () => {
      const footers = doc.body.findAll((el) => el.tagName === 'FOOTER');
      expect(footers).toHaveLength(1);
      const footer = footers[0];
      expect(footer.className).toContain('guide-footer');

      const allGithubLinks = doc.body.findAll(
        (el) => el.tagName === 'A' && (el.getAttribute('href') ?? '').includes('github.com')
      );
      expect(allGithubLinks).toHaveLength(1);

      const footerGithubLinks = footer.findAll(
        (el) => el.tagName === 'A' && (el.getAttribute('href') ?? '').includes('github.com')
      );
      expect(footerGithubLinks).toHaveLength(1);

      const link = footerGithubLinks[0];
      expect(link.getAttribute('href')).toBe(EXPECTED_URL);
      expect(link.getAttribute('target')).toBe('_blank');
      expect(link.getAttribute('rel')).toBe('noopener noreferrer');
      expect(link.textContent.trim()).toBe('');
      expect(link.findAll((el) => el.tagName.toLowerCase() === 'svg')).toHaveLength(1);
      expect(link.getAttribute('aria-label')).toContain('GitHub');
      expect(link.getAttribute('aria-label')).toContain('新しいタブ');
      expect(link.getAttribute('title')).toContain('GitHub');
      expect(link.getAttribute('title')).toContain('新しいタブ');
    };

    try {
      act(() => {
        render(h(HelpModal, { season, onClose: vi.fn() }), root);
      });

      assertFooterGithubLink();

      for (const item of HELP_TABS) {
        const tabBtn = doc.body.findAll(
          (el) => el.tagName === 'BUTTON' && el.getAttribute('role') === 'tab' && el.textContent === item.label
        )[0];
        expect(tabBtn).toBeDefined();
        act(() => tabBtn.click());
        expect(tabBtn.getAttribute('aria-selected')).toBe('true');
        assertFooterGithubLink();
      }
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });

  it('PC/スマホの操作説明を手動切替なしで動的に切り替える', () => {
    const doc = new HelpFakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
    vi.stubGlobal('MutationObserver', NoopMutationObserver);
    const root = doc.body as unknown as Element;
    const season = { season_id: 1, phase: 'active', game_rules: DEFAULT_GAME_RULES } as SeasonStatus;
    const select = (id: string) => {
      const label = HELP_TABS.find(tab => tab.id === id)!.label;
      act(() => doc.body.findAll(el => el.getAttribute('role') === 'tab' && el.textContent === label)[0].click());
    };
    const text = () => doc.body.textContent.replace(/\s/g, '');
    const subtabs = () => doc.body.findAll(el => el.className.includes('help-subtabs'));

    try {
      const imgSrcs = () => doc.body.findAll(el => el.tagName === 'IMG').map(el => el.getAttribute('src') ?? '');
      // PC環境
      vi.stubGlobal('window', Object.assign(new FakeEventTarget(), { innerWidth: 1024 }));
      act(() => render(h(HelpModal, { season, confirmedSettings: season, onClose: vi.fn() }), root));
      expect(subtabs()).toHaveLength(0);
      expect(text()).toContain('「その他▾」内にあります');
      expect(text()).not.toContain('「☰メニュー」内にあります');
      expect(text()).toContain('標準・勢力色表示');
      expect(text()).not.toContain('標準・勢力カラー表示');
      expect(text()).toContain('左右キーで1コマずつ比較');
      expect(imgSrcs().some(s => s.includes('pc.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('touch'))).toBe(false);

      select('controls');
      expect(subtabs()).toHaveLength(0);
      expect(text()).toContain('PCでの操作');
      expect(text()).toContain('キーボードショートカット(PC)');
      expect(text()).not.toContain('スマホ・タブレットでの操作');
      expect(text()).toContain('一括塗り・一括色変更・一括開発');
      expect(imgSrcs().some(s => s.includes('palette.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('pc.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('touch'))).toBe(false);

      select('ap');
      expect(text()).toContain('中核マスをクリックすると');
      expect(text()).not.toContain('クリック/タップ');
      expect(imgSrcs().some(s => s.includes('develop-bar.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('points-tab.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('touch'))).toBe(false);

      select('territory');
      expect(text()).toContain('Alt+ドラッグ');
      expect(text()).toContain('Space+ドラッグ');
      expect(imgSrcs().some(s => s.includes('abandon-button.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('abandon-editor.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('touch'))).toBe(false);

      select('autopaint');
      expect(text()).toContain('「自動ON/OFF」ボタン');
      expect(text()).toContain('塊をクリックして自領を取り込み');
      expect(imgSrcs().some(s => s.includes('auto.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('touch'))).toBe(false);

      render(null, root);

      // スマホ・タッチ環境
      vi.stubGlobal('window', Object.assign(new FakeEventTarget(), { innerWidth: 360 }));
      act(() => render(h(HelpModal, { season, confirmedSettings: season, onClose: vi.fn() }), root));
      expect(subtabs()).toHaveLength(0);
      expect(text()).toContain('「☰メニュー」内にあります');
      expect(text()).not.toContain('「その他▾」内にあります');
      expect(text()).not.toContain('「確認操作」がONなら');
      expect(text()).not.toContain('左右キーで1コマずつ比較');
      expect(text()).toContain('操作パネルは右上の赤い「×」で畳み');
      expect(imgSrcs().some(s => s.includes('touch.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('pc.jpg'))).toBe(false);

      select('controls');
      expect(subtabs()).toHaveLength(0);
      expect(text()).toContain('スマホ・タブレットでの操作');
      expect(text()).not.toContain('PCでの操作');
      expect(text()).not.toContain('キーボードショートカット(PC)');
      expect(text()).toContain('「塊」は領土をタップして選択・解除');
      expect(imgSrcs().some(s => s.includes('palette-touch.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('touch-map.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('pc.jpg'))).toBe(false);

      select('ap');
      expect(text()).toContain('中核マスをタップすると');
      expect(text()).not.toContain('クリック/タップ');
      expect(imgSrcs().some(s => s.includes('develop-bar-touch.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('points-tab-touch.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('/develop-bar.jpg'))).toBe(false);
      expect(imgSrcs().some(s => s.includes('/points-tab.jpg'))).toBe(false);

      select('territory');
      expect(text()).not.toContain('Alt+ドラッグ');
      expect(text()).not.toContain('Space+ドラッグ');
      expect(imgSrcs().some(s => s.includes('abandon-button-touch.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('abandon-editor-touch.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('/abandon-button.jpg'))).toBe(false);
      expect(imgSrcs().some(s => s.includes('/abandon-editor.jpg'))).toBe(false);

      select('autopaint');
      expect(text()).toContain('塊をタップして自領を取り込み');
      expect(imgSrcs().some(s => s.includes('auto-touch.jpg'))).toBe(true);
      expect(imgSrcs().some(s => s.includes('/auto.jpg'))).toBe(false);
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });
});
