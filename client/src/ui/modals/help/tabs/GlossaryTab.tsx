import { DEFAULT_INITIAL_CORE_QUOTA, MAX_LAYERS, type SeasonStatus } from '../../../../shared/protocol';
import { formatHelpTickInterval } from '../helpExamples';

import type { HelpTab } from '../../HelpModal';
import { useState } from 'preact/hooks';
import { HelpBoard } from '../HelpBoard';
import { siege } from '../helpExamples';

interface Term {
  category: string;
  title: string;
  text: string;
  link: `guide-${Exclude<HelpTab, 'glossary'>}-${string}`;
  rows?: string[];
}

function normalize(text: string) {
  return text.normalize('NFKC').trim().toLowerCase();
}

export function filterTerms(terms: Term[], query: string) {
  const word = normalize(query);
  return terms.filter(term => normalize(term.title + ' ' + term.text).includes(word));
}

export function glossary(season: SeasonStatus): Term[] {
  const costCfg = season.cost_config;
  const rulesCfg = season.game_rules;
  const tickMin = Math.max(1, rulesCfg?.tick_interval_minutes ?? 5);
  const tickFmt = formatHelpTickInterval(tickMin);
  const assimilationReq = rulesCfg?.assimilation_required_ticks ?? 10;
  const enemyNormMult = costCfg?.enemy_normal_multiplier ?? 1;
  const enemyCoreMult = costCfg?.enemy_core_multiplier ?? 1.5;
  const coreThreshold = costCfg?.core_distance_threshold ?? 15;
  const distanceEnabled = Math.round(costCfg?.core_distance_rate ?? 1) > 0;
  const grace = rulesCfg?.ceasefire_grace_ticks ?? 10;
  const capture = rulesCfg?.encirclement_capture_ticks;
  const abandon = rulesCfg?.supply_cut_abandon_ticks;
  const maxLayers = rulesCfg?.max_layers ?? MAX_LAYERS;
  const initialCoreQuota = rulesCfg?.initial_core_quota ?? DEFAULT_INITIAL_CORE_QUOTA;
  return [
    {
      category: '基本・時間・行動', title: 'Tick（ティック）', link: 'guide-ap-refill',
      text: `定期実行されるゲーム内のターンです（現在 ${tickFmt.everyLabel}）。AP補充・自動塗り・同化・包囲判定などが進みます。`,
    },
    {
      category: '基本・時間・行動', title: 'AP（アクションポイント）', link: 'guide-ap-refill',
      text: `空き地塗り・${maxLayers > 1 ? '重ね塗り・' : ''}敵地奪取に消費する行動ポイントです。通常Tickで自動補充されます。`,
    },
    {
      category: '基本・時間・行動', title: 'シーズンフェーズ（準備・開催中・凍結）', link: 'guide-basics-start',
      text: `「準備」は開幕前の待機、「開催中」はプレイ期間、「凍結」は終了後の閲覧専用期間です。`,
    },
    {
      category: '領土・中核', title: '中核マス（中核領土）', link: 'guide-territory-types',
      text: `勢力の本拠（奪取倍率${enemyCoreMult}倍）。遠征距離・同化の起点になり、包囲されません。すべて失うと滅亡します。`,
      rows: ['.CA.'],
    },
    {
      category: '領土・中核', title: '占領地（非中核マス）', link: 'guide-territory-types',
      text: `通常領土（奪取倍率${enemyNormMult}倍）。${capture === 0 ? '今季は包囲陥落なし。' : '孤立して囲まれると包囲対象になります。'}条件維持で中核に昇格します。`,
    },
    {
      category: '領土・中核', title: '初期中核枠', link: 'guide-territory-core',
      text: !initialCoreQuota ? '今季は初期中核枠がありません。' : `中核隣接の空き地を塗ると即座に中核になる枠です（現在 ${initialCoreQuota} マス）。`,
    },
    {
      category: '領土・中核', title: '自然中核化（同化）', link: 'guide-territory-core',
      text: `旧中核履歴のない占領地が補給条件を連続 ${assimilationReq} Tick 維持すると中核に昇格する仕組みです。`,
    },
    {
      category: '領土・中核', title: '旧中核（旧中核履歴）', link: 'guide-territory-core',
      text: rulesCfg?.old_core_ttl_ticks === 0 ? '旧中核履歴は無効です。' : `奪われた中核に残る履歴です。期間内の奪還で即復活し、消えた次のTickから同化が始まります。`,
    },
    {
      category: '領土・中核', title: '飛び地', link: 'guide-territory-types',
      text: `自領と8方向いずれでも接していない領土です。${distanceEnabled ? '中核距離に応じた追加APがかかります。' : '現在は距離加算なしです。'}`,
      rows: ['.CA..A'],
    },
    {
      category: '領土・中核', title: '重ね塗り・層数', link: 'guide-territory-layers',
      text: maxLayers === 1 ? '今季は1層が上限のため重ね塗りできません。' : `自領や支援ON時の同盟国領を塗り直して防御レベル（最大 ${maxLayers} 層）を上げる操作です。奪取APが層数に比例します。`,
    },
    {
      category: '海・包囲・戦闘', title: 'クラスタ（塊）／ 陸続き（8近傍）', link: 'guide-territory-core',
      text: `上下左右・斜めの8方向で繋がった領土のまとまりです。同化・包囲・分離独立の単位になります。`,
    },
    {
      category: '海・包囲・戦闘', title: '沿岸・発進港（海越え）', link: 'guide-territory-core',
      text: `上下左右で海に接する陸地が「沿岸」、中核と陸続きの自領沿岸が「発進港」です。海上補給・海越えの起点になります。`,
      rows: ['CP~~A'],
    },
    {
      category: '海・包囲・戦闘', title: '包囲（包囲クラスタ）・補給切れ・海上補給線', link: 'guide-territory-siege',
      text: `補給の届かない非中核の塊です。同じ敵側に完全包囲されると「包囲」（${capture === 0 ? '自動陥落なし' : '期限で陥落'}）、それ以外は「補給切れ」（${abandon === 0 ? '自動消滅なし' : '期限で空き地化'}）です。`,
      rows: siege.closed,
    },
    {
      category: '海・包囲・戦闘', title: '中核距離コスト（遠征ペナルティ）', link: 'guide-ap-cost',
      text: !distanceEnabled ? '現在は無効です。' : `最寄り中核から ${coreThreshold} マスを超えて空き地塗り・敵地奪取する際の追加APです。`,
    },
    {
      category: '海・包囲・戦闘', title: '侵略側 / 防衛側', link: 'guide-diplomacy-war',
      text: `宣戦布告した側が侵略側、仕掛けられた側が防衛側です。`,
    },
    {
      category: '勢力・外交・見た目', title: '勢力色 / マス色', link: 'guide-controls-colors',
      text: `勢力の代表色が「勢力色」、各マスの個別色が「マス色」です。勢力色を変えても独自色は残ります。`,
    },
    {
      category: '勢力・外交・見た目', title: '停戦期間 / 設立後保護期間', link: 'guide-diplomacy-war',
      text: `停戦は回答期限${grace ? `から${grace} Tick後に` : 'に'}発効します。${rulesCfg?.ceasefire_duration_ticks === 0 ? '新規の停戦に不可侵期間なし。' : '停戦中は相互攻撃不可。'}${rulesCfg?.faction_protection_ticks === 0 ? '新規設立時の保護なし。' : '設立保護中は被攻撃不可（開戦・参戦で解除）。'}`,
    },
    {
      category: '勢力・外交・見た目', title: '部分割譲 / 併合', link: 'guide-diplomacy-transfer',
      text: '部分割譲は1領土・1中核を残して譲渡します。併合は全領土・メンバー・ポイントを移譲し元勢力が消滅します。',
    },
    {
      category: '勢力・外交・見た目', title: '分離独立', link: 'guide-diplomacy-secession',
      text: '勢力主以外が自分の塗り記録の一部で新勢力を作る操作です。保護なしで元勢力と自動開戦します。',
    },
    {
      category: '基本・時間・行動', title: '自動塗り', link: 'guide-autopaint-settings',
      text: '通常TickのAP補充後に、予算内で領土の拡張や色合わせを自動実行する機能です。',
    },
  ];
}

