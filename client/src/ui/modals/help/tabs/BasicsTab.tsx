import { PaintDemo } from '../HelpDemo';
import { HelpBoard } from '../HelpBoard';
import { useState } from 'preact/hooks';
import { IconBell, IconHistory, IconTrophy } from '../../../Icons';
import { useCompactViewport } from '../../../useCompactViewport';
import { HelpComparison } from '../HelpComparison';
import { HelpScreenshot } from '../HelpScreenshot';
import { Details, Flow } from '../HelpSection';
import pc from '../images/pc.jpg';
import phone from '../images/touch.jpg';
import seasonDiagram from '../images/season.svg';
import type { SeasonStatus } from '../../../../shared/protocol';
import { formatHelpTickInterval } from '../helpExamples';

export function BasicsTab({ season }: { season: SeasonStatus }) {
  const { isTouchUi } = useCompactViewport();
  const [touch, setTouch] = useState(isTouchUi);
  const rulesCfg = season.game_rules;
  const tickMin = Math.max(1, rulesCfg?.tick_interval_minutes ?? 5);
  const tickFmt = formatHelpTickInterval(tickMin);
  return (
    <>
      <div class="help-section">
        <h3 id="guide-basics-start">最初の1マスを塗るまで</h3>
        <p>
          期間限定シーズン制のドット絵＆オンライン陣取りゲームです。勢力を作って領土を広げたり、256色のカラーで自勢力を彩りながらランキング上位を目指します。シーズン終了時点で領土数が最も多い勢力（ランキング1位）が優勝です。
        </p>
        <Flow steps={['① ログイン / 登録', '② 勢力を作るか加わる', '③ 「塗る」で隣の空き地を取得']} />
        <p>砂色の空き地を選ぶと勢力を設立できます。既存の勢力に加わるには、その領土を選んで参加するか、申請して承認を待ちます。</p>
        <p>塗る場所は自勢力の領土に接する空き地がおすすめです。消費AP（行動ポイント）を確認して実行しましょう。</p>
        <div class="help-subtabs" role="group" aria-label="画面例の端末">
          <button class="btn btn-sm" aria-pressed={!touch} onClick={() => setTouch(false)}>PC</button>
          <button class="btn btn-sm" aria-pressed={touch} onClick={() => setTouch(true)}>スマホ・タブレット</button>
        </div>
        {touch
          ? <HelpScreenshot src={phone} width={390} height={800} alt="スマホの開始画面" marks={[
              [43, 8, '「☰ メニュー」から勢力や「その他」を開く'],
              [84, 92, '右下の「ログイン / 登録」から参加する'],
            ]} />
          : <HelpScreenshot src={pc} width={1100} height={760} alt="PCの開始画面" marks={[
              [71, 8, '上部の「ログイン / 登録」から参加する'],
              [94, 91, '右下からもログインできる'],
            ]} />}
        <p>画像はログイン前の画面です。勢力に所属したら、画面下で「塗る」を選びます。「確認操作」がONなら、空き地を一度選んで消費APを確認し、同じマスをもう一度選ぶと確定します。</p>
        <p>ランキング・ログ・タイムラプス・ヘルプは「その他 ▾」にあります。観戦中は「地図のみ」で操作欄を隠し、右下の「操作を表示」で戻せます。</p>
        <p>「勢力色へ」で各勢力の領土を確認し、「標準へ」でドット絵に戻ります。金色の旗は自勢力です。省略された勢力名は拡大すると全文を読めます。</p>
        {touch && <p>操作パネルは右上の赤い「×」で畳み、右下の「▲ 操作」で開き直せます。</p>}
        <PaintDemo touch={touch} />
        <Details label="設立時のAP・旧中核履歴・塗り記録">
          <ul class="help-list">
            <li>設立時は塗り基本コスト（{season.cost_config?.claim_cost ?? 1} AP）で最初の1マスを取得します。初期中核枠があれば、その場で中核になります。</li>
            <li>他勢力の旧中核履歴が残る空き地には設立できません。</li>
            <li>空き地の取得や敵地の奪取で、今の勢力で最初に塗った人が記録されます。同じ勢力の人が重ね塗りや色変更をしても記録は変わりません。</li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3>シーズンとTick</h3>
        <img class="guide-diagram" src={seasonDiagram} alt="シーズン進行の例（12時間準備・開催・12時間凍結）" loading="lazy" />
        <p>シーズンは{rulesCfg?.season_months ?? 1}か月ごとに開幕します。次の開幕の24時間前に終了し、凍結・結果発表と次期の準備が12時間ずつ続きます。</p>
        <p>ゲーム内の定期ターンを<strong>Tick</strong>と呼びます（現在 {tickFmt.everyLabel}）。通常のTickではAPを補充し、その後に自動塗りを実行します。詳しい条件は「AP・コスト」、言葉の意味は「用語集」で確認できます。</p>
      </div>
      <div class="help-section">
        <h3>表示モードとマップ設定（上部「設定 ▾」）</h3>
        <p>同じ領土でも、目的に合わせて見え方を変えられます。</p>
        <HelpComparison>
          <div><strong>標準</strong>　自由に描いた色を表示<HelpBoard rows={['.AYA.','AYYYA','.AYA.']} label="黄色の模様" /></div>
          <div><strong>勢力色</strong>　所属ごとに色を統一<HelpBoard rows={['.AAA.','AAAAA','.AAA.']} label="同じ領土がすべて水色" /></div>
        </HelpComparison>
        <Details label="全表示モードと設定項目">
          <ul class="help-list">
            <li><strong>標準</strong>: 各マスに塗られたドット絵の色をそのまま表示します。</li>
            <li><strong>勢力色</strong>: 各勢力の代表色で統一して表示し、勢力図を見やすくします。</li>
            <li><strong>重ね塗り層数</strong>: 重ね塗り（防御力）の高さをヒートマップで表示します。</li>
            <li><strong>開発度</strong>: マスの開発度（ポイント産出倍率）をヒートマップで表示します。</li>
            <li><strong>中核/同化</strong>: 中核マス（金）・同化進行中の占領地（水色）・未同化の占領地（暗色）・旧中核履歴（紫）を確認できます。</li>
            <li><strong>同盟</strong>では加盟国を同盟色で、未加盟勢力を灰色で表示します。</li>
            <li><strong>保護国</strong>: 宗主国（実色）と保護国（宗主色の斜線）の関係を接続線・ラベル付きで表示します。</li>
            <li><strong>外交</strong>（勢力参加時のみ）では自勢力（緑）・同盟国（青）・宗主（紫）・保護（水）・停戦中（黄）・交戦中（赤）・その他（灰）を区別できます。</li>
            <li><strong>表示項目・サウンド切替</strong>: 同じ「設定 ▾」メニューから「中核マスの印」「勢力名のマップ表示」「ズーム時のグリッド線」「ミニマップ表示」「盤面エフェクト ON/OFF」「演出の強さ（軽量・標準・豪華）」「効果音 ON/OFF」を切り替えられます。</li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3>タイムラプス・通知・ログなどの便利画面</h3>
        <ul class="help-list">
          <li>
            <IconHistory class="ui-icon-sm" /><strong>タイムラプス</strong>: 観戦中でも、今期と保存済みの過去シーズンを選んで各 Tick の勢力図とランキングを再生できます。「HTML保存」で選んだ1シーズンをオフラインで再生できます。
          </li>
          <li>
            <IconBell class="ui-icon-sm" /><strong>通知センター</strong>: ベルアイコンから開戦・停戦・領土割譲・参加申請・中核攻撃などの通知履歴を確認でき、ブラウザ通知 / Web Push 通知を切り替えられます。
          </li>
          <li>
            <IconTrophy class="ui-icon-sm" /><strong>ログ・ランキング・オンライン一覧</strong>: ログの座標やハイライト範囲から該当箇所へ移動できます。ランキング・オンライン一覧・マス情報の勢力名を選ぶと、その勢力の領土を点滅ハイライトできます。
          </li>
        </ul>
        <Details label="通知を受け取ってから戦況を振り返るまで">
          <ol>
            <li>ベルを開き、「要対応の通知」で申請や提案を確認します。過去の通知は履歴のカテゴリを切り替えて探せます。</li>
            <li>「ログ」で攻撃を受けた座標を選びます。地図の「外交」で交戦相手を、「重ね塗り層数」で守りの薄い場所を確認します。</li>
            <li>「タイムラプス」でシーズンを選び、変化が起きたところで一時停止します。PCでは左右キーで1コマずつ比較できます。</li>
          </ol>
        </Details>
      </div>
    </>
  );
}
