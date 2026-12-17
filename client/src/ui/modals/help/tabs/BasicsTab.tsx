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
        <h3 id="guide-basics-start">勢力図とは？</h3>
        <p>
          期間限定シーズン制のドット絵＆オンライン陣取りゲームです。勢力を作って領土を広げたり、256色のカラーで自勢力を彩りながらランキング上位を目指します。
        </p>
        <Flow steps={['① ログイン', '② 設立・参加', '③ 領土を広げる', '④ 防衛・外交・アート']} />
        <div class="help-subtabs" role="group" aria-label="画面例の端末">
          <button class="btn btn-sm" aria-pressed={!touch} onClick={() => setTouch(false)}>PC</button>
          <button class="btn btn-sm" aria-pressed={touch} onClick={() => setTouch(true)}>スマホ・タブレット</button>
        </div>
        {touch
          ? <HelpScreenshot src={phone} width={390} height={800} alt="スマホの開始画面" marks={[
              [42, 20, '案内の「ログイン / 登録」か上部のメニューから開始'],
              [55, 45, '砂色の陸地をタップしてマス情報を確認'],
              [55, 80, '下のパネルで塗り方を選択'],
            ]} />
          : <HelpScreenshot src={pc} width={1100} height={760} alt="PCの開始画面" marks={[
              [68, 8, '上部の「ログイン / 登録」から開始'],
              [50, 48, '砂色の陸地を選んで左下のマス情報を確認'],
              [89, 24, 'ミニマップで現在位置を確認'],
              [66, 84, '右下のパネルで塗り方を選択'],
            ]} />}
        <p style={{ marginTop: '6px' }}>
          シーズンは{rulesCfg?.season_months ?? 1}か月ごとに開幕します。次の開幕の24時間前に終了し、凍結・結果発表と次期の準備が12時間ずつ続きます。開催中は定期ターン（<strong>Tick</strong>：現在 <strong>{tickFmt.everyLabel}</strong>）ごとに AP（行動ポイント）補充・自然中核化・自動塗りが進みます。用語の意味が分からないときは「<strong>用語集</strong>」タブを確認してください。
        </p>
      </div>
      <div class="help-section">
        <h3>はじめかた（4ステップ）</h3>
        <HelpComparison>
          <div><strong>新しく設立する</strong><p>砂色の空き地を選択 → 勢力を設立 → 最初の1マスを取得</p></div>
          <div><strong>仲間に加わる</strong><p>勢力の領土を選択 → 参加、または申請して承認を待つ</p></div>
        </HelpComparison>
        <p>参加できたら「塗る」で自分の勢力に接する空き地を選び、消費APを確認して実行しましょう。</p>
        <PaintDemo touch={touch} />
        <Details label="設立の制限とマスの記録">
          <ol class="help-list">
            <li>
              <strong>ログイン / 新規登録</strong>: PC は画面右上、スマホは上部「<code>☰ メニュー</code>」内（または画面上部のガイドバナー）にある「ログイン / 登録」ボタンからアカウントを作成します。
            </li>
            <li>
              <strong>勢力を設立または参加</strong>: 既存勢力のマスを選んで参加・参加申請するか、マップ上の空き地（陸地）を選択して新しい勢力を設立します（設立時に最初の1マス目が塗り基本コストで塗られ、初期中核枠があれば即座に<strong>中核マス</strong>（勢力の本拠となる重要な領土）になります。他勢力の旧中核履歴が残っている空き地には設立できません）。
            </li>
            <li>
              <strong>領土を広げる</strong>: 最初の1マス目を起点に陸地（砂色）のマスを塗って領土を広げます。隣接しない空き地も飛び地として塗れますが、初期中核の対象外となり最寄り中核からの距離に応じた中核距離コストが掛かります（他勢力のマスは自勢力マスと上下左右・斜めで隣接するか、同じ海域に面した沿岸同士であることが奪取の条件です）。
            </li>
            <li>
              <strong>領土拡大・防衛・アート制作</strong>: 隣接マスを広げたり、重ね塗りで防衛力を高めたり、AP消費なしの<strong>マス色変更</strong>でドット絵を描けます。空き地の取得や別勢力からの奪取では、現在勢力で最初に塗ったプレイヤーがマス情報に記録され、ランキングの「プレイヤー」タブで保有マス数順位を確認できます（同勢力の重ね塗り・色変更では記録は変わりません）。
            </li>
          </ol>
        </Details>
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
            <li><strong>中核/同化</strong>: 中核マス（金）・同化進行中の占領地（水色）・未同化の占領地（暗色）・旧中核履歴（紫）を確認できます。</li>
            <li><strong>外交</strong>では自勢力（緑）・同盟国（青）・交戦中（赤）・その他（灰）を区別できます。</li>
            <li><strong>同盟</strong>では加盟国を同盟色で、未加盟勢力を暗い勢力色で表示します。</li>
            <li><strong>表示項目・サウンド切替</strong>: 同じ「設定 ▾」メニューから「中核マスの印」「勢力名のマップ表示」「ズーム時のグリッド線」「ミニマップ表示」「効果音 ON/OFF」を切り替えられます。</li>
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
      </div>
    </>
  );
}
