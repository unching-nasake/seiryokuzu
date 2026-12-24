import { DemoGroup } from './help/HelpDemo';
import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { IconGitHub } from '../Icons';
import type { ActionHelpTopic, SeasonStatus } from '../../shared/protocol';
import './help/help.css';
export { computeCoreDistanceExample, formatHelpTickInterval } from './help/helpExamples';
import { BasicsTab } from './help/tabs/BasicsTab';
import { ControlsTab } from './help/tabs/ControlsTab';
import { ApTab } from './help/tabs/ApTab';
import { TerritoryTab } from './help/tabs/TerritoryTab';
import { DiplomacyTab } from './help/tabs/DiplomacyTab';
import { AutoPaintTab } from './help/tabs/AutoPaintTab';
import { GlossaryTab } from './help/tabs/GlossaryTab';

export interface HelpModalProps {
  initialTopic?: ActionHelpTopic;
  season: SeasonStatus;
  onClose: () => void;
}

export type HelpTab = 'basics' | 'controls' | 'ap' | 'territory' | 'diplomacy' | 'autopaint' | 'glossary';

export const HELP_TABS: ReadonlyArray<{ id: HelpTab; label: string }> = [
  { id: 'basics', label: '基本の流れ' },
  { id: 'controls', label: '操作方法' },
  { id: 'ap', label: 'AP・コスト' },
  { id: 'territory', label: '領土・中核' },
  { id: 'diplomacy', label: '勢力・外交' },
  { id: 'autopaint', label: '自動塗り' },
  { id: 'glossary', label: '用語集' },
];

export const ACTION_HELP = {
  start: ['basics', 'guide-basics-start'],
  season: ['basics', 'guide-season'],
  colors: ['controls', 'guide-controls-colors'],
  develop: ['ap', 'guide-points-develop'],
  core: ['territory', 'guide-territory-core'],
  layers: ['territory', 'guide-territory-layers'],
  supply: ['territory', 'guide-territory-siege'],
  alliance: ['diplomacy', 'guide-alliance'],
  war: ['diplomacy', 'guide-diplomacy-war'],
  ap: ['ap', 'guide-ap-refill'],
} satisfies Record<ActionHelpTopic, [HelpTab, string]>;

export function HelpModal({ season, onClose, initialTopic }: HelpModalProps) {
  const target = initialTopic && ACTION_HELP[initialTopic];
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const [tab, setTab] = useState<HelpTab>(target?.[0] ?? 'basics');

  const body = useRef<HTMLDivElement>(null);
  const pending = useRef<string | null>(target?.[1] ?? null);
  const [titles, setTitles] = useState<string[]>([]);
  useLayoutEffect(() => {
    const panel = body.current!;
    const update = () => {
      const next = Array.from(panel.querySelectorAll('h3'), node => node.textContent ?? '');
      setTitles(old => old.join('|') === next.join('|') ? old : next);
    };
    panel.scrollTop = 0;
    update();
    const observer = new MutationObserver(update);
    observer.observe(panel, { childList: true, subtree: true });
    return () => observer.disconnect();
  }, [tab]);

  useLayoutEffect(() => {
    if (!pending.current) return;
    const heading = body.current?.querySelector<HTMLElement>('#' + pending.current);
    if (heading && titles.includes(heading.textContent ?? '')) {
      heading.setAttribute('data-jump', 'true');
      jump(heading);
      pending.current = null;
    }
  }, [titles, tab]);

  function jump(heading?: HTMLElement | null) {
    if (heading) {
      heading.tabIndex = -1;
      heading.focus({ preventScroll: true });
      heading.scrollIntoView({ block: 'start' });
    }
  }

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div
        ref={cardRef}
        class="modal-card guide"
        role="dialog"
        aria-modal="true"
        aria-labelledby="help-modal-title"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="help-modal-title">遊び方・ゲームルール</h2>
          <button type="button" class="btn btn-sm btn-exit" onClick={onClose}>
            閉じる
          </button>
        </div>

        <div class="help-tabs" role="tablist" aria-label="ヘルプカテゴリ">
          {HELP_TABS.map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={tab === item.id}
              aria-controls="help-tabpanel"
              class={`btn btn-sm ${tab === item.id ? 'btn-primary' : ''}`}
              onClick={() => setTab(item.id)}
            >
              {item.label}
            </button>
          ))}
        </div>

        <div ref={body} id="help-tabpanel" class="help-body" role="tabpanel">
          <nav class="guide-index" aria-label="このページの目次">
            {titles.map((title, i) => (
              <button key={title} type="button" onClick={() => jump(body.current?.querySelectorAll('h3')[i])}>{title}</button>
            ))}
          </nav>
          <DemoGroup key={tab}>
            {tab === 'basics' && <BasicsTab season={season} />}
            {tab === 'controls' && <ControlsTab season={season} />}
            {tab === 'ap' && <ApTab season={season} />}
            {tab === 'territory' && <TerritoryTab season={season} />}
            {tab === 'diplomacy' && <DiplomacyTab season={season} />}
            {tab === 'autopaint' && <AutoPaintTab season={season} />}
            {tab === 'glossary' && <GlossaryTab season={season} onJump={(target, id) => {
              pending.current = id;
              setTab(target);
            }} />}
          </DemoGroup>
        </div>

        <footer class="guide-footer">
          <a
            class="guide-footer-link"
            href="https://github.com/unching-nasake/seiryokuzu"
            target="_blank"
            rel="noopener noreferrer"
            title="GitHubで勢力図のリポジトリを開く（新しいタブ）"
            aria-label="GitHubで勢力図のリポジトリを開く（新しいタブ）"
          >
            <IconGitHub />
          </a>
        </footer>
      </div>
    </div>
  );
}
