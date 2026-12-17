import type { SeasonStatus } from '../../../../shared/protocol';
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
  const maxLayers = rulesCfg?.max_layers ?? 10;
  const initialCoreQuota = rulesCfg?.initial_core_quota ?? 500;
  return [
    {
      category: '基本・時間・行動', title: 'Tick（ティック）', link: 'guide-ap-refill',
      text: `開催中に定期実行されるゲーム内ターンです（現在 ${tickFmt.everyLabel}）。AP 補充・自然中核化・旧中核履歴の減算・包囲判定・自動塗り・停戦や保護期間のカウントダウンが Tick 単位で進みます。`,
    },
    {
      category: '基本・時間・行動', title: 'AP（アクションポイント）', link: 'guide-ap-refill',
      text: `空き地塗り・重ね塗り・敵地奪取などのアクションに消費する行動ポイントです。毎 Tick 自動補充され、上限まで貯められます。マス色変更や外交操作は AP を消費しません。`,
    },
    {
      category: '基本・時間・行動', title: 'シーズンフェーズ（準備・開催中・凍結）', link: 'guide-basics-start',
      text: `「準備」は開幕前の待機期間、「開催中」は通常のプレイ期間、「凍結」はシーズン終了後の結果発表・閲覧専用期間です。`,
    },
    {
      category: '領土・中核', title: '中核マス（中核領土）', link: 'guide-territory-types',
      text: `勢力の本拠・存続基盤となる特別な領土です。現在の奪取倍率は${enemyCoreMult}倍です。遠征ペナルティや自然中核化の起点になり、包囲陥落の対象外です。中核マスをすべて失うと勢力は滅亡します。`,
      rows: ['.CA.'],
    },
    {
      category: '領土・中核', title: '占領地（非中核マス）', link: 'guide-territory-types',
      text: `まだ中核になっていない通常の自勢力マスです。現在の奪取倍率は${enemyNormMult}倍です。孤立して敵に囲まれると包囲陥落の対象になります。条件を満たして維持すると自然中核化で中核マスへ昇格します。`,
    },
    {
      category: '領土・中核', title: '初期中核枠', link: 'guide-territory-core',
      text: `勢力設立後、最初の一定マス数（現在 ${initialCoreQuota} マス）まで、自勢力の中核マスに隣接する空き地を塗ると即座に中核マスになる枠です。`,
    },
    {
      category: '領土・中核', title: '自然中核化（同化）', link: 'guide-territory-core',
      text: `占領地が中核と陸続き（または発進港からの海越え沿岸）の状態を一定 Tick（現在 ${assimilationReq} Tick）連続で維持することで、自動的に中核マスへ昇格する仕組みです。`,
    },
    {
      category: '領土・中核', title: '旧中核（旧中核履歴）', link: 'guide-territory-core',
      text: `奪われた中核マスに残る履歴です。履歴が残る間に奪還すると即座に中核が復活します。他勢力の中核になるか、元の勢力が滅亡すると、期限前でも履歴は消えます。他勢力の旧中核履歴が残る空き地には新規勢力を設立できません。`,
    },
    {
      category: '領土・中核', title: '飛び地', link: 'guide-territory-types',
      text: `自勢力の既存領土と上下左右・斜め（8近傍）で隣接していない離れた領土です。初期中核枠の対象外となり、最寄り中核からの距離に応じた遠征ペナルティが掛かります。`,
      rows: ['.CA..A'],
    },
    {
      category: '領土・中核', title: '重ね塗り・層数', link: 'guide-territory-layers',
      text: `自勢力マスをもう一度塗って防御レベル（層数、現在最大 ${maxLayers} 層）を上げる操作です。敵が奪う際の必要 AP が層数に比例して増えます。`,
    },
    {
      category: '海・包囲・戦闘', title: 'クラスタ（塊）／ 陸続き（8近傍）', link: 'guide-territory-core',
      text: `上下左右・斜めの8方向で繋がった領土のまとまりです。自然中核化・包囲判定・分離独立の単位になります。`,
    },
    {
      category: '海・包囲・戦闘', title: '沿岸・発進港（海越え）', link: 'guide-territory-core',
      text: `上下左右（4方向）で海に接する陸地マスを「沿岸」と呼びます。自勢力の中核、または中核と陸続きの沿岸マスは「発進港」となり、同じ海域を挟んだ対岸の沿岸の自然中核化や、自勢力・参戦同盟への海上補給に使えます。海越え奪取には同じ海域の自領または同じ戦争でその相手と交戦中の同盟国の沿岸が必要です。`,
      rows: ['CP~~A'],
    },
    {
      category: '海・包囲・戦闘', title: '包囲（包囲クラスタ）・海上補給線', link: 'guide-territory-siege',
      text: `中核を含まない孤立した占領地クラスタの周囲の陸地がすべて戦争中の敵に塞がれ、自勢力や参戦同盟の発進港からの海上補給線もない状態です。設定に応じて、包囲された敵クラスタは攻撃コスト割引（包囲ボーナス）の対象になり、一定 Tick 連続すると最多隣接の敵勢力へ自動陥落します。`,
      rows: siege.closed,
    },
    {
      category: '海・包囲・戦闘', title: '中核距離コスト（遠征ペナルティ）', link: 'guide-ap-cost',
      text: `自勢力と支援可能な同盟国のうち最寄りの中核マスから一定距離（現在 ${coreThreshold} マス）を超えて空き地塗りや敵地奪取を行う際に加算される追加 AP です（重ね塗りは対象外）。`,
    },
    {
      category: '海・包囲・戦闘', title: '侵略側 / 防衛側', link: 'guide-diplomacy-war',
      text: `戦争を仕掛けた（宣戦布告した）勢力が侵略側、仕掛けられた勢力が防衛側です。`,
    },
    {
      category: '勢力・外交・見た目', title: '勢力色 / マス色', link: 'guide-controls-colors',
      text: `「勢力色」は勢力全体の代表色、「マス色」は各マスにドット絵用に個別に塗られた色です。勢力色を変更しても、独自に塗ったマス色は維持されます。`,
    },
    {
      category: '勢力・外交・見た目', title: '停戦期間 / 設立後保護期間', link: 'guide-diplomacy-war',
      text: `停戦期間中は停戦した双方の攻撃・再宣戦ができません。設立後保護期間中は新設勢力が他勢力から攻撃されません（ただし開戦・参戦すると即座に解除されます）。`,
    },
    {
      category: '勢力・外交・見た目', title: '部分割譲 / 併合 / 分離独立', link: 'guide-diplomacy-transfer',
      text: `「部分割譲」は自勢力に最低1領土・1中核を残して領土を譲る外交操作、「併合」は全領土と全メンバーを受取勢力へ移して消滅する全領土割譲、「分離独立」は勢力主以外のメンバーが自分の塗り記録マスの一部を持ち出して新勢力として独立する操作です。`,
    },
    {
      category: '基本・時間・行動', title: '自動塗り', link: 'guide-autopaint-settings',
      text: '毎 Tick のAP補充後、設定した予算の範囲で自動的に領土の拡張や重ね塗り、色合わせを行います。',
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
                  {term.title}の解説へ →
                </button>
              </dd>
            </div>
          ))}
        </dl>
      </div>
    ))}
  </>;
}