interface Props {
  season: SeasonStatus;
  onJump: (tab: HelpTab, id: string) => void;
}

export function GlossaryTab({ season, onJump }: Props) {
  const [query, setQuery] = useState('');
  const results = filterTerms(glossary(season), query);
  const categories = [...new Set(results.map(term => term.category))];
  return <>
    <div class="guide-search">
      <input type="search" aria-label="用語と説明文を検索" placeholder="用語と説明文を検索"
        value={query} onInput={e => setQuery(e.currentTarget.value)} />
      <span role="status">{results.length} 件</span>
      <button class="btn btn-sm" onClick={() => setQuery('')}>クリア</button>
    </div>
    {!results.length && <p>該当する用語がありません。短い言葉で検索してください。</p>}
    {categories.map(category => (
      <div class="help-section" key={category}>
        <h3>{category}</h3>
        <dl class="help-glossary">
          {results.filter(term => term.category === category).map(term => (
            <div key={term.title}>
              <dt>{term.title}</dt>
              <dd>
                {term.rows && <HelpBoard rows={term.rows} label={term.title + 'の例'} />}
                {term.text}
                <br />
                <button class="guide-link" onClick={() => onJump(term.link.split('-')[1] as HelpTab, term.link)}>
                  解説へ →
                </button>
              </dd>
            </div>
          ))}
        </dl>
      </div>
    ))}
  </>;
}
