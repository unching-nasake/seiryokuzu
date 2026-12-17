import { BoardExample } from '../HelpBoard';
import { HelpComparison } from '../HelpComparison';
import { Details, Flow } from '../HelpSection';
import { siege } from '../helpExamples';
import { computeEnemyCaptureCost } from '../../../../shared/multiPaint';
import type { SeasonStatus } from '../../../../shared/protocol';
import { DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT } from '../../../../shared/protocol';
import { formatHelpTickInterval } from '../helpExamples';

export function TerritoryTab({ season }: { season: SeasonStatus }) {
  const costCfg = season.cost_config;
  const rulesCfg = season.game_rules;
  const tickMin = Math.max(1, rulesCfg?.tick_interval_minutes ?? 5);
  const tickFmt = formatHelpTickInterval(tickMin);
  const assimilationReq = rulesCfg?.assimilation_required_ticks ?? 10;
  const enemyNormMult = costCfg?.enemy_normal_multiplier ?? 1;
  const enemyCoreMult = costCfg?.enemy_core_multiplier ?? 1.5;
  const maxLayers = rulesCfg?.max_layers ?? 10;
  const seaLimit = rulesCfg?.overseas_assimilation_max_distance ?? 50;
  const ttl = rulesCfg?.old_core_ttl_ticks ?? 10;
  const capture = rulesCfg?.encirclement_capture_ticks ?? 5;
  const quota = rulesCfg?.initial_core_quota ?? 500;
  const cost = (n: number) => computeEnemyCaptureCost(n, costCfg?.claim_cost ?? 1, enemyNormMult);
  return (
    <>
      <div class="help-section">
        <h3 id="guide-territory-types">中核マス（中核領土）と占領地の違い</h3>
        <p>
          自勢力の領土には<strong>「中核マス（中核領土）」</strong>と<strong>「占領地（非中核マス）」</strong>の2種類があります。
        </p>
        <HelpComparison>
          <BoardExample rows={['+++','+C+','+++']} label="★ 中核は本拠地。＋ が上下左右・斜めの隣接8マス。" />
          <BoardExample rows={['.....','CA..A','.....']} label="● 占領地。右端のように自領と離れた場所は飛び地。" />
        </HelpComparison>
        <Details label="存続条件・見分け方と奪取コスト">
          <ul class="help-list" style={{ marginTop: '6px' }}>
            <li>
              <strong>中核マス（中核領土）</strong>: 勢力の本拠・存続基盤となる特別な領土です。
              <ul class="help-list" style={{ marginTop: '4px' }}>
                <li><strong>勢力の存続条件</strong>: 中核マスをすべて失うと、勢力は即座に滅亡（解散）します。</li>
                <li><strong>奪取コスト</strong>: 敵が奪う際の必要 AP は種類別の倍率で決まります（現在：中核 <strong>×{enemyCoreMult}倍</strong> ／ 占領地 <strong>×{enemyNormMult}倍</strong>）。</li>
                <li><strong>拡大・同化の起点</strong>: 最寄りの中核マスが遠征ペナルティ（中核距離コスト）の基準になり、周囲の占領地を自然中核化（同化）させる起点にもなります。</li>
                <li><strong>包囲されない</strong>: 中核マスを含む領土の塊は、包囲による自動陥落の対象になりません。</li>
                <li><strong>見分け方</strong>: 上部「設定 ▾」の「中核マスの印」ON でマップ上に印が付き、表示モード「中核/同化」では金色で表示されます。</li>
              </ul>
            </li>
            <li>
              <strong>占領地（非中核マス）</strong>: まだ中核になっていない通常の自勢力マスです。中核から孤立して敵に囲まれると包囲陥落の対象になりますが、条件を満たして維持すると自然中核化（同化）で中核マスへ昇格します。
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-territory-layers">重ね塗り（防御強化）</h3>
        {maxLayers > 1 && <HelpComparison>
          <BoardExample rows={['A1A']} label={`占領地1層の基本奪取コスト　${cost(1)} AP`} />
          <BoardExample rows={['A2A']} label={`占領地2層の基本奪取コスト　${cost(2)} AP`} />
        </HelpComparison>}
        {maxLayers > 1 ? <p>
          自勢力マスをもう一度塗ると層数が +1 され、最大 <strong>{maxLayers} 層</strong>まで積み増せます。相手が奪う際の必要 AP が層数に比例して増加します。
        </p> : <p>今季は1層が上限です。重ね塗りはできません。</p>}
      </div>
      <div class="help-section">
        <h3 id="guide-territory-core">初期中核と自然中核化</h3>
        <p>初期中核枠は {quota} マス。{quota ? '枠が残り、旧中核履歴の制限がなければ、中核に接する空き地の取得で即時昇格します。' : '今季は初期中核枠がありません。'}</p>
        <HelpComparison>
          <BoardExample rows={['.C+..']} label="＋ は隣接する空き地。枠があれば初期中核の候補。" />
          <BoardExample rows={['.C..A']} label="飛び地を直接塗っても初期中核にはなりません。" />
        </HelpComparison>
        <Flow steps={['範囲内で中核と陸続き', assimilationReq + ' Tick 維持', '● が ★ に昇格']} />
        <h4>海越え自然中核化</h4>
        <BoardExample rows={['..~~~..','CP~~~A.','..~~~..']} arrow={[1.5,1,4.5,1]}
          label="★ とつながる発進港から同じ海域を挟んだ飛び地の ● が候補。沿岸は上下左右で海に接する陸地です。" />
        <p>発進港側の中核からの距離制限は {seaLimit ? seaLimit + ' マス' : 'なし'}。条件を {assimilationReq} Tick 維持します。</p>
        <h4>旧中核の復活</h4>
        {ttl > 0 ? (
          <>
            <Flow steps={['中核を失う', '履歴が残る間に奪還', '即時復活']} />
            <p>履歴は最長 {ttl} Tick 残ります。他勢力の中核になった時点で、残り時間があっても履歴は消えます。</p>
          </>
        ) : <p>旧中核履歴は無効です。</p>}
        <Details>
          <ul class="help-list">
            <li>
              <strong>初期中核枠</strong>: 各勢力は最初の <strong>{rulesCfg?.initial_core_quota ?? 500} マス</strong>まで、自勢力の中核マスに隣接する空き地（中核がまだない場合は最初の空き地）を塗ると即座に中核マスになります。また、塗抹により新たに中核マスが増えた際に、そのマスから陸続き（8近傍）で連結している自勢力の占領地も残りの初期中核枠の範囲で即座に中核マスへ昇格します（敵領土の奪取・中核マスに隣接していない空き地や飛び地・第三勢力の旧中核履歴が残るマスは対象外で、自然中核化で昇格します）。
            </li>
            <li>
              <strong>自然中核化（同化）</strong>:{' '}
              {(rulesCfg?.assimilation_max_distance ?? 5) === 0 ? (
                <>自勢力の中核マスと陸続き（上下左右・斜め）に繋がっているすべての占領地で同時に進行し、接続を絶たれず連続{' '}</>
              ) : (
                <>
                  自勢力の中核マスから陸続き（上下左右・斜め）で{' '}
                  <strong>{rulesCfg?.assimilation_max_distance ?? 5} マス以内</strong>
                  の占領地で同時に進行し、範囲外・接続遮断にならず連続{' '}
                </>
              )}
              <strong>
                {assimilationReq} Tick（{tickFmt.perTickLabel}）
              </strong>{' '}
              維持すると、自動で中核に昇格します（中核との陸続きが断たれたり範囲外になると進行カウントはリセットされます）。
            </li>
            <li>
              <strong>海越え自然中核化</strong>: 自勢力の中核マス、または中核と陸続きの沿岸占領地（上下左右で海に接するマス＝発進港。発進港までの距離制限はありません）があり、同じ海域を隔てた別の拠点（まだその発進港と陸続きでない飛び地）の沿岸占領地（上下左右で海に接するマス。同じ大陸・島内の飛び地も含む
              {(rulesCfg?.overseas_assimilation_max_distance ?? 50) > 0 && (
                <>
                  ・発進港側の中核マスから{' '}
                  <strong>{rulesCfg?.overseas_assimilation_max_distance ?? 50} マス以内</strong>
                </>
              )}
              ）を維持している場合も、同様に{' '}
              <strong>
                {assimilationReq} Tick（{tickFmt.perTickLabel}）
              </strong>{' '}
              維持すると対岸の沿岸マスが中核へ昇格します（発進港や陸続きの接続が途切れるとリセットされます。発進港側の中核と陸続きで接続された領土は通常の陸続き同化のみに従います）。
            </li>
            <li>
              <strong>旧中核履歴</strong>:{' '}
              {ttl > 0 ? (
                <>
                  奪還時に自勢力の履歴が残っていれば、初期中核枠を使わずに中核が復活します。占領した勢力が先に自然中核化を完了した場合や、元の勢力が滅亡した場合は履歴が消えます。
                </>
              ) : (
                <>現在は無効（奪われた中核マスの旧中核履歴は保持されません）です。</>
              )}
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-territory-siege">包囲と海上補給</h3>
        <p>中核を含まない一続きの自領について、周囲の陸地がすべて交戦相手（×）で、海上補給もなければ包囲成立です。</p>
        <HelpComparison>
          <BoardExample rows={siege.closed} label="成立　● の周囲8マスすべてが敵領" />
          <BoardExample rows={siege.gap} label="不成立　左上の1マスが空き地" />
          <BoardExample rows={siege.isolated} label="成立　沿岸でも同じ海域に発進港がない" />
          <BoardExample rows={siege.supplied} label="不成立　対岸の ★ から海上補給が届く" />
        </HelpComparison>
        <BoardExample rows={siege.core} label="不成立　★ を含む塊は包囲されません。" />
        <p>{capture ? `包囲が連続 ${capture} Tick 続くと陥落します。` : '今季の自動陥落は無効です。'}</p>
        <Details>
          <ul class="help-list">
            <li>
              <strong>包囲による領土陥落</strong>:{' '}
              {(rulesCfg?.encirclement_capture_ticks ?? 5) > 0 ? (
                <>
                  中核マスを含まない孤立した占領地クラスタの周囲（上下左右・斜め）の陸地がすべて戦争中の敵勢力で塞がれ、かつ自勢力や参戦同盟の発進港からの海上補給線もない状態が{' '}
                  <strong>{rulesCfg?.encirclement_capture_ticks ?? 5} Tick</strong>{' '}
                  連続すると、最も多く接している敵勢力の領土へ陥落します（包囲状況はマス情報パネルで確認できます
                  {(costCfg?.encirclement_attack_discount_pct ?? DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT) > 0 &&
                    (rulesCfg?.encirclement_capture_ticks ?? 5) > 1 &&
                    `。また包囲中の敵クラスタへの攻撃は 1 Tick 後から最大 -${costCfg?.encirclement_attack_discount_pct ?? DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT}% まで段階的にコスト軽減されます`}
                  ）。
                </>
              ) : (
                <>
                  現在は無効（包囲による自動陥落は発生しません
                  {(costCfg?.encirclement_attack_discount_pct ?? DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT) > 0 &&
                    `。ただし包囲攻撃ボーナスは有効なため、包囲中の敵クラスタへの攻撃はコスト -${costCfg?.encirclement_attack_discount_pct ?? DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT}% されます`}
                  ）です。
                </>
              )}
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3>勢力の滅亡</h3>
        <HelpComparison>
          <BoardExample rows={['ECAA']} label="最後の ★ が残っている" />
          <BoardExample rows={['EE..']} label="★ を奪われると残りの ● は空き地に戻る" />
        </HelpComparison>
        <Details>
          <ul class="help-list">
            <li>
              <strong>勢力の滅亡</strong>: 中核マスをすべて失った勢力（または中核を持たない勢力が全領土を失った場合）は即座に滅亡（解散）し、残りの占領地もすべて空き地に戻ります。所属メンバーは無所属となります。
            </li>
          </ul>
        </Details>
      </div>
    </>
  );
}
