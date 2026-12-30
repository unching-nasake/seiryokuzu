import { Gauge } from '../Gauge';
import { BoardExample } from '../HelpBoard';
import { HelpDemo } from '../HelpDemo';
import { Details } from '../HelpSection';
import { discountSamples, distanceSamples } from '../helpExamples';
import type { SeasonStatus } from '../../../../shared/protocol';
import { formatAp } from '../../../../shared/apFormat';
import { computeEnemyCaptureCost } from '../../../../shared/multiPaint';
import {
  computeCellTickIncome,
  computeDevelopApCost,
  DEFAULT_MAX_DEVELOPMENT,
  DEFAULT_POINT_UNIT,
  DEFAULT_OCCUPIED_BASE_UPKEEP,
  DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  DEFAULT_POINT_AP_DISTRIBUTION_COST,
  DEFAULT_POINT_AP_DISTRIBUTION_TICKS,
  DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
  computeEffectiveApBounds,
  DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
} from '../../../../shared/protocol';
import { computeCoreDistanceExample, formatHelpTickInterval } from '../helpExamples';
import developBar from '../images/develop-bar.jpg';
import developBarTouch from '../images/develop-bar-touch.jpg';
import pointsTab from '../images/points-tab.jpg';
import pointsTabTouch from '../images/points-tab-touch.jpg';
import { useCompactViewport } from '../../../useCompactViewport';

