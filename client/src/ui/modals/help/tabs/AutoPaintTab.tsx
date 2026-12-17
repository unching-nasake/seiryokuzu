import type { SeasonStatus } from '../../../../shared/protocol';
import { MAX_AUTO_PAINT_RECTS, MAX_AUTO_PAINT_CELLS, MAX_AUTO_PAINT_TOTAL_CELLS } from '../../../../shared/autoPaint';
import { Gauge } from '../Gauge';
import { BoardExample } from '../HelpBoard';
import { HelpComparison } from '../HelpComparison';
import { HelpDemo } from '../HelpDemo';
import { HelpScreenshot } from '../HelpScreenshot';
import { Details } from '../HelpSection';
import auto from '../images/auto.jpg';

export function AutoPaintTab({ season }: { season: SeasonStatus }) {
  const max = season.effective_max_ap ?? season.ap_config?.max_ap ?? 10000;
  const reserve = Math.floor(max / 4);
  const layers = season.game_rules?.max_layers ?? 10;
  return (
    <>
      <div class="help-section">
        <h3 id="guide-autopaint-settings">自動塗りの仕組みと上限</h3>
        <p>勢力で許可されていれば、下の「自動」から設定できます。毎 Tick のAP補充後に実行します。</p>
        <HelpComparison>
          <div><strong>通常</strong><p>拡大・侵攻・防衛の方針を選び、塗る場所を任せます。</p></div>
          <div><strong>範囲</strong><p>指定した範囲やマスだけを塗ります。完成後はAPを温存します。</p></div>
        </HelpComparison>
        <HelpScreenshot src={auto} alt="自動塗り設定の例" width={660} height={720} marks={[
          [79,32,'自動塗りを ON にする'],
          [45,40,'重ね塗りの上限を決める'],
          [43,46,'APの使い方を選ぶ'],
          [38,66,'対象モードと方針を選ぶ'],
          [80,87,'設定保存を押す'],
        ]} />
        <h4>保有 {max} AP のときの予算例</h4>
        <HelpComparison>
          <Gauge label={`割合消費 50% → 最大 ${Math.floor(max / 2)} AP`} value={Math.floor(max / 2)} max={max} />
          <Gauge label={`${reserve} AP 温存 → 最大 ${max - reserve} AP`} value={max - reserve} max={max} />
        </HelpComparison>
        <Details label="消費方式・優先順位・設定が初期化される条件">
          <ul class="help-list">
            <li>
              <strong>実行タイミングと1Tick上限</strong>　勢力方針で許可されている場合、毎 Tick の AP 補充後に設定した予算内で自動実行されます。既存の自領の色合わせは追加AP不要で、重ね塗り時も含めて1人あたり<strong>最大200マス</strong>です。残りの色合わせは次の Tick 以降に行います。
            </li>
            <li>
              <strong>ON/OFFとAP消費方式</strong>: 操作パネル右下の「自動」ボタン（稼働中は AP 表示の「自動」/「自動(範囲)」タグからも開けます）から設定します。4段階の割合消費（25%/50%/75%/100%）または指定APを残して余剰を使う「AP温存」モード、重ね塗り上限（ルール上限まで / 1層のみ / 指定層数まで）を選べます（脱退・追放・解散・滅亡・併合・分離独立時は OFF になり、範囲指定や方針も初期化されます）。
            </li>
            <li>
              <strong>拡張の優先順</strong>: 隣接拡張時は「中核の隣 → 中核と繋がる領土の塊の隣 → 飛び地の隣」の順で塗ります（未開戦勢力へ勝手に開戦しません）。
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3>通常モードの方針</h3>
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
            { text: '上限まで防御を強化。', rows: ['.222.','.2C2.','.222.'] },
          ]} /> : <p>重ね塗りの上限が1層のため防衛は動作しません。</p>}
        </HelpComparison>
        <BoardExample rows={['..EE.','.CAE.','.....']} label="侵攻　交戦相手の × だけを狙います。交戦相手がいなくなるとデフォルトに戻ります。" />
      </div>
      <div class="help-section">
        <h3>範囲モードとドット絵補助</h3>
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
              <strong>通常モード（方針）</strong>: 「デフォルト」は隣接空き地・戦争中の相手領土の拡大と重ね塗りを行い、隣接先がないときは同一海域の対岸沿岸へ海越え飛び地塗りも行います。「侵攻」は戦争中の相手領土のみ（複数交戦時は相手指定可・同一海域の対岸沿岸への海越え侵攻含む）を狙い、塗れる敵地がないときは AP を温存します（ただし戦争相手が0になると自動で「デフォルト」へ戻ります）。「防衛」は外周優先で重ね塗り（優先国境を指定可）を行いますが、重ね塗り上限が1層のみのときは動作しません。
            </li>
            <li>
              <strong>範囲モード</strong>: 指定した矩形（最大{MAX_AUTO_PAINT_RECTS}件・合計{MAX_AUTO_PAINT_TOTAL_CELLS.toLocaleString()}マスまで）および個別マス（最大{MAX_AUTO_PAINT_CELLS.toLocaleString()}件まで）のみを対象に隣接優先で塗ります（非隣接時は空き地の飛び地塗りや同一海域の沿岸からの海越え奪取に対応）。対象を塗り終えた後は指定外を塗らず AP を温存します。
            </li>
            <li>
              <strong>色指定・色合わせ・キャプチャ</strong>: 範囲・マスごとにパレットの色を個別に指定でき、色変更権限がある場合は指定色で自動塗り・既存自勢力マスの色合わせ（消費0 AP）も行われるため、ドット絵制作にも活用できます。範囲編集の「キャプチャ」ツールでは、矩形ドラッグや陸続き塊クリックで自勢力領土（重ね塗り層数は対象外）を取り込め、「現在色を含める / 範囲のみ(勢力色)」や「追加・上書き / 範囲内を置換」を切り替えられます。
            </li>
          </ul>
        </Details>
      </div>
    </>
  );
}
