import { BoardExample } from '../HelpBoard';
import { HelpComparison } from '../HelpComparison';
import { Details, Flow } from '../HelpSection';
import type { SeasonStatus } from '../../../../shared/protocol';
import allianceWarDiagram from '../images/alliance-war.svg';

export function DiplomacyTab({ season }: { season: SeasonStatus }) {
  const rulesCfg = season.game_rules;
  const minTicks = rulesCfg?.secession_min_ticks ?? 30;
  const minCluster = rulesCfg?.secession_min_cluster ?? 100;
  const apCost = rulesCfg?.secession_ap_cost ?? 500;
  const protection = rulesCfg?.faction_protection_ticks ?? 20;
  const ceasefire = rulesCfg?.ceasefire_duration_ticks ?? 20;
  const proposal = rulesCfg?.ceasefire_proposal_ticks ?? 20;
  const tribute = rulesCfg?.protectorate_point_tribute_pct ?? 50;
  const rejoin = rulesCfg?.protectorate_rejoin_cooldown_ticks ?? 6;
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
        <p>未加盟の勢力主・副主は上部の自勢力名→「同盟」を開きます。参加先を選んで「加盟申請」を押すか、「同盟を設立」を開いて同盟名と色を決めます。</p>
        <Details label="同盟・保護国支援で味方の前線を広げる">
          <p>同盟に加盟する、または保護国関係にあると、通常の塗り・複数選択・自動塗りの各画面に「同盟・保護国支援」が表示されます。設定はそれぞれ独立しています。自動塗りでは変更後に「設定保存」を押します。</p>
          <p>例えば、同じ戦争で味方だけが敵のマスに接しているとき、支援をONにするとその味方の領土から攻撃できます。同じ海域の味方の沿岸も使えます。味方経由で奪ったマスは味方の領土になり、APは操作した人が負担します。</p>
          <p>自勢力の領土からだけ攻めたい場合は、使う画面で支援をOFFにし、対象を選び直して消費APを確認してください。</p>
        </Details>
        <ul>
          <li>「勢力」→「同盟」で同盟を設立するか、招待の承諾・加盟申請の承認で加盟します。所属は一勢力につき一同盟です。{rulesCfg?.alliance_max_members ? `加盟は盟主を含めて最大${rulesCfg.alliance_max_members}勢力です。` : '加盟勢力数に上限はありません。'}交戦相手と同じ同盟には入れません。</li>
          <li>未加盟勢力の勢力主・副主が申請・取り下げを、盟主勢力の勢力主・副主が承認・却下を行えます。申請は1勢力1件、同盟側は10件までです。加盟枠は予約されません。</li>
          <li>盟主勢力の勢力主・副主は同盟名と色を変更したり、盟主を移譲したりできます。盟主が脱退した場合、加盟順で次の勢力が引き継ぎます。</li>
          {!!rulesCfg?.alliance_rejoin_cooldown_ticks && <li>自主脱退した勢力と同盟を解散した盟主勢力は{rulesCfg.alliance_rejoin_cooldown_ticks} Tickの間、同盟の設立・加盟ができません。除名された勢力や、解散時に盟主以外だった勢力に待機期間はありません。</li>}
          <li>同盟国が攻撃されると自動参戦します。停戦中の相手との交戦だけは見送り、停戦期間が終わっても防衛戦が続いていれば自動で参戦します。</li>
          <li>同盟国が開戦した場合は通知が届きます。攻撃側の同盟国は、開戦時から同じ同盟に所属し続けており防衛側に自同盟の勢力がいない場合に、勢力主・副主が任意で参戦できます。後から加盟した勢力は参加できません。</li>
          <li>同盟に残る勢力の停戦は盟主がまとめて交渉します。脱退しても交戦は続き、脱退した勢力は相手ごとに停戦できます。</li>
        </ul>
        <h3>保護国システム</h3>
        <Flow steps={['保護国が攻撃を受ける', '宗主国が防衛参戦', '宗主国の同盟国は任意参戦']} />
        {tribute > 0
          ? <Flow steps={['保護国の決算', '黒字の' + tribute + '%を上納', '宗主国が受領']} />
          : <p>今季は保護国からの上納はありません。</p>}
        <ul>
          <li>「勢力」→「保護国」から、宗主国としての保護提案・保護国としての保護要請の双方向で締結できます（勢力主・副主が操作）。保護国化できるのは<strong>領土が隣接しているか、同じ海域で発進港（中核と陸続きの沿岸）を通して繋がっている勢力同士のみ</strong>です。保護国は同盟に加盟できませんが、宗主国は同盟加盟・複数保護国の保有が可能です{rulesCfg?.protectorate_max_subjects ? `（最大${rulesCfg.protectorate_max_subjects}勢力）` : '（保護国数の上限なし）'}。多段保護はできません。</li>
          <li>新規締結時は宗主国が保護国よりランキング上位である必要があります{(rulesCfg?.protectorate_suzerain_rank_limit ?? 5) > 0 ? `。また、保護国を持てるのはランキング上位${rulesCfg?.protectorate_suzerain_rank_limit ?? 5}勢力のみです` : '（宗主国の順位上限はありません）'}。締結後に順位が圏外へ落ちたり逆転したりしても、既存の保護国関係は維持されます。</li>
          {tribute > 0 && <li>上納額は保護国の純利益（中核産出 − 占領地維持費）に上納率を掛け、端数を切り捨てます。純利益が0以下なら上納はありません。</li>}
          <li>{rejoin ? `保護関係を解除した勢力は、再締結まで${rejoin} Tick待つ必要があります。` : '解除後の再締結に待機期間はありません。'}</li>
          <li>保護国が宣戦布告されると、<strong>宗主国は防衛側として自動参戦</strong>します（不可侵中の場合は満了後に自動参戦）。宗主国の同盟国は自動連鎖しませんが、同じ戦役へ防衛側として<strong>任意参戦</strong>できます。</li>
          <li>宗主国⇔保護国間、および宗主国の同盟国⇔保護国間は攻撃できません。また宗主国⇔保護国間では同盟と同等の隣接支援塗り・中核距離利用・海上補給が有効です。</li>
          <li>宗主国側からの解除は平和的に終了しますが、<strong>保護国側からの解除は宗主国への自動開戦（独立戦争）</strong>となります。</li>
          <li>設定メニューの表示モード「保護国」を選ぶと、宗主国（実色）・保護国（宗主国色の斜線＋接続線＋ラベル）の関係をマップ上で一目で確認できます。</li>
        </ul>
        <h3 id="guide-diplomacy-war">開戦・停戦・保護期間</h3>
        <p>{(ceasefire > 0 || protection > 0) && `${[ceasefire && '停戦中', protection && '相手の設立後保護期間中'].filter(Boolean).join('や')}は攻撃できません。表示された残りTickが過ぎるまで待ちましょう。`}開戦権限がない場合は勢力主・副主に相談してください。</p>
        <Flow steps={['設立', protection ? protection + ' Tick 保護' : '保護なし', '通常状態']} />
        <h4>停戦提案からの経過Tick（期限内に承認された場合）</h4>
        <Flow steps={[
          '提案 0 Tick',
          '回答期限 ' + proposal + ' Tick',
          grace ? '発効 ' + (proposal + grace) + ' Tick' : '期限と同時に発効',
          ceasefire ? '再宣戦可能 ' + (proposal + grace + ceasefire) + ' Tick' : '不可侵期間なし',
        ]} />

        <p class="guide-warning">他勢力のマスを奪う際に開戦を確定すると、勢力全体が交戦状態になります。{protection > 0 && '設立後の保護期間も即座に解除されます。'}</p>
        <p>期限内に承認された停戦は、<strong>提案の回答期限{grace ? `から${grace} Tick後` : 'と同時'}</strong>に発効します。早く承認しても発効は早まりません。承認は取り消せず、発効までは交戦が続きます。</p>
        <p><strong>条件付き停戦・交換条件</strong>: 個別停戦（1対1交戦）では、領土の部分割譲（各方向1件まで・両方向指定で領土交換）、相手の保護国化・自勢力の保護国化（1件まで）、当事国が宗主国となっている保護国の保護解除（複数可）を要求・提供できます。届いた提案に対して「条件を変えて逆提案」することもできます。条件の詳細と領土範囲は当事勢力のみに公開されます。発効時点で条件が1つでも不成立になった場合、停戦自体が不成立となり交戦を継続します（既に履行済みの条件はそのまま通過します）。</p>
        <Details label="失効・再提案・保護期間の細則">
          <ul class="help-list">
            <li>
              <strong>開戦・停戦</strong>: 非戦争状態の勢力マスを奪うと開戦確認ダイアログが出て宣戦布告となります（開戦権限が必要）。操作は「勢力」画面、状況の確認は「情勢」画面から行えます。
              提案から {proposal} Tick 以内に承認されないと自動失効します。
              {retry ? `失効から${retry} Tick後に再提案できます。` : '失効後はすぐに再提案できます。'}
              {(rulesCfg?.ceasefire_duration_ticks ?? 20) > 0
                ? ` 停戦発効後は ${rulesCfg?.ceasefire_duration_ticks ?? 20} Tick の間、双方とも攻撃・再宣戦できません。`
                : ' 現在は停戦期間なしの設定です。'}
            </li>
            <li>
              <strong>設立後保護期間</strong>:{' '}
              {(rulesCfg?.faction_protection_ticks ?? 20) > 0
                ? `勢力設立後 ${rulesCfg?.faction_protection_ticks ?? 20} Tick の間は他勢力から攻撃されません。開戦や同盟戦への参戦では、防衛側でも保護期間は即座に解除されます。`
                : '現在は設立後保護期間なしの設定です。'}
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
