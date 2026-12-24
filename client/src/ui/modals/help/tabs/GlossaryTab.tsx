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
      text: `定期実行されるゲーム内のターンです（現在 ${tickFmt.everyLabel}）。通常のTickではAP補充の後に自動塗りを行います。自然中核化、旧中核履歴の残り時間、包囲判定、停戦や保護期間もTick単位で進みます。`,
    },
    {
      category: '基本・時間・行動', title: 'AP（アクションポイント）', link: 'guide-ap-refill',
      text: `空き地塗り・${maxLayers > 1 ? '重ね塗り・' : ''}敵地奪取などのアクションに消費する行動ポイントです。通常のTickで自動補充され、上限まで貯められます。マス色変更や外交操作は AP を消費しません。`,
    },
    {
      category: '基本・時間・行動', title: 'シーズンフェーズ（準備・開催中・凍結）', link: 'guide-basics-start',
      text: `通常の自動開催では次回開幕の24時間前に前季が終了し、12時間前に準備が始まります。初回・手動固定・早期凍結は例外です。「準備」は開幕前の待機期間、「開催中」は通常のプレイ期間、「凍結」はシーズン終了後の結果発表・閲覧専用期間です。`,
    },
    {
      category: '領土・中核', title: '中核マス（中核領土）', link: 'guide-territory-types',
      text: `勢力の本拠・存続基盤となる特別な領土です。現在の奪取倍率は${enemyCoreMult}倍です。遠征ペナルティや自然中核化の起点になり、包囲陥落の対象外です。中核マスをすべて失うと勢力は滅亡します。`,
      rows: ['.CA.'],
    },
    {
      category: '領土・中核', title: '占領地（非中核マス）', link: 'guide-territory-types',
      text: `まだ中核になっていない通常の自勢力マスです。現在の奪取倍率は${enemyNormMult}倍です。${capture === 0 ? '今季は包囲による自動陥落はありません。' : '孤立して敵に囲まれると包囲陥落の対象になります。'}条件を満たして維持すると自然中核化で中核マスへ昇格します。`,
    },
    {
      category: '領土・中核', title: '初期中核枠', link: 'guide-territory-core',
      text: !initialCoreQuota ? '今季は初期中核枠がありません。' : `勢力設立後、最初の一定マス数（現在 ${initialCoreQuota} マス）まで、自勢力の中核マスに隣接する空き地を塗ると即座に中核マスになる枠です。`,
    },
    {
      category: '領土・中核', title: '自然中核化（同化）', link: 'guide-territory-core',
      text: `旧中核履歴のない占領地が中核と陸続き（または発進港からの海越え沿岸）の状態を一定 Tick（現在 ${assimilationReq} Tick）連続で維持することで、自動的に中核マスへ昇格する仕組みです。`,
    },
    {
      category: '領土・中核', title: '旧中核（旧中核履歴）', link: 'guide-territory-core',
      text: rulesCfg?.old_core_ttl_ticks === 0 ? '旧中核履歴は無効です。' : `奪われた中核マスに残る履歴です。履歴が残る間に奪還すると即座に中核が復活します。元の勢力が滅亡すると期限前でも履歴は消えます。旧中核履歴が消えた次のTickから、条件を満たすと自然中核化のカウントが始まります。他勢力の旧中核履歴が残る空き地には新規勢力を設立できません。`,
    },
    {
      category: '領土・中核', title: '飛び地', link: 'guide-territory-types',
      text: `自領と上下左右・斜めのどの方向でも接していない領土です。空き地への飛び地塗りは自勢力の中核連結港と同じ海域に面する沿岸のみ許可されます（勢力設立の最初の1マス目は例外）。${distanceEnabled ? '中核からの距離に応じて追加APがかかります。' : '現在は距離による追加APはありません。'}`,
      rows: ['.CA..A'],
    },
    {
      category: '領土・中核', title: '重ね塗り・層数', link: 'guide-territory-layers',
      text: maxLayers === 1 ? '今季は1層が上限のため重ね塗りできません。' : `自勢力マスをもう一度塗って防御レベル（層数、現在最大 ${maxLayers} 層）を上げる操作です。敵が奪う際の必要 AP が層数に比例して増えます。`,
    },
    {
      category: '海・包囲・戦闘', title: 'クラスタ（塊）／ 陸続き（8近傍）', link: 'guide-territory-core',
      text: `上下左右・斜めの8方向で繋がった領土のまとまりです。自然中核化・包囲判定・分離独立の単位になります。`,
    },
    {
      category: '海・包囲・戦闘', title: '沿岸・発進港（海越え）', link: 'guide-territory-core',
      text: `上下左右で海に接する陸地が「沿岸」、そのうち中核そのものか中核と陸続き（8近傍）の自領が「発進港」です。同じ海域への海上補給や、海越えでの同化・奪取の起点になります。`,
      rows: ['CP~~A'],
    },
    {
      category: '海・包囲・戦闘', title: '包囲（包囲クラスタ）・補給切れ・海上補給線', link: 'guide-territory-siege',
      text: `中核を含まない占領地のまとまりが、自勢力や参戦同盟の発進港から補給を受けられない状態です。周囲の陸地がすべて同一の敵勢力または同じ戦役で共同参戦する敵同盟（宗主国・保護国の共同参戦を含み、いずれか1勢力の支援集合に周囲の全敵が含まれる場合）に塞がれていれば「包囲」（${capture === 0 ? '自動陥落なし' : '期限到達で敵に陥落'}）、独立した複数の敵の混在や空き地・非交戦勢力への隣接がある場合は「補給切れ」（${abandon === 0 ? '自動消滅なし' : '期限到達で空き地化'}）となり、経過Tickは共有されます。`,
      rows: siege.closed,
    },
    {
      category: '海・包囲・戦闘', title: '中核距離コスト（遠征ペナルティ）', link: 'guide-ap-cost',
      text: !distanceEnabled ? '現在は無効で、距離による追加APはありません。' : `自勢力と支援可能な同盟国のうち最寄りの中核マスから一定距離（現在 ${coreThreshold} マス）を超えて空き地塗りや敵地奪取を行う際に加算される追加 AP です（重ね塗りは対象外）。`,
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
      text: `期限内に承認された停戦は、提案の回答期限${grace ? `から${grace} Tick後に` : 'に'}発効します。早く承認しても早まらず、発効まで交戦が続きます。設定変更前の停戦や相手の保護が残っている間は攻撃できません。自勢力の保護は開戦・参戦で解除されます。${rulesCfg?.ceasefire_duration_ticks === 0 ? '新規の停戦には不可侵期間が付きません。' : '停戦期間中は双方とも攻撃・再宣戦できません。'}${rulesCfg?.faction_protection_ticks === 0 ? '新規設立時の保護はありません。' : '設立後の保護期間中は攻撃されませんが、開戦・参戦で保護は解除されます。'}`,
    },
    {
      category: '勢力・外交・見た目', title: '部分割譲 / 併合', link: 'guide-diplomacy-transfer',
      text: '部分割譲は最低1領土・1中核を残して領土を譲ります。併合では全領土・全メンバー・勢力ポイント（負債含む）が受取勢力に移り、元勢力は消滅します。',
    },
    {
      category: '勢力・外交・見た目', title: '分離独立', link: 'guide-diplomacy-secession',
      text: '勢力主以外のメンバーが自分の塗り記録のあるマスの一部で新勢力を作ります。残りの自分の塗り記録は消え、保護期間なしで元勢力と自動開戦します。',
    },
    {
      category: '基本・時間・行動', title: '自動塗り', link: 'guide-autopaint-settings',
      text: '通常のTickでAPを補充した後、設定した予算の範囲で自動的に領土の拡張や色合わせを行います。',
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
