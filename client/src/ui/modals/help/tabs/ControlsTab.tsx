import { HelpDemo, PaintDemo } from '../HelpDemo';
import { BoardExample } from '../HelpBoard';
import { HelpComparison } from '../HelpComparison';
import { HelpScreenshot } from '../HelpScreenshot';
import { Details } from '../HelpSection';
import palette from '../images/palette.jpg';
import map from '../images/pc.jpg';
import type { SeasonStatus } from '../../../../shared/protocol';
import { useState } from 'preact/hooks';
import { useCompactViewport } from '../../../useCompactViewport';
import { resolveMultiSelectMaxCells } from '../../../../shared/multiPaint';

export function ControlsTab({ season }: { season: SeasonStatus }) {
  const [controlPlatform, setControlPlatform] = useState<'pc' | 'touch' | null>(null);
  const { isTouchUi: isTouchDevice } = useCompactViewport();
  const activeControlPlatform: 'pc' | 'touch' =
    controlPlatform ?? (isTouchDevice ? 'touch' : 'pc');
  const maxMultiSelectCells = resolveMultiSelectMaxCells(season);
  const touch = activeControlPlatform === 'touch';
  const layers = season.game_rules?.max_layers ?? 10;
  return (
    <>
      <div class="help-subtabs" role="group" aria-label="操作ガイド表示切替">
        <button
          type="button"
          aria-pressed={activeControlPlatform === 'pc'}
          class={`btn btn-sm ${activeControlPlatform === 'pc' ? 'btn-primary' : ''}`}
          onClick={() => setControlPlatform('pc')}
        >
          PC
        </button>
        <button
          type="button"
          aria-pressed={activeControlPlatform === 'touch'}
          class={`btn btn-sm ${activeControlPlatform === 'touch' ? 'btn-primary' : ''}`}
          onClick={() => setControlPlatform('touch')}
        >
          スマホ・タブレット
        </button>
      </div>

      <div class="help-section" key={activeControlPlatform}>
        <h3>移動・塗り・複数選択</h3>
        <HelpComparison>
          <HelpDemo title="マップを移動" touch={touch} frames={[
            { text: touch ? '指を置く。' : '左ボタンを押す。', rows: ['...~~','.C..~','....~'], pointer: [1,1] },
            { text: '右へドラッグ。', rows: ['....~','..C..','.....'], pointer: [2,1] },
            { text: '見たい場所で離す。', rows: ['.....','...C.','.....'], pointer: [3,1] },
          ]} />
          <div><h4>拡大・縮小</h4>
            <BoardExample rows={['.....','..C..','.....']} label={touch ? '← 指を広げる → 拡大' : 'ホイールを回すか ＋ で拡大'} />
            <BoardExample rows={['.C.']} label={touch ? '→ 指を閉じる ← 縮小' : '逆に回すか － で縮小'} />
          </div>
          <PaintDemo touch={touch} />
          {layers > 1 ? <HelpDemo title="重ね塗り" touch={touch} frames={[
            { text: '自勢力の1層のマスを選ぶ。', rows: ['.....','.C1..','....~'], pointer: [2,1] },
            { text: '重ね塗りの消費APを確認。', rows: ['.....','.CS..','....~'], pointer: [2,1] },
            { text: '実行すると2層に増える。', rows: ['.....','.C2..','....~'] },
          ]} /> : <p>今季は1層が上限のため、重ね塗りはできません。</p>}
          <HelpDemo title="なぞり選択" touch={touch} frames={[
            { text: '複数選択 → マスを選ぶ。', rows: ['.....','.C...','....~'], pointer: [2,1] },
            { text: '塗りたい空き地をなぞる。', rows: ['.....','.CSS.','....~'], pointer: [3,1] },
            { text: '✓ と合計APを確認して実行。', rows: ['.....','.CSS.','...S~'], pointer: [3,2] },
            { text: '選んだマスが自領になる。', rows: ['.....','.CAA.','...A~'] },
          ]} />
          <HelpDemo title="矩形選択" touch={touch} frames={[
            { text: '複数選択 → 矩形を選ぶ。', rows: ['.....','.C...','....~'], pointer: [2,0] },
            { text: '始点から対角へドラッグ。', rows: ['..SS.','.CSS.','....~'], pointer: [3,1] },
            { text: '範囲と合計APを確認して実行。', rows: ['..SS.','.CSS.','..SS~'], pointer: [3,2] },
            { text: '長方形の領土が増える。', rows: ['..AA.','.CAA.','..AA~'] },
          ]} />
        </HelpComparison>
        <p>例では選択上限とAPに余裕があります。現在の選択上限は {maxMultiSelectCells} マスです。</p>
      </div>
      <div class="help-section">
        <h3 id="guide-controls-colors">マス色変更とスポイト</h3>
        <HelpScreenshot src={palette} width={352} height={390} alt="マス色変更のパレット"
          marks={[[48,17,'マス色変更を選択'],[44,57,'使いたい色を選ぶ'],[32,29,touch ? 'スポイトで色を拾う' : '右クリックや I キーでも取得可能']]} />
        <HelpComparison>
          <BoardExample rows={['.YA.','.AA.']} label="変更前　◆ の色をスポイトで取得" />
          <BoardExample rows={['.YA.','.AY.']} label="変更後　右下の自領に同じ色を適用" />
        </HelpComparison>
      </div>
      {activeControlPlatform === 'pc' ? (
        <>
          <div class="help-section">
            <h3>PC での操作</h3>
            <Details label="マウス操作の詳細">
              <ul class="help-list">
                <li><strong>マップ移動</strong>: マップ上を左ドラッグ</li>
                <li><strong>拡大 / 縮小</strong>: マウスホイール、または右下操作パネルの <code>＋</code> / <code>－</code> ボタン</li>
                <li><strong>マス・勢力の確認</strong>: カーソルを合わせると、対象マスがアクション色で光り、その勢力の領土全体が点滅ハイライトされます（マス情報の勢力名クリックでハイライト固定）。</li>
                <li><strong>アクション実行</strong>: マスを左クリック（デフォルトで「確認操作」がONになっており、クリック選択→再クリックまたは実行ボタンの2段階で実行されます。1クリックで即座に実行したい場合は下部操作パネルの「確認操作」をOFFにしてください）。</li>
                <li><strong>複数マス一括選択</strong>: 下部操作パネルの「複数選択」ボタン（または <code>B</code> キー）で複数選択バーに切り替え、最大{maxMultiSelectCells}マスをまとめて選択して合計消費APを確認してから一括塗り・一括色変更を実行できます。マス選択（なぞり選択/解除・選択済みマスの右クリック解除）・矩形選択（<code>Alt</code>+ドラッグで矩形解除）・塊選択（斜めを含む同一勢力の陸続きの領土を一括選択・解除）・移動ツール（<code>Space</code>長押しで一時移動）やマスごとの塗る色指定、さらに「目標層」指定（選んだマスがN層になるまで重ね塗りし、すでにN層以上のマスはスルー）が使え、「閉じる」ボタン（または <code>Esc</code> / <code>B</code> キー）で元の画面に戻ります。</li>
                <li><strong>塗る色の指定 &amp; スポイト</strong>: マス色変更権限がある場合、「塗る」モードや複数塗りでもパレットから塗る色を指定できます（勢力色以外の指定時は重ね塗りでも指定色で上書きされます）。マップ上の塗られた領土マスを右クリック（または <code>I</code> キー）すると、そのマスの色をスポイト取得できます（海域・空き地からは拾えません。なお複数選択中の選択済みマス右クリックは選択解除、自動塗り範囲編集中の右クリックは消しゴムになります）。</li>
              </ul>
            </Details>
          </div>
          <div class="help-section">
            <h3>キーボードショートカット (PC)</h3>
            <Details label="キー操作一覧">
              <p style={{ fontSize: '12px', color: 'var(--text-muted)', marginBottom: '6px' }}>
                画面・モーダル（同じキーでもう一度押すと閉じます）
              </p>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>E</kbd> / <kbd>D</kbd> / <kbd>R</kbd> / <kbd>L</kbd></td><td>勢力 / 情勢 / ランキング / ログ</td></tr>
                <tr><td><kbd>Shift+N</kbd> / <kbd>A</kbd> / <kbd>O</kbd> / <kbd>?</kbd></td><td>通知 / 自動塗り / オンライン一覧 / ヘルプ</td></tr>
                <tr><td><kbd>T</kbd></td><td>タイムラプス再生の開始 / 終了</td></tr>
              </tbody></table>
              <p style={{ fontSize: '12px', color: 'var(--text-muted)', margin: '8px 0 6px' }}>
                マップ表示・サウンド
              </p>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>1〜6</kbd></td><td>表示モード切替（1:標準 / 2:勢力色 / 3:重ね塗り層数 / 4:中核/同化 / 5:外交 / 6:同盟）</td></tr>
                <tr><td><kbd>N</kbd> / <kbd>G</kbd> / <kbd>K</kbd> / <kbd>Shift+M</kbd></td><td>勢力名表示 / グリッド線 / 中核マスの印 / ミニマップの ON/OFF</td></tr>
                <tr><td><kbd>Shift+S</kbd></td><td>効果音の ON/OFF 切替</td></tr>
              </tbody></table>
              <p style={{ fontSize: '12px', color: 'var(--text-muted)', margin: '8px 0 6px' }}>
                操作・カメラ
              </p>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>M</kbd> / <kbd>B</kbd> / <kbd>I</kbd> / <kbd>P</kbd></td><td>塗る・マス色変更切替 / 複数選択切替 / スポイト切替 / 塗る色パレット開閉</td></tr>
                <tr><td><kbd>C</kbd> / <kbd>Enter</kbd></td><td>確認操作の ON/OFF 切替 / 確認操作 ON 時の選択中マスを実行</td></tr>
                <tr><td><kbd>H</kbd> / <kbd>F</kbd>（または <kbd>0</kbd>）</td><td>自勢力へ移動 / 全体表示</td></tr>
                <tr><td><kbd>↑↓←→</kbd>（<kbd>Shift</kbd>併用で高速移動） / <kbd>+</kbd> <kbd>=</kbd> <kbd>;</kbd> <kbd>-</kbd></td><td>マップ移動 / 拡大・縮小</td></tr>
                <tr><td><kbd>Esc</kbd></td><td>モーダル・メニュー・タイムラプス・各種編集を閉じる / 一括実行中断 / 選択・スポイト・ハイライト解除</td></tr>
              </tbody></table>
              <p style={{ fontSize: '12px', color: 'var(--text-muted)', margin: '8px 0 6px' }}>
                各種編集・タイムラプス中
              </p>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>C</kbd> / <kbd>R</kbd> / <kbd>K</kbd> / <kbd>V</kbd> / <kbd>Space</kbd>長押し（複数選択中）</td><td>マス選択 / 矩形選択 / 塊選択 / 移動 / 一時移動（<kbd>P</kbd> で色パレット開閉、<kbd>X</kbd> で塗れないマス一括解除、<kbd>Delete</kbd>・<kbd>Backspace</kbd> で選択クリア、<kbd>Enter</kbd> で一括実行）</td></tr>
                <tr><td><kbd>C</kbd> / <kbd>R</kbd> / <kbd>S</kbd> / <kbd>I</kbd> / <kbd>E</kbd> / <kbd>V</kbd> / <kbd>Space</kbd>長押し（自動塗り範囲編集中）</td><td>マス / 矩形 / キャプチャ / スポイト / 消しゴム / 移動 / 一時移動（<kbd>Ctrl+Z</kbd> で戻す、<kbd>Ctrl+Y</kbd>・<kbd>Ctrl+Shift+Z</kbd> でやり直し、<kbd>Delete</kbd>・<kbd>Backspace</kbd> で選択中の矩形削除）</td></tr>
                <tr><td><kbd>K</kbd> / <kbd>R</kbd> / <kbd>C</kbd> / <kbd>E</kbd> / <kbd>V</kbd> / <kbd>Space</kbd>長押し（領土割譲編集中）</td><td>塊選択 / 矩形 / マス / 消しゴム / 移動 / 一時移動（<kbd>Delete</kbd>・<kbd>Backspace</kbd> で選択クリア）</td></tr>
                <tr><td><kbd>Space</kbd> / <kbd>←</kbd> <kbd>→</kbd> / <kbd>Shift+←</kbd> <kbd>Shift+→</kbd> / <kbd>Home</kbd> <kbd>End</kbd>（タイムラプス中）</td><td>再生・一時停止 / 1コマ送り / 10コマ送り / 先頭・末尾へ移動</td></tr>
                <tr><td><kbd>[</kbd> <kbd>]</kbd>（または <kbd>&lt;</kbd> <kbd>&gt;</kbd>） / <kbd>L</kbd> / <kbd>N</kbd> / <kbd>1〜4</kbd> / <kbd>F</kbd>（または <kbd>0</kbd>） / <kbd>+</kbd> <kbd>-</kbd> / <kbd>?</kbd> / <kbd>T</kbd>（タイムラプス中）</td><td>再生速度変更 / リーダーボード切替 / 勢力名表示切替 / 表示モード切替 / 全体表示 / 拡大・縮小 / ショートカット一覧表示 / タイムラプス終了</td></tr>
              </tbody></table>
            </Details>
          </div>
        </>
      ) : (
        <div class="help-section">
          <h3>スマホ・タブレットでの操作</h3>
          <Details label="タッチ操作の詳細">
            <ul class="help-list">
              <li><strong>マップ移動</strong>: 1本指でドラッグ</li>
              <li><strong>拡大 / 縮小</strong>: 2本指でピンチイン / ピンチアウト、または画面下部の操作パネル内にある <code>＋</code> / <code>－</code> ボタン</li>
              <li><strong>マス選択 &amp; 実行</strong>: マスを1回タップするとそのマスと所属勢力が点滅ハイライトされ、下部に詳細と消費APが表示されます。<strong>下部の実行ボタンをタップ</strong>（または同じマスをもう一度タップ）で確定実行されます（勢力名タップでハイライト固定）。</li>
              <li><strong>塗る色の指定 &amp; スポイト</strong>: マス色変更権限がある場合、「塗る」モードのパレットから256色を指定できます（勢力色以外の指定時は重ね塗りでも指定色で上書き）。パレット内の「スポイト」ボタンから塗られた領土マスをタップすると、そのマスの色を拾えます（海域・空き地からは拾えません）。</li>
              <li><strong>複数マス一括実行</strong>: 下部の「複数選択」ボタンから最大{maxMultiSelectCells}マスまで選択でき、ツールバーの「マス」「矩形」「塊」「移動」を切り替えられます。「塊」では同じ勢力の陸続きの領土をタップで一括選択・解除できます。色指定や「目標層」（N層まで重ね塗り・到達済みはスルー）も指定し、合計APを確認して実行したあと「閉じる」ボタンで元の画面に戻ります。</li>
            </ul>
          </Details>
        </div>
      )}
      <div class="help-section">
        <h3>便利機能（ミニマップ・座標共有）</h3>
        <HelpScreenshot src={map} width={1100} height={760} alt="ミニマップの位置"
          marks={[[92,25,'右上のミニマップで場所を指定'], [49,48,'メイン画面が指定位置に移動']]} />
        <ul class="help-list">
          <li>
            <strong>ミニマップ</strong>: 画面右上のミニマップ（設定メニューで表示切替可）を
            {activeControlPlatform === 'touch' ? 'タップ' : 'クリック'}
            またはドラッグすると、指定位置へ素早くカメラを移動できます。
          </li>
          <li>
            <strong>{activeControlPlatform === 'touch' ? '座標タップ共有' : '座標クリック共有'}</strong>:
            画面下部のマス情報にある座標表示を{activeControlPlatform === 'touch' ? 'タップ' : 'クリック'}
            すると、現在の座標リンクをクリップボードにコピーして共有できます。
          </li>
        </ul>
      </div>
      <div class="help-section">
        <h3>ハイライト色の見方</h3>
        <div class="guide-highlights">
          <span><i style={{ background: '#10b981' }} aria-hidden="true">＋</i>空き地を塗る</span>
          <span><i style={{ background: '#3b82f6' }} aria-hidden="true">2</i>重ね塗り</span>
          <span><i style={{ background: '#ef4444' }} aria-hidden="true">×</i>戦争中の相手領土を奪う（戦争中勢力は赤く点滅）</span>
          <span><i style={{ background: '#f59e0b' }} aria-hidden="true">？</i>非戦争勢力（要開戦確認）</span>
          <span><i style={{ background: '#94a3b8' }} aria-hidden="true">－</i>操作不可（海域・AP不足・層数上限・隣接不足・保護/停戦中）</span>
          <span><i style={{ background: '#e2e8f0' }} aria-hidden="true">●</i>勢力全体点滅（注目中・ピン留め中の勢力）</span>
        </div>
        <p class="help-note">
          ※「マス色変更」モード時は、パレットで選択中の色で対象マスが光ります。
        </p>
      </div>
    </>
  );
}
