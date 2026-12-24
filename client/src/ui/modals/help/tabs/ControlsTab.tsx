import { HelpDemo, PaintDemo } from '../HelpDemo';
import { BoardExample } from '../HelpBoard';
import { HelpComparison } from '../HelpComparison';
import { HelpScreenshot } from '../HelpScreenshot';
import { Details } from '../HelpSection';
import palette from '../images/palette.jpg';
import map from '../images/pc.jpg';
import { MAX_LAYERS, type SeasonStatus } from '../../../../shared/protocol';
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
  const layers = season.game_rules?.max_layers ?? MAX_LAYERS;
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
        <h4>複数選択　選ぶ → 合計APを確認 → 一括実行</h4>
        <p>下部の「複数選択」を開き、最大{maxMultiSelectCells}マスを選べます（上のデモは上限とAPに余裕がある想定です）。</p>
        <p>「マス選択」でなぞるか、「矩形選択」で長方形を指定します。「塊選択」は上下左右・斜めにつながる同じ勢力の領土をまとめて選択・解除します。地図を動かすときは「移動」に切り替えます。</p>
        {layers > 1 && <p>「目標層」を指定すると、その層まで重ね塗りします。到達済みのマスは飛ばします。</p>}
        <Details label="一括実行できないとき・開戦を避けたいとき">
          <p>塗れないマスを選択から外し、合計APを見直します。APが足りない場合は範囲を小さくしてください。「矩形解除」で矩形を描くと、その範囲をまとめて外せます。</p>
          <p>開戦確認が出たら相手の勢力名を確認します。「非戦争勢力を除いて実行」が選べないときは、除外した領土を通らないと届かないマスも選択から外します。</p>
        </Details>
        <p>一括塗りや一括色変更を終えたら「閉じる」で戻ります。</p>
        {touch
          ? <p>「塊」は領土をタップして選択・解除します。</p>
          : <p><kbd>B</kbd> でも開閉でき、<kbd>Esc</kbd> で閉じます。<kbd>Alt</kbd>＋ドラッグで矩形を解除し、<kbd>Space</kbd> を押している間は一時的に移動できます。</p>}
      </div>
      <div class="help-section">
        <h3 id="guide-controls-colors">マス色変更とスポイト</h3>
        {season.game_rules && <Details label="連続操作の制限">
          <p>通常塗りは毎秒{season.game_rules.paint_max_per_sec}回分ずつ、最大{season.game_rules.paint_burst}回分まで回復します。
            マス色変更は毎秒{season.game_rules.recolor_max_per_sec}回分ずつ、最大{season.game_rules.recolor_burst}回分まで回復します。</p>
          <p>{season.game_rules.recolor_penalty_threshold
            ? `${season.game_rules.recolor_penalty_window_minutes}分間に色変更が${season.game_rules.recolor_penalty_threshold}回に達すると、5分間は毎秒1回分、最大2回分に制限されます。`
            : '色変更の回数による制限強化はありません。'}
            {season.game_rules.recolor_global_max_per_sec
              ? `全員の色変更を合わせた上限は毎秒${season.game_rules.recolor_global_max_per_sec}回です。`
              : '全員の色変更を合算した上限はありません。'}</p>
        </Details>}
        <p>色を変更できるのは自勢力の領土だけです。パレットで今と違う色を選んでください。権限がない場合は勢力主・副主に相談しましょう。</p>
        <HelpScreenshot src={palette} width={352} height={429} alt="マス色変更のパレット"
          marks={[[50,10,'マス色変更を選択'],[43,54,'使いたい色を選ぶ'],[39,19,'スポイトで既存の色を拾う']]} />
        <p>マス色変更権限があれば、「塗る」でもパレットの256色から選べます。複数選択ではマスごとに指定できます。{layers > 1 && '勢力色以外を指定すると重ね塗りでも色を上書きします。'}</p>
        <p>絵の一部を直すには「マス色変更」で色の系統を絞り、色見本を選びます。「選択中」の番号を確認し、自領のマスに適用します。色だけが変わり、層数はそのままでAPも消費しません。</p>
        <p>スポイトで拾えるのは領土の色です。海や空き地からは拾えません。</p>
        {touch ? <p>パレットの「スポイト」を押してから、領土をタップします。</p> : (
          <ul class="help-list">
            <li><strong>右クリック</strong>: 領土を右クリックすると、すぐに色を取得します。</li>
            <li><strong>I キー</strong>: <kbd>I</kbd> でスポイトに切り替えてから、領土をクリックします。</li>
            <li><strong>右クリックの例外</strong>: 複数選択中の選択済みマスでは選択解除、自動塗りの範囲編集中は消しゴムになります。</li>
          </ul>
        )}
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
                <tr><td><kbd>1〜8</kbd></td><td>表示モード切替（1:標準 / 2:勢力色 / 3:重ね塗り層数 / 4:開発度 / 5:中核/同化 / 6:同盟 / 7:保護国 / 8:外交 ※外交は勢力参加時のみ）</td></tr>
                <tr><td><kbd>N</kbd> / <kbd>G</kbd> / <kbd>K</kbd> / <kbd>Shift+M</kbd></td><td>勢力名表示 / グリッド線 / 中核マスの印 / ミニマップの ON/OFF</td></tr>
                <tr><td><kbd>Shift+S</kbd></td><td>効果音の ON/OFF 切替</td></tr>
              </tbody></table>
              <p style={{ fontSize: '12px', color: 'var(--text-muted)', margin: '8px 0 6px' }}>
                操作・カメラ
              </p>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>M</kbd> / <kbd>B</kbd></td><td>塗る・マス色変更の切替 / 複数選択の切替</td></tr>
                <tr><td><kbd>I</kbd></td><td>スポイト切替（領土をクリックして色を取得）</td></tr>
                <tr><td><kbd>P</kbd></td><td>塗る色パレットの開閉</td></tr>
                <tr><td><kbd>C</kbd> / <kbd>Enter</kbd></td><td>確認操作の ON/OFF 切替 / 確認操作 ON 時の選択中マスを実行</td></tr>
                <tr><td><kbd>H</kbd> / <kbd>F</kbd>（または <kbd>0</kbd>）</td><td>自勢力へ移動 / 全体表示</td></tr>
                <tr><td><kbd>↑↓←→</kbd>（<kbd>Shift</kbd>併用で高速移動） / <kbd>+</kbd> <kbd>=</kbd> <kbd>;</kbd> <kbd>-</kbd></td><td>マップ移動 / 拡大・縮小</td></tr>
                <tr><td><kbd>Esc</kbd></td><td>モーダル・メニュー・タイムラプス・各種編集を閉じる / 一括実行中断 / 選択・スポイト・ハイライト解除</td></tr>
              </tbody></table>
              <h4>複数選択中</h4>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>C</kbd> / <kbd>R</kbd> / <kbd>K</kbd> / <kbd>E</kbd></td><td>マス / 矩形 / 塊 / 矩形解除</td></tr>
                <tr><td><kbd>V</kbd> / <kbd>Space</kbd></td><td>移動 / 長押しで一時移動</td></tr>
                <tr><td><kbd>P</kbd> / <kbd>X</kbd></td><td>色パレット開閉 / 塗れないマスを一括解除</td></tr>
                <tr><td><kbd>Delete</kbd> / <kbd>Backspace</kbd></td><td>選択クリア</td></tr>
                <tr><td><kbd>Enter</kbd></td><td>一括実行</td></tr>
              </tbody></table>
              <h4>自動塗りの範囲編集中</h4>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>C</kbd> / <kbd>R</kbd> / <kbd>S</kbd></td><td>マス / 矩形 / キャプチャ</td></tr>
                <tr><td><kbd>I</kbd> / <kbd>E</kbd></td><td>スポイト / 解除・削除</td></tr>
                <tr><td><kbd>V</kbd> / <kbd>Space</kbd></td><td>移動 / 長押しで一時移動</td></tr>
                <tr><td><kbd>Ctrl+Z</kbd></td><td>戻す</td></tr>
                <tr><td><kbd>Ctrl+Y</kbd> / <kbd>Ctrl+Shift+Z</kbd></td><td>やり直し</td></tr>
                <tr><td><kbd>Delete</kbd> / <kbd>Backspace</kbd></td><td>選択中の矩形を削除</td></tr>
              </tbody></table>
              <h4>領土割譲の編集中</h4>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>K</kbd> / <kbd>R</kbd> / <kbd>C</kbd></td><td>塊選択 / 矩形 / マス</td></tr>
                <tr><td><kbd>E</kbd></td><td>消しゴム</td></tr>
                <tr><td><kbd>V</kbd> / <kbd>Space</kbd></td><td>移動 / 長押しで一時移動</td></tr>
                <tr><td><kbd>Delete</kbd> / <kbd>Backspace</kbd></td><td>選択クリア</td></tr>
              </tbody></table>
              <h4>タイムラプス中</h4>
              <table><thead><tr><th>キー</th><th>操作</th></tr></thead><tbody>
                <tr><td><kbd>Space</kbd></td><td>再生・一時停止</td></tr>
                <tr><td><kbd>←</kbd> / <kbd>→</kbd></td><td>前後に1コマ移動（Shift併用で10コマ）</td></tr>
                <tr><td><kbd>Home</kbd> / <kbd>End</kbd></td><td>先頭 / 末尾</td></tr>
                <tr><td><kbd>[</kbd> / <kbd>]</kbd></td><td>再生速度変更（&lt; と &gt; でも変更可能）</td></tr>
                <tr><td><kbd>L</kbd> / <kbd>N</kbd></td><td>リーダーボード切替 / 勢力名表示切替</td></tr>
                <tr><td><kbd>1〜4</kbd></td><td>表示モード切替</td></tr>
                <tr><td><kbd>F</kbd> / <kbd>0</kbd></td><td>全体表示</td></tr>
                <tr><td><kbd>+</kbd> / <kbd>-</kbd></td><td>拡大 / 縮小</td></tr>
                <tr><td><kbd>?</kbd> / <kbd>T</kbd></td><td>ショートカット一覧 / 終了</td></tr>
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
              <li><strong>拡大 / 縮小</strong>: 2本指を広げると拡大、閉じると縮小します。画面下の <code>＋</code> / <code>－</code> ボタンも使えます。</li>
              <li><strong>マス選択 &amp; 実行</strong>: マスを1回タップするとそのマスと所属勢力が点滅ハイライトされ、下部に詳細と消費APが表示されます。<strong>下部の実行ボタンをタップ</strong>（または同じマスをもう一度タップ）で確定実行されます（勢力名タップでハイライト固定）。</li>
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
          {layers > 1 && <span><i style={{ background: '#3b82f6' }} aria-hidden="true">2</i>重ね塗り</span>}
          <span><i style={{ background: '#ef4444' }} aria-hidden="true">×</i>戦争中の相手領土を奪う（戦争中勢力は赤く点滅）</span>
          <span><i style={{ background: '#f59e0b' }} aria-hidden="true">？</i>非戦争勢力（要開戦確認）</span>
          <span><i style={{ background: '#94a3b8' }} aria-hidden="true">－</i>操作不可（海域・AP不足・層数上限・隣接不足{season.game_rules?.faction_protection_ticks !== 0 && '・保護中'}{season.game_rules?.ceasefire_duration_ticks !== 0 && '・停戦中'}）</span>
          <span><i style={{ background: '#e2e8f0' }} aria-hidden="true">●</i>勢力全体点滅（注目中・ピン留め中の勢力）</span>
        </div>
        <p class="help-note">
          ※「マス色変更」モード時は、パレットで選択中の色で対象マスが光ります。
        </p>
      </div>
    </>
  );
}
