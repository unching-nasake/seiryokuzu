import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import type { SeasonStatus } from '../../shared/protocol';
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
});
