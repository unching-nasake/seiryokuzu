import { MAX_LAYERS, type SeasonStatus } from '../../../../shared/protocol';
import { MAX_AUTO_PAINT_RECTS, MAX_AUTO_PAINT_CELLS, MAX_AUTO_PAINT_TOTAL_CELLS } from '../../../../shared/autoPaint';
import { Gauge } from '../Gauge';
import { BoardExample } from '../HelpBoard';
import { HelpComparison } from '../HelpComparison';
import { HelpDemo } from '../HelpDemo';
import { HelpScreenshot } from '../HelpScreenshot';
import { Details } from '../HelpSection';
import { useCompactViewport } from '../../../useCompactViewport';
import auto from '../images/auto.jpg';
import autoTouch from '../images/auto-touch.jpg';

export function AutoPaintTab({ season }: { season: SeasonStatus }) {
  const { isTouchUi } = useCompactViewport();
  const max = season.effective_max_ap ?? season.ap_config?.max_ap ?? 10000;
  const reserve = 100;
  const layers = season.game_rules?.max_layers ?? MAX_LAYERS;
  return (
    <>
      <div class="help-section">
        <h3 id="guide-autopaint-settings">自動塗りの仕組みと上限</h3>
        <p>勢力方針で許可されていれば、下の「自動」から設定できます。通常のTickでAPを補充した後、設定した予算内で塗ります。</p>
        <HelpComparison>
          <div><strong>通常</strong><p>拡大・侵攻・防衛の方針を選び、塗る場所を任せます。</p></div>
          <div><strong>範囲</strong><p>指定した範囲やマスだけを塗ります。完成後はAPを温存します。</p></div>
        </HelpComparison>
        {isTouchUi
          ? <HelpScreenshot src={autoTouch} alt="スマホの自動塗り設定の例" width={390} height={844} marks={[
              [70,30,'自動塗りを ON にする'],
              [76,39,layers > 1 ? '重ね塗りの上限を決める' : '今季は1層のみ'],
              [60,49,'温存するAPを入力する'],
              [55,65,'対象モードと方針を選ぶ'],
              [74,86,'設定保存を押す'],
            ]} />
          : <HelpScreenshot src={auto} alt="自動塗り設定の例" width={660} height={720} marks={[
              [79,34,'自動塗りを ON にする'],
              [47,42,layers > 1 ? '重ね塗りの上限を決める' : '今季は1層のみ'],
              [74,52,'温存するAPを入力する'],
              [49,66,'対象モードと方針を選ぶ'],
              [82,85,'設定保存を押す'],
            ]} />}
        <p>「侵攻」は交戦相手がいるときだけ表示されます。温存するAPの初期値は100です。補充後にこの額を超えた分だけを使います。停止するときも、OFFに切り替えて「設定保存」を押してください。</p>
        <h4>保有 {max} AP のときの予算例</h4>
        <Gauge label={`${reserve} AP 温存 → 最大 ${Math.max(0, max - reserve)} AP`} value={Math.max(0, max - reserve)} max={max} />
        <Details label="温存額・優先順位・設定が初期化される条件">
          <ul class="help-list">
            <li>
              <strong>ON/OFFとAP温存額</strong>: 操作パネル右下の「自動 ON / OFF」ボタン（稼働中は AP 表示の「自動」/「自動(範囲)」タグからも開けます）から設定します。温存額{layers > 1 && `、重ね塗り上限（最大${layers}層）`}を選べます（脱退・追放・解散・滅亡・併合・分離独立時は OFF になり、範囲指定や方針も初期化されます）。
            </li>
            <li>
              <strong>拡張の優先順</strong>: 隣接拡張時は「中核の隣 → 中核と繋がる領土の塊の隣 → 飛び地の隣」の順で塗ります（未開戦勢力へ勝手に開戦しません）。
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3>通常モードの方針</h3>
        <ul class="help-list">
          <li><strong>デフォルト</strong>: 隣の空き地や交戦相手の領土に広げます。{layers > 1 && '通常は、同盟国・宗主国・保護国を除く他勢力に接する自領だけを重ね塗りします。斜めの接触も含め、交戦相手との国境を優先します。対象の国境ができるまでは拡張を優先します。「同盟・保護国支援」がオフで、同盟国・宗主国・保護国だけに接し、海越えを含めて拡張先がない場合は、防衛と同じく外周から重ね塗りします。同盟未加入の宗主国・保護国も対象です。AP不足だけでは防衛に切り替えません。対象の国境ができた時点の残りAPは、平時は拡張に25％、重ね塗りに75％、戦時は拡張・侵攻と重ね塗りに半分ずつ配分します。拡張枠の端数は切り上げます。'}隣に拡張できないときは、同じ海域の対岸への拡張も試みます。</li>
          <li><strong>侵攻</strong>: 交戦相手の領土だけを狙い、同じ海域の対岸にも攻め込みます。複数の相手と交戦中なら相手を指定できます。塗れる敵地がなければAPを温存し、交戦相手がいなくなるとデフォルトに戻ります。</li>
          <li><strong>防衛</strong>: 外周から優先して重ね塗りします。優先する国境を指定できます。上限が1層の場合は動作しません。</li>
        </ul>
        <p>水色が自領、× は交戦中の相手、数字は層数です。盤面は動作例です。</p>
        <HelpComparison>
          <HelpDemo title="デフォルトの拡張例" frames={[
            { text: '★ の隣に空き地がある。', rows: ['.....','.C...','....~'] },
            { text: '中核に接する場所から拡張。', rows: ['.....','.CA..','....~'] },
            { text: '予算内でさらに拡張。', rows: ['.A...','.CA..','....~'] },
          ]} />
          {layers > 1 ? <HelpDemo title="防衛の例" frames={[
            { text: '外周の1層を確認。', rows: ['.111.','.1C1.','.111.'] },
            { text: '外周から重ね塗り。', rows: ['.221.','.1C1.','.111.'] },
            { text: '外周が2層に強化されました。', rows: ['.222.','.2C2.','.222.'] },
          ]} /> : <p>重ね塗りの上限が1層のため防衛は動作しません。</p>}
        </HelpComparison>
        <BoardExample rows={['..EE.','.CAE.','.....']} label="侵攻　交戦相手の × だけを狙います。交戦相手がいなくなるとデフォルトに戻ります。" />
      </div>
      <div class="help-section">
        <h3>範囲モードとドット絵補助</h3>
        <ol>
          <li>対象モードで「指定範囲・マスだけ」を選び、「マップ上で範囲・マスを選択」を押します。</li>
          <li>広い面は「矩形選択」で対角までドラッグし、細部は「マス選択」で足します。描きすぎたら「戻す」か「解除・削除」で直します。</li>
          <li>稼働させる場合は「ONで保存」を押します。「OFFのまま保存」では対象だけ準備できます。予算も見直す場合は「終了」で設定画面に戻ります。</li>
        </ol>
        <HelpComparison>
          <BoardExample rows={['.SSS.','.SSS.','.....']} label="矩形　長方形の中をまとめて指定（✓）" />
          <BoardExample rows={['..S..','.SSS.','..S..']} label="個別　必要なマスだけを指定（✓）" />
          <BoardExample rows={['..A..','.AAA.','..A..']} label="取り込み前　自勢力の領土をキャプチャ" />
          <BoardExample rows={['..S..','.SSS.','..S..']} label="取り込み後　同じ形を編集対象に追加" />
        </HelpComparison>
        <HelpDemo title="ドット絵の色合わせ" frames={[
          { text: '自領に描く形を決める。', rows: ['AAAAA','AAAAA','AAAAA'] },
          { text: '✓ の位置に黄色を指定。', rows: ['AASAA','ASSSA','AASAA'] },
          { text: '色変更権限があれば、色合わせで ◆ が完成。', rows: ['AAYAA','AYYYA','AAYAA'] },
        ]} />
        <Details label="対象の上限・色指定・キャプチャの設定">
          <ul class="help-list">
            <li>
              <strong>範囲モード</strong>: 矩形（最大{MAX_AUTO_PAINT_RECTS}件・合計{MAX_AUTO_PAINT_TOTAL_CELLS.toLocaleString()}マス）および個別マス（最大{MAX_AUTO_PAINT_CELLS.toLocaleString()}件）のみを隣接優先で塗り、完了後はAPを温存します。海越え奪取にも対応します。
            </li>
            <li>
              <strong>範囲モードの補給条件</strong>: 表示件数は補給判定前の候補数です。領土がある場合、空き地は補給済み自領の隣接か発進港と同じ海域の沿岸が必要です（無補給の内陸空き地・自領重ね塗りは不可）。
            </li>
            <li>
              <strong>色指定・色合わせ</strong>: 範囲・マスごとにパレットで色指定でき、権限があれば0 APで自領の色を合わせます。色合わせは1人1 Tick最大200マスです{layers > 1 && '（重ね塗りと同時の色変更も計上）'}。
            </li>
            <li>
              <strong>キャプチャ</strong>: 矩形をドラッグするか、陸続きの塊を{isTouchUi ? 'タップ' : 'クリック'}して自領を取り込みます。層数は取り込みません。「現在色を含める / 範囲のみ(勢力色)」と「追加・上書き / 範囲内を置換」を選べます。
            </li>
          </ul>
        </Details>
      </div>
    </>
  );
}
