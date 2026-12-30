import { BoardExample } from '../HelpBoard';
import { HelpComparison } from '../HelpComparison';
import { Details, Flow } from '../HelpSection';
import type { SeasonStatus } from '../../../../shared/protocol';
import allianceWarDiagram from '../images/alliance-war.svg';

export function DiplomacyTab({ season }: { season: SeasonStatus }) {
  const rulesCfg = season.game_rules;
  const minTicks = rulesCfg?.secession_min_ticks ?? 50;
  const minCluster = rulesCfg?.secession_min_cluster ?? 100;
  const apCost = rulesCfg?.secession_ap_cost ?? 500;
  const protection = rulesCfg?.faction_protection_ticks ?? 20;
  const ceasefire = rulesCfg?.ceasefire_duration_ticks ?? 50;
  const proposal = rulesCfg?.ceasefire_proposal_ticks ?? 20;
  const tribute = rulesCfg?.protectorate_point_tribute_pct ?? 50;
  const rejoin = rulesCfg?.protectorate_rejoin_cooldown_ticks ?? 100;
  const grace = rulesCfg?.ceasefire_grace_ticks ?? 10;
  const retry = rulesCfg?.ceasefire_expiry_cooldown_ticks ?? 0;
  const cooldown = rulesCfg?.faction_create_cooldown_ticks ?? 20;
  return (
    <>
      <div class="help-section">
        <h3>役職と勢力方針の権限</h3>
        <p>「勢力」から参加方式と方針を確認できます。所属後は自勢力名のボタンから開きます。</p>
        <table>
          <thead><tr><th>操作</th><th>勢力主</th><th>副主</th><th>一般</th></tr></thead>
          <tbody>
            <tr><td>役職の任命・移譲・解散</td><td>可</td><td>不可</td><td>不可</td></tr>
            <tr><td>停戦・参加承認・部分割譲・占領地放棄</td><td>可</td><td>可</td><td>不可</td></tr>
            <tr><td>開戦・マス色変更</td><td>可</td><td>可</td><td>方針次第</td></tr>
            <tr><td>自動塗り</td><td colSpan={3}>全員に勢力方針を適用</td></tr>
          </tbody>
        </table>
        <h4>参加するには</h4>
        <Flow steps={['勢力を選択', '自由参加なら即参加', '所属完了']} />
        <Flow steps={['許可制なら申請', '勢力主・副主が承認', '所属完了']} />
        {!!rulesCfg?.faction_max_members && (
          <p>勢力主を含めて最大{rulesCfg.faction_max_members}人です。満員の勢力には参加・申請できません。併合後の人数にも上限が適用されます。</p>
        )}
        <p>参加禁止の勢力には加入できません。同時に申請できるのは1勢力です。</p>
        <Details>
          <ul class="help-list">
            <li>
              <strong>勢力主のみ可能</strong>: 勢力名変更、勢力色変更（旧勢力色のままのマスのみ一括更新、独自に塗った色は維持）、副主の任命/解任、副主の追放、勢力主の移譲、勢力の解散、自勢力が併合される側の割譲提案（・取り下げ）および併合要求の承認。
            </li>
            <li>
              <strong>勢力主・副主が可能</strong>: 開戦・停戦・マス色変更・参加方式変更・参加承認・一般メンバー追放・部分割譲（提案/要求/応答）・占領地の一括放棄（完全包囲中および中核は不可）・相手勢力への併合要求・他勢力からの併合提案の承認・勢力方針変更。
            </li>
            <li>
              <strong>一般メンバーの権限・勢力全体設定</strong>: 一般メンバーによる開戦・マス色変更の可否は勢力方針で切り替えます（初期設定ではマス色変更が許可されています）。自動塗りの可否は勢力主・副主を含む勢力全体の設定です（初期設定は許可）。
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-alliance">同盟と参戦</h3>
        <p>同盟や保護関係で攻撃できない相手は、別の攻撃先を選んでください。参戦の招待がある場合は、勢力主・副主が「戦争・停戦」から参戦できます。</p>
        <img class="guide-diagram" src={allianceWarDiagram} alt="同盟戦争で攻撃側と防衛側の同盟国が参戦する条件" loading="lazy" />
        <p>未加盟の勢力主・副主は上部の自勢力名→「同盟」から加盟申請または同盟設立ができます。</p>
        <Details label="同盟・保護国支援で味方の前線を広げる">
          <p>同盟加盟・保護国関係があると、通常塗り・複数選択・自動塗りの各画面に「同盟・保護国支援」が表示されます（設定は画面ごとに独立。自動塗りは変更後に「設定保存」）。</p>
          <p>通常塗り・複数選択で支援をONにすると、同盟国の補給が届く領土を自分のAPで重ね塗りできます。領有国とマスの色は変わりません。</p>
          <p>ONにすると同じ戦争の味方の領土・沿岸から攻撃できます。奪ったマスは味方の領土になり、APは操作者が負担します。自領からだけ攻める場合はOFFにします。</p>
        </Details>
        <Details label="同盟の細則（上限・申請・自動参戦・停戦）">
          <ul class="help-list">
            <li>所属は1勢力につき1同盟です。{rulesCfg?.alliance_max_members ? `加盟は盟主を含めて最大${rulesCfg.alliance_max_members}勢力です。` : '加盟勢力数に上限はありません。'}交戦相手と同じ同盟には入れません。</li>
            <li>未加盟勢力の勢力主・副主が申請・取り下げ、盟主勢力の勢力主・副主が承認・却下できます。申請は1勢力1件、同盟側は10件まで（枠は予約されません）。</li>
            <li>盟主勢力は同盟名・色の変更や盟主移譲が可能です。盟主脱退時は加盟順で次の勢力が引き継ぎます。</li>
            {!!rulesCfg?.alliance_rejoin_cooldown_ticks && <li>自主脱退・盟主解散後は{rulesCfg.alliance_rejoin_cooldown_ticks} Tickの間、設立・加盟できません（除名・非盟主解散時は待機なし）。</li>}
            <li>交戦中の勢力主・副主は「任意参戦候補」から同盟国の勢力主・副主に参戦要請を送れます。同じ戦役・宛先への再送は5分後から可能です。参戦は任意です。</li>
            <li>開戦後に初めて加盟した国も、攻撃側なら任意参戦、防衛側なら自動参戦します。防衛側に自同盟の国がいる場合は攻撃側で参戦できません。防衛側で停戦中の相手とは、満了時に戦線が続いていれば交戦します。脱退で失った参戦資格は再加盟しても戻りません。</li>
            <li>同盟戦争でも盟主・同盟員ともに「個別停戦の対象」から自国と交戦中の相手だけに停戦を提案できます。他国の交戦は続きます。同じ戦線で個別停戦と一括停戦が重なる場合は、先に承認された予約が優先されます。脱退しても交戦は続きます。</li>
          </ul>
        </Details>
        <h3>保護国システム</h3>
        <Flow steps={['保護国が攻撃を受ける', '宗主国が防衛参戦', '宗主国の同盟国は任意参戦']} />
        {tribute > 0
          ? <Flow steps={['保護国の決算', '黒字の' + tribute + '%を上納', '宗主国が受領']} />
          : <p>今季は保護国からの上納はありません。</p>}
        <p>隣接または同じ海域で繋がる勢力同士で締結できます（宗主国からの解除は平和的、<strong>保護国からの解除は自動開戦</strong>）。表示モード「保護国」で確認できます。</p>
        <Details label="保護国の細則（条件・上納・支援）">
          <ul class="help-list">
            <li>「勢力」→「保護国」から双方向で提案・要請できます（勢力主・副主が操作）。保護国は同盟加盟不可、宗主国は同盟加盟・複数保有可{rulesCfg?.protectorate_max_subjects ? `（最大${rulesCfg.protectorate_max_subjects}勢力）` : '（上限なし）'}。多段保護は不可です。</li>
            <li>締結時は宗主国が上位である必要があります{(rulesCfg?.protectorate_suzerain_rank_limit ?? 5) > 0 ? `（宗主国は上位${rulesCfg?.protectorate_suzerain_rank_limit ?? 5}勢力まで）` : '（順位上限なし）'}。締結後の順位変動では解除されません。</li>
            {tribute > 0 && <li>上納額は保護国の純利益（中核産出 − 占領地維持費）×上納率の切り捨てです。0以下なら上納なし。</li>}
            <li>{rejoin ? `解除後は再締結まで${rejoin} Tickの待機が必要です。` : '解除後の再締結に待機期間はありません。'}</li>
            <li>宗主国⇔保護国、宗主国の同盟国⇔保護国は攻撃不可。宗主国⇔保護国では隣接支援・中核距離利用・海上補給が有効です。</li>
            <li>保護国が攻撃されると宗主国は防衛で自動参戦（不可侵中は満了後）。宗主国の同盟国は任意参戦できます。開戦後に宗主国の同盟へ初めて加盟した国も、元の保護関係と宗主国の加盟が続く間だけ任意参戦できます。この場合、加盟による自動参戦はありません。</li>
          </ul>
        </Details>
        <h3 id="guide-diplomacy-war">開戦・停戦・保護期間</h3>
        <p>相手の設立後保護中や双方の停戦中は攻撃できません。操作パネルに残り5 Tickとあれば解除まで攻撃不可です。開戦権限がない場合は勢力主・副主に相談してください。</p>
        <Flow steps={['新規設立', protection ? protection + ' Tick 保護' : '保護なし', '通常状態']} />
        <h4>新規の停戦提案からの経過Tick（期限内に承認された場合）</h4>
        <Flow steps={[
          '提案 0 Tick',
          '回答期限 ' + proposal + ' Tick',
          grace ? '発効 ' + (proposal + grace) + ' Tick' : '期限と同時に発効',
          ceasefire ? '再宣戦可能 ' + (proposal + grace + ceasefire) + ' Tick' : '不可侵期間なし',
        ]} />
        <p class="guide-warning">開戦を確定すると勢力全体が交戦状態になり、自勢力の設立後保護が残っていれば即座に解除されます。</p>
        <p>期限内に承認された停戦は、<strong>回答期限{grace ? `から${grace} Tick後` : 'と同時'}</strong>に発効します（早く承認しても早まりません）。</p>
        <Details label="条件付き停戦・失効・再提案・保護期間の細則">
          <ul class="help-list">
            <li>
              <strong>停戦条件を選ぶ</strong>　個別停戦と一括停戦のどちらでも、領土の部分割譲（各方向1件まで）、賠償（ポイント移譲）、保護国化（1件まで）、保護国解除（複数可）、盟主による同盟解散、同盟加入禁止を組み合わせて要求・提供できます。個別停戦も一括停戦も無条件で提案できます。同じ停戦案で解散する同盟は保護国化の判定から除外されます。解散には発効時も対象同盟の盟主であることが必要です。加入禁止は現在の所属に影響せず、発効から提案時の設定期間（現在 {rulesCfg?.ceasefire_alliance_ban_ticks ?? 100} Tick、0で新規提案不可）は加入・設立できません。
            </li>
            <li>
              <strong>一括停戦を提案する</strong>　代表勢力の勢力主・副主は「戦争・停戦」で対象の戦役の「講和会議」を開き、同意済みの要求をまとめて相手陣営に正式提案します。要求を含めずに停戦する場合は、同じ画面で「無条件の一括停戦を提案」を選びます。同意済みの要求も含まれません。条件付きの場合、相手は「条件を確認して回答」から地図と条件を確認し、承認または拒否します。条件を変えて逆提案できるのは個別停戦だけです。
            </li>
            <li>
              <strong>講和会議</strong>　戦争・停戦の戦役から、参戦国の勢力主・副主が交戦相手ごとに要求を提出できます。自国の提供分には提出時に同意します。自陣営の代表が採用すると、対象国が同意・拒否できます。どちらかの代表が同意済みの要求をまとめて正式提案し、もう一方が承認すると停戦予約になります。正式提案後は各国での撤回はできません。
            </li>
            <li>
              <strong>発効時の扱い</strong>　承認時の交戦・参戦待機のうち、発効時にも資格が残る組だけが一括停戦の対象です。条件は指定された国の間で一度だけまとめて適用します。講和要求の当事国が対象戦線から外れると合意全体が不成立になります。対象外の戦線は続きます。
            </li>
            <li>
              発効時に未履行の条件を一つでも満たせなければ、条件は適用されず交戦が続きます。条件付き一括停戦は、発効時に代表が変わっている場合や代表の組が分かれた場合も全体が不成立になります。無条件の一括停戦は有効な戦線ごとに現代表へ引き継がれます。
            </li>
            <li>
              <strong>失効・再提案</strong>: 提案から {proposal} Tick 以内に未承認なら自動失効します。
              {retry ? `現在の設定では失効から${retry} Tick後に再提案できます。` : '現在の設定では失効後はすぐに再提案できます。'}
              個別・一括とも失効時の設定が適用されます。すでに始まった制限は、設定が0になっても元の期限まで続きます。
              {ceasefire > 0
                ? ` 停戦発効後は ${ceasefire} Tick の間、相互に攻撃・再宣戦できません。`
                : ' 新規の停戦には不可侵期間が付きません。'}
            </li>
            <li>
              <strong>設立後保護期間</strong>:{' '}
              {(rulesCfg?.faction_protection_ticks ?? 20) > 0
                ? `勢力設立後 ${rulesCfg?.faction_protection_ticks ?? 20} Tick は攻撃されません。開戦や参戦では防衛側でも即座に解除されます。`
                : '新規設立時の保護はありません。'}
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-diplomacy-transfer">領土割譲・併合</h3>
        <HelpComparison>
          <BoardExample rows={['CAABB']} label="部分割譲前　★ と ● が譲る側、■ が受取側" />
          <BoardExample rows={['CABBB']} label="割譲後　境界の1マスは層数を保って ■ の占領地に" />
        </HelpComparison>
        <Flow steps={['併合　A が全領土を譲る', '全員が B に移籍', 'A は消滅']} />
        <p>一部を譲るときは、元の勢力に最低1領土・1中核を残します。</p>
        <p>「承認」を押すと最新の割譲内容を取得します。確認画面で確定するまで割譲は成立しません。確認できないときは、トースト通知をオフにしていても操作した画面に理由が表示されます。マップで確認した内容が変わった場合は、更新後の範囲を確認して再度「承認」を押してください。</p>
        <Details label="提案件数・対象範囲・マス状態の細則">
          <ul class="help-list">
            <li>
              <strong>提案と要求</strong>: 自勢力の領土を譲る「提案」と、相手領土を譲ってもらう「要求」の2通りがあり、未処理の提案・要求は1勢力あたり合算5件まで送信できます（対象範囲は受取勢力と上下左右・斜めで隣接しているか、双方が同じ海域の沿岸を含んでいる必要があります）。
            </li>
            <li>
              <strong>割譲・併合後のマス状態</strong>: 各マスの重ね塗り数は承認時のまま維持されます。すべて受取勢力の代表色に変わり、非中核マスになります{rulesCfg?.old_core_ttl_ticks !== 0 && '（第三勢力の有効な旧中核履歴のみ保持されます）'}。
            </li>
            <li>
              <strong>併合時の勢力ポイント</strong>: 元勢力の勢力ポイントは<strong>負債（マイナス）も含め</strong>、そのまま受取勢力の残高へ加算されます。
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3>移譲・解散・脱退・参加申請</h3>
        <table>
          <thead><tr><th>操作</th><th>主な結果</th></tr></thead>
          <tbody>
            <tr><td>移譲</td><td>別メンバーが勢力主になり、勢力は存続</td></tr>
            <tr><td>脱退</td><td>本人が無所属になり、塗り記録が消える</td></tr>
            <tr><td>解散</td><td>全員が無所属になり、全領土が空き地に戻る</td></tr>
          </tbody>
        </table>
        <p class="guide-warning">勢力主は直接脱退できません。勢力を残す場合は、解散する前に移譲を検討してください。</p>
        <Details>
          <ul class="help-list">
            <li>
              <strong>勢力主の移譲・解散・脱退</strong>: 無人勢力の発生を防ぐため、勢力主はそのまま脱退できません。「勢力」画面のメンバー一覧から別メンバーへ移譲するか、勢力自体を解散してください（{cooldown > 0 && <>移譲元と解散実行者には設立・独立インターバルが付与され、</>}解散すると全領土が空き地に戻り全員が無所属となります）。脱退・追放されたメンバーの塗り記録はマップ上およびプレイヤーランキングから消去されます。
            </li>
            <li>
              <strong>勢力設立・参加申請ルール</strong>: 参加許可制の勢力へ同時に申請できるのは 1 勢力のみです（取り下げ可能）。インターバルは「勢力設立・分離独立（
              {cooldown ? `${cooldown} Tick` : 'なし'}
              ）」と「同一勢力への参加申請（60分）」のみで、脱退・追放後の別勢力参加や自由参加勢力への再参加に制限はありません（参加許可制勢力への再申請は同一勢力禁止期間の対象で、承認加入や参加方式変更による取り消し時は解除されます）。
            </li>
          </ul>
        </Details>
      </div>
      <div class="help-section">
        <h3 id="guide-diplomacy-secession">分離独立</h3>
        <Flow steps={['分離独立　A のメンバー', '一部の領土で B を設立', 'A と B は自動開戦']} />
        <h4>条件</h4>
        <p>勢力主以外で、自分の塗り記録があるメンバーが独立できます。
          {minTicks > 0 && <>加入から{minTicks} Tickの経過が必要です。</>}
          {minCluster > 0 && <>自分の塗り記録が上下左右・斜めに{minCluster}マス以上つながっている必要があります。</>}
          {apCost > 0 && <>独立時に{apCost} APを消費します。</>}
        </p>
        <h4>持ち出せるもの・失うもの</h4>
        <p>自分の塗り記録があるマスのうち、上下左右・斜めにつながるまとまりを優先し、{rulesCfg?.secession_territory_min_pct ?? 25}〜{rulesCfg?.secession_territory_max_pct ?? 75}%をランダムに持ち出します。元勢力には最低1領土・1中核が残ります。</p>
        <p class="guide-warning">持ち出さなかったマスの自分の塗り記録は消えます。持ち出したマスはすべて1層になり、新勢力の色に変わります。</p>
        <p>持ち出した元勢力の中核は引き継ぎます。残りのうち、{rulesCfg?.old_core_ttl_ticks !== 0 && '第三勢力の旧中核履歴を除いた'}マスが追加の候補です。候補の20〜50%を目安に、ひとまとまりの中核ができます。引き継ぐ中核と候補マスが離れていると、追加は0マスになることがあります。</p>
        <h4>独立後</h4>
        <p class="guide-warning">元勢力と自動開戦します。新勢力に保護期間はありません。</p>
        <p>元勢力の同盟国も停戦中を除いて防衛に参戦し、参戦勢力の設立保護は解除されます。初期中核枠は使用済みです。
          {cooldown > 0 && <>次の設立・独立まで{cooldown} Tickの待機期間があります。</>}
        </p>
      </div>
    </>
  );
}
