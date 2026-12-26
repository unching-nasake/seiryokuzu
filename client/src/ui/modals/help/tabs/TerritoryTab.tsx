import { BoardExample } from '../HelpBoard';
import { HelpComparison } from '../HelpComparison';
import { Details, Flow } from '../HelpSection';
import { siege } from '../helpExamples';
import { computeEnemyCaptureCost } from '../../../../shared/multiPaint';
import {
  DEFAULT_ASSIMILATION_MAX_DISTANCE,
  DEFAULT_MAX_DEVELOPMENT,
  DEFAULT_SUPPLY_CUT_ABANDON_TICKS,
  DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  DEFAULT_INITIAL_CORE_QUOTA,
  MAX_LAYERS,
  type SeasonStatus,
} from '../../../../shared/protocol';
import { formatHelpTickInterval } from '../helpExamples';
import abandonButton from '../images/abandon-button.jpg';
import abandonButtonTouch from '../images/abandon-button-touch.jpg';
import abandonEditor from '../images/abandon-editor.jpg';
import abandonEditorTouch from '../images/abandon-editor-touch.jpg';
import { useCompactViewport } from '../../../useCompactViewport';

export function TerritoryTab({ season }: { season: SeasonStatus }) {
  const { isTouchUi } = useCompactViewport();
  const costCfg = season.cost_config;
  const rulesCfg = season.game_rules;
  const tickMin = Math.max(1, rulesCfg?.tick_interval_minutes ?? 5);
  const tickFmt = formatHelpTickInterval(tickMin);
  const assimilationReq = rulesCfg?.assimilation_required_ticks ?? 10;
  const enemyNormMult = costCfg?.enemy_normal_multiplier ?? 1;
  const enemyCoreMult = costCfg?.enemy_core_multiplier ?? 1.5;
  const maxLayers = rulesCfg?.max_layers ?? MAX_LAYERS;
  const landLimit = rulesCfg?.assimilation_max_distance ?? DEFAULT_ASSIMILATION_MAX_DISTANCE;
  const seaLimit = rulesCfg?.overseas_assimilation_max_distance ?? 50;
  const ttl = rulesCfg?.old_core_ttl_ticks ?? 10;
  const capture = rulesCfg?.encirclement_capture_ticks ?? DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS;
  const abandon = rulesCfg?.supply_cut_abandon_ticks ?? DEFAULT_SUPPLY_CUT_ABANDON_TICKS;
  const maxDev = rulesCfg?.max_development ?? DEFAULT_MAX_DEVELOPMENT;
  const quota = rulesCfg?.initial_core_quota ?? DEFAULT_INITIAL_CORE_QUOTA;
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
              <strong>占領地（非中核マス）</strong>: まだ中核になっていない通常の自勢力マスです。{capture > 0 && '中核から孤立して敵に囲まれると包囲陥落の対象になります。'}条件を満たして維持すると自然中核化（同化）で中核マスへ昇格します。
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-territory-layers">重ね塗り（防御強化）</h3>
        <p>上限に達したマスはそれ以上強化できません。別のマスを選び、色だけを変える場合は「マス色変更」を使います。</p>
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
        <p>{maxDev > 1 ? '占領地はまだ開発できません。中核化の条件を満たして待つか、すでに中核になっている自領を選びましょう。' : '今季は中核化しても開発はできません。'}</p>
        <p>初期中核枠は {quota} マス。{quota ? '枠が残り、旧中核履歴の制限がなければ、中核に接する空き地の取得で即時昇格します。' : '今季は初期中核枠がありません。'}</p>
        {quota > 0 && <HelpComparison>
          <BoardExample rows={['.C+..']} label="＋ は隣接する空き地。枠があれば初期中核の候補。" />
          <BoardExample rows={['.C..A']} label="飛び地を直接塗っても初期中核にはなりません。" />
        </HelpComparison>}
        {ttl > 0 && <p>陸続きでも海越えでも、旧中核履歴が消えた次のTickから条件を満たすと1ずつ数えます。待機中も発進港や補給線として使えます。</p>}
        <Flow steps={[landLimit ? `中核から${landLimit}マス以内で陸続き` : '中核と陸続き（距離制限なし）', assimilationReq + ' Tick 維持', '● が ★ に昇格']} />
        <h4>海越え自然中核化</h4>
        <BoardExample rows={['..~~~..','CP~~~A.','..~~~..']} arrow={[1.5,1,4.5,1]}
          label="★ とつながる発進港から同じ海域を挟んだ飛び地の ● が候補。沿岸は上下左右で海に接する陸地です。" />
        <p>発進港も対岸の対象マスも、上下左右のどこかで同じ海域に接している必要があります。斜めに海があるだけでは沿岸になりません。</p>
        <p>距離は、発進港とつながる中核から、対岸の対象マスまでを測ります。{seaLimit ? `上限は${seaLimit}マスです。` : '距離制限はありません。'}条件を {assimilationReq} Tick 維持すると中核になります。</p>
        <h4>旧中核の復活</h4>
        {ttl > 0 ? (
          <>
            <h4>履歴が満了し、その後も同化条件を満たし続ける場合</h4>
            <Flow steps={[
              '中核喪失 0 Tick',
              '履歴消滅 ' + ttl + ' Tick',
              ...(assimilationReq > 1 ? ['同化開始 ' + (ttl + 1) + ' Tick'] : []),
              '新しい中核 ' + (ttl + assimilationReq) + ' Tick',
            ]} />
            <Flow steps={['中核を失う', '履歴が残る間に奪還', '即時復活']} />
            <p>履歴は最長 {ttl} Tick 残ります。元の勢力が滅亡すると期限前でも消えます。</p>
          </>
        ) : <p>旧中核履歴は無効です。</p>}
        <Details label="細かな昇格・同化・履歴ルール">
          <ul class="help-list">
            {quota > 0 && (
              <li>
                <strong>初期中核枠</strong>: 中核がないときは最初の空き地、その後は中核に隣接する空き地を塗ると即座に中核になります。塗って増えた中核から上下左右・斜めにつながる自勢力の占領地も、残り枠の範囲で中核になります。敵地の奪取、中核に接しない空き地や飛び地、第三勢力の旧中核履歴が残るマスは即時昇格の対象外です。
              </li>
            )}
            <li>
              <strong>自然中核化（同化）</strong>:{' '}
              {landLimit === 0 ? (
                <>自勢力の中核マスと陸続き（上下左右・斜め）に繋がっている旧中核履歴のない占領地で進行し、接続を維持したまま連続{' '}</>
              ) : (
                <>
                  自勢力の中核マスから陸続き（上下左右・斜め）で{' '}
                  <strong>{landLimit} マス以内</strong>
                  の旧中核履歴のない占領地で進行し、範囲と接続を維持したまま連続{' '}
                </>
              )}
              <strong>
                {assimilationReq} Tick（{tickFmt.everyLabel}・合計{assimilationReq * tickMin}分）
              </strong>{' '}
              経過すると中核に昇格します（接続が切れるか範囲外になるとリセット）。
            </li>
            <li>
              <strong>海越え自然中核化</strong>: 自領の沿岸のうち、中核そのものか、中核と陸続き（8近傍）のマスが発進港になります（中核から発進港までの距離に制限はありません）。同じ海域に面し、発進港と陸続きでない自領の占領地（同じ大陸・島の飛び地を含む）が対象です。発進港を失うか中核との接続が切れると進行はリセットされます。
            </li>
            <li>
              <strong>旧中核履歴</strong>:{' '}
              {ttl > 0 ? (
                <>
                  奪還時に自勢力の履歴が残っていれば、初期中核枠を使わずに中核が復活します。履歴が消えた次のTickから自然中核化のカウントが始まります。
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
        <p>海は塗れません。陸地を選び、補給の届く自領から縦・横・斜めに1マスずつ広げてください。補給が途切れたら中核まで自領をつなぎ直すか、同じ海域に発進港（中核と陸続きの自領沿岸）を確保しましょう。</p>
        <p>中核を含まない一続きの自領について、周囲の陸地がすべて<strong>同一の敵勢力</strong>または<strong>同じ戦役で共同参戦している敵同盟</strong>（×）に塞がれ、海上補給もなければ包囲成立です。</p>
        <HelpComparison>
          <BoardExample rows={siege.closed} label="成立　● の周囲8マスすべてが敵領" />
          <BoardExample rows={siege.gap} label="不成立　左上の1マスが空き地" />
          <BoardExample rows={siege.isolated} label="成立　沿岸でも同じ海域に発進港がない" />
          <BoardExample rows={siege.supplied} label="不成立　対岸の ★ から海上補給が届く" />
        </HelpComparison>
        <BoardExample rows={siege.core} label="不成立　★ を含む塊は包囲されません。" />
        <Flow steps={['補給なし', '敵が完全包囲', capture ? capture + ' Tickで敵領へ' : '自動陥落なし']} />
        <Flow steps={['補給なし', '包囲不成立', abandon ? abandon + ' Tickで空き地へ' : '自動消滅なし']} />
        <p>独立した複数の敵が混在する場合は包囲不成立です。包囲と補給切れの経過Tickは共有されます。</p>
        <p>宗主国と保護国が同じ戦役で共同参戦している場合、いずれか1勢力の支援集合に周囲の全敵勢力が含まれていれば包囲成立です（宗主国がいない状態で、保護国と宗主国の同盟国のみが囲む場合は不成立）。</p>
        <ul class="help-list" style={{ marginTop: '6px' }}>
          <li><strong>飛び地塗り禁止</strong>: 空き地を塗るには補給の届く自領への8近傍隣接、または自勢力の中核連結港と同じ海域への海上補給が必要です（新規勢力設立時の最初の1マス目のみ例外）。</li>
          <li><strong>孤立地の拡張と合流</strong>: 補給のない自領だけを起点には拡張できません（別途、中核からの陸路または発進港からの海上補給が届けば可）。経過Tickの異なる孤立地がつながると最も長い経過Tickに統一されます。</li>
          <li><strong>開発度と勢力ポイント</strong>: {maxDev > 1 ? `開発度は1〜${maxDev}で、自勢力の中核マスのみ開発・産出できます（敵に奪われると開発度1に戻ります）。` : '開発度は1で固定され、中核マスだけが産出します。'}占領地は決算ごとに中核距離に応じた維持費がかかり、自国港が使えない場合や戦争相手の旧中核履歴が残る場合は維持費が2倍（重複時は4倍）になります。</li>
          <li><strong>占領地の放棄</strong>: 勢力主・副主は、中核・完全包囲中を除く占領地を一括放棄して空き地にできます（旧中核履歴は元の有効期限まで維持されます）。</li>
        </ul>
        <Details label="陥落先と攻撃割引の補足">
          <ul class="help-list">
            <li>
              <strong>包囲による領土陥落</strong>:{' '}
              {capture > 0 ? (
                <>
                  陥落時は、最も多く接している敵勢力の領土になります（包囲状況はマス情報パネルで確認できます
                  {(costCfg?.encirclement_attack_discount_pct ?? DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT) > 0 &&
                    capture > 1 &&
                    `。包囲中の敵領土への攻撃は 1 Tick 後から最大 -${costCfg?.encirclement_attack_discount_pct ?? DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT}% まで段階的に軽減されます`}
                  ）。
                </>
              ) : (
                <>
                  現在は自動陥落無効です
                  {(costCfg?.encirclement_attack_discount_pct ?? DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT) > 0 &&
                    `。ただし包囲攻撃ボーナスは有効なため、包囲中の敵領土への攻撃はコスト -${costCfg?.encirclement_attack_discount_pct ?? DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT}% されます`}
                  。
                </>
              )}
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-territory-abandon">占領地の放棄</h3>
        <p>勢力主・副主は、不要な占領地（非中核マス）をまとめて放棄して空き地に戻せます。維持費を抑えたいときなどに使えます。</p>
        <ol class="help-list">
          <li>ヘッダーの自勢力名から「勢力管理」を開き、右上の<strong>「占領地を放棄」</strong>を押します（占領地がないときやタイムラプス再生中は押せません）。</li>
          <li>マップ上で放棄するマスを選びます。<strong>矩形選択</strong>{!isTouchUi && <>（<code>Alt+ドラッグ</code> で解除）</>}、<strong>マス選択</strong>、<strong>解除</strong>、<strong>移動</strong>{!isTouchUi && <>（<code>Space+ドラッグ</code> も可）</>}を使い分けます。</li>
          <li><strong>「見積もりを確認...」</strong>を押し、放棄対象マス数（中核・完全包囲中は除外）・維持費の変化・孤立警告を確認してから<strong>「放棄を実行する」</strong>を押します。</li>
        </ol>
        <img class={isTouchUi ? 'guide-diagram guide-diagram-touch' : 'guide-diagram'} src={isTouchUi ? abandonButtonTouch : abandonButton} alt={isTouchUi ? 'スマホの勢力管理モーダル右上の「占領地を放棄」ボタン' : '勢力管理モーダル右上の「占領地を放棄」ボタン'} loading="lazy" />
        <img class={isTouchUi ? 'guide-diagram guide-diagram-touch' : 'guide-diagram'} src={isTouchUi ? abandonEditorTouch : abandonEditor} alt={isTouchUi ? 'スマホのマップ下部に表示される占領地放棄の範囲選択ツールバー' : 'マップ下部に表示される占領地放棄の範囲選択ツールバー'} loading="lazy" />
        <p class="help-note">放棄したマスに旧中核履歴が残っている場合は、元の有効期限まで維持されます。</p>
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
