import { PaintDemo } from '../HelpDemo';
import { HelpBoard } from '../HelpBoard';
import { IconBell, IconHistory, IconTrophy } from '../../../Icons';
import { useCompactViewport } from '../../../useCompactViewport';
import { HelpComparison } from '../HelpComparison';
import { HelpScreenshot } from '../HelpScreenshot';
import { Details, Flow } from '../HelpSection';
import pc from '../images/pc.jpg';
import phone from '../images/touch.jpg';
import { formatJstShortDateTime } from '../../../appHelpers';
import type { SeasonStatus } from '../../../../shared/protocol';
import { formatHelpTickInterval } from '../helpExamples';

export function BasicsTab({ season, confirmed }: { season: SeasonStatus; confirmed: boolean }) {
  const { isMobile, isTouchUi: touch } = useCompactViewport();
  const map = confirmed && season.map_params;
  const rulesCfg = season.game_rules;
  const tickMin = Math.max(1, rulesCfg?.tick_interval_minutes ?? 5);
  const tickFmt = formatHelpTickInterval(tickMin);
  return (
    <>
      <div class="help-section">
        <h3 id="guide-basics-start">最初の1マスを塗るまで</h3>
        <p>
          シーズン制のドット絵＆オンライン陣取りゲームです。勢力で領土を広げ、256色で彩りながら終了時点の領土数1位（優勝）を目指します。
        </p>
        {season.invite_required && <p>新規登録には招待コードが必要です。</p>}
        <Flow steps={['① ログイン / 登録', '② 勢力を作るか加わる', '③ 「塗る」で隣の空き地を取得']} />
        <p>設立は{rulesCfg?.old_core_ttl_ticks === 0 ? '砂色の空き地' : '旧中核履歴のない砂色の空き地'}を選びます。既存勢力は領土を選んで参加・申請できます。</p>
        <p>最初は自勢力の隣にある空き地がおすすめです。消費APを確認して塗りましょう。</p>
        {touch
          ? <HelpScreenshot src={phone} width={390} height={800} alt="スマホの開始画面" marks={[
              [43, 8, '「☰ メニュー」から勢力やランキングなどを開く'],
              [84, 92, '右下の「ログイン / 登録」から参加する'],
            ]} />
          : <HelpScreenshot src={pc} width={1100} height={760} alt="PCの開始画面" marks={[
              [71, 8, '上部の「ログイン / 登録」から参加する'],
              [94, 91, '右下からもログインできる'],
            ]} />}
        {touch
          ? <p>ログイン後、画面下の「塗る」を選びます。空き地をタップして消費APを確認し、同じマスをもう一度（または下部の実行ボタンを）タップすると確定します。</p>
          : <p>ログイン後、画面下の「塗る」を選びます。「確認操作」がONなら、空き地を選んで消費APを確認し、もう一度選ぶと確定します。</p>}
        <p>ランキング・ログ・タイムラプス・ヘルプは{isMobile ? '「☰ メニュー」' : '「その他 ▾」'}内にあります。観戦中は「地図のみ」で操作欄を隠せます（右下の「操作を表示」で戻せます）。</p>
        <p>金色の旗が自勢力です。表示切替は上部の「設定 ▾」から行えます。</p>
        {isMobile && <p>操作パネルは右上の赤い「×」で畳み、右下の「▲ 操作」で開き直せます。</p>}
        <PaintDemo touch={touch} />
        <Details label="設立時のAP・旧中核履歴・塗り記録">
          <ul class="help-list">
            <li>設立時は塗り基本コスト（{season.cost_config?.claim_cost ?? 1} AP）で最初の1マスを取得します。{rulesCfg?.initial_core_quota !== 0 && '初期中核枠があれば、その場で中核になります。'}</li>
            {rulesCfg?.old_core_ttl_ticks !== 0 && <li>旧中核履歴が残る空き地では設立できません。消えるまで待つか別の空き地を選んでください。</li>}
            <li>空き地の取得や敵地の奪取で、今の勢力で最初に塗った人が記録されます。同じ勢力の重ね塗りや色変更では変わりません。</li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-season">シーズンとTick</h3>
        <ul class="help-list">
          {confirmed && <li>現在の状態は{season.phase === 'active' ? '開催中' : season.phase === 'frozen' ? '凍結中' : '準備中'}です。</li>}
          {!!season.season_start_unix && <li>日程上の開幕（日本時間） {formatJstShortDateTime(season.season_start_unix)}</li>}
          {season.phase === 'active' && !!season.season_end_unix && <li>終了予定（日本時間） {formatJstShortDateTime(season.season_end_unix)}</li>}
          {season.phase !== 'active' && !!season.next_season_start_unix && <li>次の開幕予定（日本時間） {formatJstShortDateTime(season.next_season_start_unix)}</li>}
        </ul>
        <p>準備中と終了後は閲覧のみです。次のシーズンが開幕すると塗れるようになります。</p>
        <p>定期ターンを<strong>Tick</strong>と呼びます（{rulesCfg ? '現在' : '標準例'} {tickFmt.everyLabel}）。AP補充と自動塗りが実行されます。</p>
        <Details label="自動開催の流れ・日程ルール">
          <p>通常の自動開催は、次の順で切り替わります。</p>
          <Flow steps={['開幕24時間前に前季終了・凍結', '12時間前に準備開始', '開幕と同時に開催']} />
          <p>初回の準備、手動での開催・凍結固定、Tick上限による早期凍結では期間が異なることがあります。</p>
          {rulesCfg && <p>通常の開幕日程は日本時間で{Math.floor(rulesCfg.season_origin_month / 100)}年{rulesCfg.season_origin_month % 100}月を起点に、
            {rulesCfg.season_months}か月ごとの{rulesCfg.season_start_day}日
            {String(rulesCfg.season_start_hour).padStart(2, '0')}時{String(rulesCfg.season_start_minute).padStart(2, '0')}分です（該当日がない月は月末）。
            終了Tickの上限は{season.max_ticks || rulesCfg.max_ticks}{rulesCfg.max_ticks_auto != null && (rulesCfg.max_ticks_auto ? '（自動算出）' : '（手動設定）')}です。暦上の終了日時が先なら、その時点で凍結します。</p>}
        </Details>
      </div>
      <div class="help-section">
        <h3>表示モードとマップ設定（上部「設定 ▾」）</h3>
        <HelpComparison>
          <div><strong>標準</strong>　自由に描いた色を表示<HelpBoard rows={['.AYA.','AYYYA','.AYA.']} label="黄色の模様" /></div>
          <div><strong>勢力色</strong>　所属ごとに色を統一<HelpBoard rows={['.AAA.','AAAAA','.AAA.']} label="同じ領土がすべて水色" /></div>
        </HelpComparison>
        <p>標準・勢力色表示では、勢力名の色で関係がわかります（交戦中: 赤 / 同盟国: 青 / 停戦中: オレンジ / 宗主国: 紫 / 保護国: 水色 / その他: 白）。</p>
        {map && <Details label="盤面サイズと地形の生成設定">
          <p>盤面は横{season.board_width} × 縦{season.board_height}マスです。地形生成の目標は陸地が全体の{map.land_ratio_pct}%、大陸が陸地の{map.continent_ratio_pct}%です。実際の割合は異なる場合があります。</p>
          <p>島は{map.continent_ratio_pct >= 100 ? '生成なし' : map.max_island_count == null ? '個数制限なし' : `最大${map.max_island_count}個`}、
            湖は{map.max_lake_count === 0 ? '生成なし' : map.max_lake_count == null ? '個数制限なし' : `最大${map.max_lake_count}個`}です。
            {map.max_lake_count !== 0 && map.max_lake_area_pct != null && `湖1つの最大面積は、その湖を埋め戻したときの陸塊面積の${map.max_lake_area_pct}%です。例えば埋め戻した陸塊が1,000マスなら最大${map.max_lake_area_pct * 10}マスです。`}</p>
        </Details>}
        <Details label="全表示モード・PNG保存・設定項目">
          <ul class="help-list">
            <li><strong>標準</strong>: ドット絵の色をそのまま表示します。</li>
            <li><strong>勢力色</strong>: 各勢力の代表色で統一して表示します。</li>
            <li><strong>重ね塗り層数</strong>: 防御力の高さをヒートマップで表示します。</li>
            <li><strong>開発度</strong>: ポイント産出倍率をヒートマップで表示します。</li>
            <li><strong>中核/同化</strong>: 中核（金）・同化中（水色）・未同化（暗色）・旧中核履歴（紫）を表示します。</li>
            <li><strong>同盟</strong>: 加盟国を同盟色、未加盟勢力を灰色で表示します。</li>
            <li><strong>保護国</strong>: 宗主国（実色）と保護国（斜線）を接続線付きで表示します。</li>
            <li><strong>外交</strong>（勢力参加時）: 自勢力（緑）・同盟（青）・宗主（紫）・保護（水）・停戦（黄）・交戦（赤）・その他（灰）で表示します。</li>
            <li><strong>盤面全体をPNGで保存</strong>: ライブ中の表示モードと勢力名を反映して全景を保存します（外交モードは勢力色）。強調・選択枠・ミニマップは含みません。</li>
            <li><strong>その他設定</strong>: 中核の印・勢力名・グリッド線・ミニマップ・盤面エフェクト・演出の強さ・効果音を切り替えられます。</li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3>タイムラプス・通知・ログなどの便利画面</h3>
        <ul class="help-list">
          <li>
            <IconHistory class="ui-icon-sm" /><strong>タイムラプス</strong>: 今期や過去シーズン{rulesCfg ? `（保存対象: ${rulesCfg.timelapse_retention ? `過去${rulesCfg.timelapse_retention}シーズン` : '全シーズン'}）` : ''}を Tick ごとに再生できます。「HTML保存」でオフライン再生も可能です。
          </li>
          <li>
            <IconBell class="ui-icon-sm" /><strong>通知センター</strong>: 開戦・停戦・割譲・申請・中核攻撃などの履歴確認や、ブラウザ通知 / Web Push 通知を切り替えられます。
          </li>
          <li>
            <IconTrophy class="ui-icon-sm" /><strong>ログ・ランキング・オンライン一覧</strong>: ログの座標から該当箇所へ移動でき、勢力名を選ぶと領土を点滅ハイライトできます。
          </li>
        </ul>
        <Details label="通知を受け取ってから戦況を振り返るまで">
          <ol>
            <li>ベルを開き、「要対応の通知」で申請や提案を確認します。</li>
            <li>「ログ」で攻撃座標へ移動し、地図の「外交」で交戦相手を確認します。{rulesCfg?.max_layers !== 1 && '「重ね塗り層数」で守りの薄い場所を探せます。'}</li>
            <li>「タイムラプス」で変化が起きた箇所を一時停止して確認します。{!touch && '左右キーで1コマずつ比較できます。'}</li>
          </ol>
        </Details>
      </div>
    </>
  );
}