export function ApTab({ season }: { season: SeasonStatus }) {
  const { isTouchUi } = useCompactViewport();
  const costCfg = season.cost_config;
  const rulesCfg = season.game_rules;
  const maxDev = rulesCfg?.max_development ?? DEFAULT_MAX_DEVELOPMENT;
  const unit = season.point_unit ?? DEFAULT_POINT_UNIT;
  const settlement = rulesCfg?.point_settlement_interval_ticks ?? DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS;
  const chargeCost = rulesCfg?.point_ap_distribution_cost ?? DEFAULT_POINT_AP_DISTRIBUTION_COST;
  const chargeTicks = rulesCfg?.point_ap_distribution_ticks ?? DEFAULT_POINT_AP_DISTRIBUTION_TICKS;
  const cooldown = rulesCfg?.point_ap_grant_cooldown_ticks ?? DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS;
  const layersEnabled = rulesCfg?.max_layers !== 1;
  const tickMin = Math.max(1, rulesCfg?.tick_interval_minutes ?? 5);
  const tickFmt = formatHelpTickInterval(tickMin);
  const apCfg = season.ap_config;
  const effBounds = apCfg
    ? computeEffectiveApBounds(apCfg, Boolean(season.endgame_boost_active))
    : null;
  const displayMaxAp = season.effective_max_ap ?? effBounds?.maxAp ?? 10000;
  const effRefillMin = effBounds?.refillMin ?? 10;
  const effRefillMax = effBounds?.refillMax ?? 50;
  const refillLabel =
    effRefillMin >= effRefillMax
      ? `${formatAp(effRefillMin)} AP`
      : `${formatAp(effRefillMin)}〜${formatAp(effRefillMax)} AP`;
  const boostPct = apCfg?.endgame_threshold_pct ?? 20;
  const boostMult = apCfg?.endgame_ap_multiplier ?? 2;
  const normal = apCfg && computeEffectiveApBounds(apCfg, false);
  const boosted = apCfg && computeEffectiveApBounds(apCfg, true);
  const start = Math.floor(displayMaxAp / 2);
  const samples = distanceSamples(costCfg ?? undefined);
  const capture = rulesCfg?.encirclement_capture_ticks ?? DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS;
  return (
    <>
      <div class="help-section">
        <h3 id="guide-ap-refill">{apCfg ? '現在の AP 設定' : 'AP 設定の標準例'}</h3>
        <p>必要なAPが手持ちを超えると実行できません。次の補充を待つか、消費APの少ないマスを選びましょう。必要量が所持上限を超える場合は、待っても足りません。</p>
        <HelpDemo title="TickごとのAP回復例" frames={[0, 1, 2].map(tick => {
          const value = Math.min(displayMaxAp, start + effRefillMin * tick);
          return {
            text: tick ? `${tick} Tick 後　${value} AP` : '上限の半分から、毎回最小回復量で補充する例です。',
            chart: <Gauge label={`${value} / ${displayMaxAp} AP`} value={value} max={displayMaxAp} />,
          };
        })} />
        {normal && boosted?.boostApplied && (
          <p>通常 {normal.refillMin}〜{normal.refillMax} AP → 終盤 {boosted.refillMin}〜{boosted.refillMax} AP（1 Tick あたり）</p>
        )}
        <ul class="help-list">
          <li>
            <strong>初期 AP / 上限</strong>: 初期{' '}
            <strong>{formatAp(apCfg?.initial_ap ?? 100)} AP</strong>{' '}
            / 最大 <strong>{formatAp(displayMaxAp)} AP</strong>
          </li>
          <li>
            <strong>定期補充</strong>: 通常のTick（{tickFmt.everyLabel}）では <strong>{refillLabel}</strong> を補充します
            {effBounds?.boostApplied ? `（終盤ブースト ×${boostMult}倍）` : ''}。その後、自動塗りを実行します。
          </li>
          {boostPct > 0 && boostMult > 1 && (
            <li>
              <strong>終盤 AP ブースト</strong>: 残り Tick 数が <strong>{boostPct}%</strong>{' '}
              以下になると補充量が <strong>×{boostMult}倍</strong> になります（上限自体は増えません）
              {season.endgame_boost_active ? '（現在発動中）' : ''}。
            </li>
          )}
          <li>
            <strong>AP消費なしの操作</strong>: <strong>マス色変更</strong>・外交などは AP を消費しません。
          </li>
        </ul>
        <Details label="補充の例外・ペナルティ・設立時コスト">
          <ul class="help-list">
            <li>勢力ポイント残高がマイナスの場合、決算したTickから補充量が半分（端数切り捨て）になり、0以上に戻ったTickから通常量へ復帰します。</li>
            <li>開幕時と凍結に移る最終Tickには、AP補充も自動塗りも行いません。</li>
            <li>短時間に大量の色変更を連打するとレート制限が掛かります。勢力設立時は最初の1マス目の塗り基本コストを消費します。</li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-ap-cost">基本消費コスト &amp; 遠征ペナルティ</h3>
        {(() => {
          const claimCost = costCfg?.claim_cost ?? 1;
          const reinforceCost = costCfg?.reinforce_cost ?? 1;
          const enemyNormMult = costCfg?.enemy_normal_multiplier ?? 1;
          const enemyCoreMult = costCfg?.enemy_core_multiplier ?? 1.5;
          const coreThreshold = costCfg?.core_distance_threshold ?? 15;
          const coreStep = Math.max(1, costCfg?.core_distance_step ?? 10);
          const coreRate = Math.max(0, Math.round(costCfg?.core_distance_rate ?? 1));
          const encDiscountPct =
            costCfg?.encirclement_attack_discount_pct ??
            DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT;
          const discounts = discountSamples(encDiscountPct, capture);

          const formatCaptureFormula = (mult: number): string => {
            const unit = Number((claimCost * mult).toFixed(4));
            const ex1 = computeEnemyCaptureCost(1, claimCost, mult);
            if (unit === 1) {
              return `層数 AP（1層=${ex1} AP）`;
            }
            if (Number.isInteger(unit)) {
              return `層数 × ${unit} AP（1層=${ex1} AP）`;
            }
            return `層数 × ${claimCost} × ${mult} AP（切り上げ・1層=${ex1} AP）`;
          };

          const coreExample = computeCoreDistanceExample(
            claimCost,
            coreThreshold,
            coreStep,
            coreRate
          );

          return (
            <div>
              <p>距離加算・割引前の基本消費量です。</p>
              <table>
                <thead><tr><th>操作</th><th>消費AP</th></tr></thead>
                <tbody>
                  <tr><td>空き地</td><td>{formatAp(claimCost)}</td></tr>
                  {layersEnabled && <tr><td>重ね塗り</td><td>{formatAp(reinforceCost)}</td></tr>}
                  <tr><td>占領地を奪取（1層）</td><td>{computeEnemyCaptureCost(1, claimCost, enemyNormMult)}</td></tr>
                  <tr><td>中核を奪取（1層）</td><td>{computeEnemyCaptureCost(1, claimCost, enemyCoreMult)}</td></tr>
                </tbody>
              </table>
              <h4>中核から空き地までの距離とコスト</h4>
              {samples.length > 0 && <BoardExample rows={['C123','1123','2223','3333']}
                label="★ からの距離（マス数）。斜めも1マスと数えます。" />}
              {samples.length ? <div class="guide-distance">
                {samples.map(({ distance, cost }, i) => (
                  <span key={distance} style={{ background: ['#89e0ce', '#f8da91', '#f6a895'][i] }}>
                    {distance} マス<br /><b>{formatAp(cost)} AP</b>
                  </span>
                ))}
              </div> : <p>今季は距離による加算がありません。</p>}
              <BoardExample rows={['CAAA~~~E']} arrow={[3,0,6.5,0]}
                label="海越え奪取の距離例　★ 中核 → ● 自領沿岸（3マス）→ × 相手沿岸（4マス）で計7マス。" />
              <h4>包囲攻撃ボーナス</h4>
              {discounts.length ? discounts.map(({ tick, percent }) => (
                <Gauge key={tick} label={`${capture ? tick + ' Tick 経過' : '自動陥落なし・一律'}　割引 ${percent}%`}
                  value={percent} max={100} />
              )) : <p>{encDiscountPct ? '1 Tick で陥落するため段階割引は発生しません。' : '今季は割引なしです。'}</p>}
              <Details label="計算式・海越えの経路・割引の併用">
                <ul class="help-list">
                  <li><strong>塗り基本コスト（空き地・飛び地・勢力設立の1マス目）</strong>: {formatAp(claimCost)} AP</li>
                  {layersEnabled && <li><strong>重ね塗り</strong>: {formatAp(reinforceCost)} AP（中核距離ペナルティ対象外）</li>}
                  <li>
                    <strong>相手マスを奪う（上下左右・斜めの隣接、または同じ海域の沿岸同士が必要）</strong>: 占領地 <code>{formatCaptureFormula(enemyNormMult)}</code> ／ 中核 <code>{formatCaptureFormula(enemyCoreMult)}</code>（海越え沿岸奪取は飛び地扱い）
                  </li>
                  <li>
                    <strong>中核距離コスト（遠征ペナルティ）</strong>:{' '}
                    {coreRate > 0 ? (
                      <>
                        空き地では全同盟国、敵地では同じ戦争で対象勢力と交戦中の同盟国の中核も使えます。自勢力を含む最寄りの中核から上下左右・斜めに数えて <strong>{coreThreshold} マス</strong> を超えると、超えた分を {coreStep} マスごとに区切り、端数を切り上げます。
                        1区切りにつき {coreRate} AP を、空き地（飛び地を含む）は塗り基本コストに、敵地は奪取コストに加えます。例として、{coreExample.dist}マス先の空き地は {formatAp(coreExample.cost)} AP です。
                        海越え奪取では、同じ海域にある自領または支援可能な同盟国の沿岸のうち対象に最も近いマスを出発点とし、その最寄り中核から出発点までと、出発点から対象までの距離を合計します（同距離の候補が複数ある場合は合計が最小になるものを使います）。
                      </>
                    ) : (
                      <>現在は無効（中核距離による追加コストなし）です。</>
                    )}
                  </li>
                  <li>
                    <strong>包囲ボーナス（包囲した領土への攻撃割引）</strong>:{' '}
                    {encDiscountPct > 0 ? (
                      capture > 1 ? (
                        <>
                          交戦相手の中核を含まない領土のまとまりを包囲し、その中のマスを攻撃する場合、包囲 1 Tick 後から最大{' '}
                          <strong>-{encDiscountPct}%</strong> まで段階的に消費コストが軽減されます（設定 Tick 数 - 1 で按分・四捨五入・最小 1 AP。包囲直後の 0 Tick 時は 0%。複数選択・自動塗り時は対象マスの AP 合計に適用）。
                        </>
                      ) : capture === 1 ? (
                        <>
                          1 Tick で即陥落する設定のため、段階割引（1 Tick 後から適用）は発動前に陥落します。
                        </>
                      ) : (
                        <>
                          交戦相手の中核を含まない領土のまとまりを包囲し、その中のマスを攻撃する場合、消費コストが{' '}
                          <strong>-{encDiscountPct}%</strong> されます（包囲陥落無効時は一律適用・四捨五入・最小 1 AP。複数選択・自動塗り時は対象マスの AP 合計に適用）。
                        </>
                      )
                    ) : (
                      <>現在は無効（包囲による攻撃コスト割引なし）です。</>
                    )}
                  </li>
                </ul>
              </Details>
            </div>
          );
        })()}
      </div>
      <div class="help-section">
        <h3 id="guide-points-develop">勢力ポイント・開発・APチャージ</h3>
        <p>{maxDev <= 1 ? '今季は開発が無効です。' : `開発できるのは自勢力の中核だけです。開発度が上限（${maxDev}）に達したら、別の中核を選びましょう。`}</p>
        <p>勢力は定期決算（{settlement} Tick ごと）で、中核マスの産出から占領地の維持費と保護国移転を差し引いた勢力ポイントを得ます。残高がマイナスになると、0 以上に戻るまで AP 補充量が半分（端数切り捨て）になります。</p>
        <table>
          <thead><tr><th>開発度</th><th>中核1マスの決算産出</th>{maxDev > 1 && <th>次の開発</th>}</tr></thead>
          <tbody>{Array.from({ length: maxDev }, (_, i) => i + 1).map(dev => (
            <tr key={dev}><td>{dev}</td><td>{computeCellTickIncome(true, dev, rulesCfg?.dev1_core_point_income)} {unit}</td>
              {maxDev > 1 && <td>{dev === maxDev ? '上限' : computeDevelopApCost(dev, costCfg).toLocaleString('ja-JP') + ' AP'}</td>}
            </tr>
          ))}</tbody>
        </table>
        <p>占領地1マスの基本維持費は決算ごとに {rulesCfg?.occupied_base_upkeep ?? DEFAULT_OCCUPIED_BASE_UPKEEP} {unit} です（自国港が使えない場合や戦争相手の旧中核履歴が残る場合は2倍、重複時は4倍）。</p>
        <ol class="help-list">
          {maxDev > 1 && <li><strong>開発（産出強化）</strong>: 下部バーの<strong>「開発」</strong>で自勢力の中核マスを{isTouchUi ? 'タップ' : 'クリック'}すると、AP消費で開発度+1（敵に奪われると1に戻ります）。</li>}
          <li><strong>自動APチャージ</strong>は勢力主・副主が「ポイント」タブで設定できます。初期設定はオフです。オンにするとログアウト中も、AP補充対象Tickの自動塗り前（決算・通常AP補充後）に判定し、自動塗りがオンならチャージ分をそのTickで即時利用します。開幕Tick 0・最終凍結Tickは対象外です。待機が終わり、費用を引いて温存額以上が残れば1回発動します。実配布が0ならポイントを消費しません。温存額は自動発動にのみ適用します。</li>
          <li><strong>ポイント確認・APチャージ</strong>: 自勢力名 →「勢力管理」→<strong>「ポイント」</strong>タブで決算内訳を確認できます。勢力主・副主が<strong>「APチャージ」</strong>を実行すると、{chargeCost} {unit} で {chargeTicks} Tick分の抽選総APを均等配布します。{cooldown ? `待機期間は${cooldown} Tickです。` : '待機期間はありません。'}</li>
          <li><strong>送金・要求</strong>: 同タブ下部から他勢力へポイントを送ったり要求したりできます。</li>
        </ol>
        {maxDev > 1 && <img class={isTouchUi ? 'guide-diagram guide-diagram-touch' : 'guide-diagram'} src={isTouchUi ? developBarTouch : developBar} alt={isTouchUi ? 'スマホの下部操作バーで「開発」モードを選んだ状態' : '右下の操作バーで「開発」モードを選んだ状態'} loading="lazy" />}
        <img class={isTouchUi ? 'guide-diagram guide-diagram-touch' : 'guide-diagram'} src={isTouchUi ? pointsTabTouch : pointsTab} alt={isTouchUi ? 'スマホの勢力管理モーダルの「ポイント」タブ（決算内訳・APチャージ・送金/要求）' : '勢力管理モーダルの「ポイント」タブ（決算内訳・APチャージ・送金/要求）'} loading="lazy" />
      </div>
    </>
  );
}
