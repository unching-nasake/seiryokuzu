import { useState } from 'preact/hooks';
import { api, type ConfirmedActor } from '../../shared/api';
import { ceasefireTiming, campaignStats, campaignOpponents, hasJoinInvitation } from '../../shared/diplomacy';
import { Campaign, CampaignEvent, DiplomacyState, WarAction, WarParticipant } from '../../shared/protocol';
import { WarCaptureBar } from './WarCaptureBar';

/** 任意参戦時の確認文言を「すぐ交戦する相手」と「停戦満了後に交戦し得る相手」に分けて構築する */
export function buildCampaignJoinConfirmMessage(
  members: ReadonlyArray<
    Pick<
      WarParticipant,
      'id' | 'name' | 'current_name' | 'attacking' | 'alive' | 'leader' | 'alliance_id'
    >
  >,
  fid: number,
  diplomacy: Pick<DiplomacyState, 'wars' | 'truces'>
): {
  immediate: string[];
  deferred: string[];
  immediateIds: number[];
  deferredIds: number[];
  message: string;
} | null {
  const { inTruce, atWar } = campaignOpponents(fid, diplomacy);
  const displayName = (m: { name: string; current_name?: string }) => m.current_name ?? m.name;
  const immediateMembers = members.filter(
    (m) => !m.attacking && m.alive && m.leader && !inTruce.has(m.id) && !atWar.has(m.id)
  );
  if (immediateMembers.length === 0) return null;
  // server/src/db/wars.rs::join_invited の war_wait 登録条件 (d.attacking=0 AND d.alive AND d.alliance_id IS NOT NULL) に合わせる
  const deferredMembers = members.filter(
    (m) =>
      !m.attacking &&
      m.alive &&
      m.alliance_id != null &&
      inTruce.has(m.id) &&
      !atWar.has(m.id)
  );
  const immediate = immediateMembers.map(displayName);
  const deferred = deferredMembers.map(displayName);
  const immediateIds = immediateMembers.map((m) => m.id).sort((a, b) => a - b);
  const deferredIds = deferredMembers.map((m) => m.id).sort((a, b) => a - b);
  const message =
    deferred.length > 0
      ? `すぐ交戦する相手: ${immediate.join('・')}\n停戦満了後に交戦し得る相手: ${deferred.join('・')}\n設立保護が解除されます。侵略側で参戦しますか？`
      : `すぐ交戦する相手: ${immediate.join('・')}\n設立保護が解除されます。侵略側で参戦しますか？`;
  return { immediate, deferred, immediateIds, deferredIds, message };
}

export function campaignSideMembers<T extends Pick<WarParticipant, 'id' | 'attacking'>>(
  members: T[], attacking: boolean, defender: number
) {
  const side = members.filter(m => !!m.attacking === attacking);
  if (!attacking) {
    const index = side.findIndex(m => m.id === defender);
    if (index > 0) side.unshift(...side.splice(index, 1));
  }
  return side;
}

export function splitCampaignMembers<T extends Pick<WarParticipant, 'alive' | 'leader' | 'joined'>>(side: T[]) {
  const visible: T[] = [];
  const candidates: T[] = [];
  for (const m of side) {
    if (m.alive && m.leader && !m.joined) candidates.push(m);
    else visible.push(m);
  }
  return { visible, candidates };
}

export function campaignTitle(c: Campaign, event: CampaignEvent) {
  const original = (id: number) => c.members.find(m => m.id === id)?.name ?? '#' + id;
  const left = (event.attack_alliance && c.attack_name) || original(c.attacker);
  const right = (event.defense_alliance && c.defense_name) || original(c.defender);
  const prefix = event.round > 1 ? `第${event.round}次` : '';
  const scale = event.peak >= 5 ? '大戦' : event.peak >= 3 ? '地域戦争' : '局地戦争';
  const pair = event.attack_alliance || event.defense_alliance ? `${left}対${right}` : `${left}・${right}`;
  const title = event.world ? `第${event.world}次世界大戦` : `${prefix}${pair}${scale}`;
  return { left, right, title };
}

function CampaignTimeline({ campaign }: { campaign: Campaign }) {
  return <details>
    <summary>戦争の変遷</summary>
    {campaign.history?.map((event, i) => {
      const { title } = campaignTitle(campaign, event);
      const previous = campaign.history?.[i - 1];
      const promoted = previous && event.world > 0 && !previous.world;
      const entrant = campaign.members.find(m => m.id === event.entrant);
      return <div class="campaign-result" key={i}>
        <span class="muted-note">{event.at ? new Date(event.at).toLocaleString('ja-JP') : '記録開始時点'}</span>
        {' '}{entrant ? `${entrant.name}が参戦` : event.at ? '開戦' : ''}
        <div>{title}{promoted && 'に発展'}</div>
      </div>;
    })}
  </details>;
}

interface Props {
  diplomacy: DiplomacyState;
  actor?: ConfirmedActor | null;
  locked?: boolean;
  onRefresh?: () => Promise<void>;
  onToast?: (message: string, kind: 'error' | 'success') => void;
}

export function Campaigns({diplomacy, actor, locked, onRefresh, onToast}: Props) {
  const [busy, setBusy] = useState(false);
  const fid = actor?.faction_id;
  const disabled = busy || locked;
  const pairs = new Map<number, DiplomacyState['wars']>();
  for (const w of diplomacy.wars) {
    if (w.war_id == null) continue;
    const list = pairs.get(w.war_id);
    if (list) list.push(w);
    else pairs.set(w.war_id, [w]);
  }
  return <>{diplomacy.campaigns?.map(c => {
    // 勢力画面の単独戦は従来の個別停戦欄で扱う。
    if (actor && c.attack_name == null && c.defense_name == null) return null;
    const {members, roster, leaders, attack, defense} = campaignStats(c, pairs.get(c.id) ?? []);
    const latest = c.history?.at(-1);
    const heading = latest && campaignTitle(c, latest);
    const active = members.filter(m => m.enemies.length > 0).length;
    const me = fid ? roster.get(fid) : undefined;
    const leader = !!fid && leaders.has(fid);
    const canJoin = !!fid && hasJoinInvitation(c, fid, diplomacy);
    const incoming = c.offers.find(p => p.to === fid);
    const outgoing = c.offers.find(p => p.from === fid);
    if (fid && !me && !leader) return null;
    const act = async (action: WarAction, warning?: string) => {
      if (!actor || disabled || (warning && !window.confirm(warning))) return;
      setBusy(true);
      try {
        await api.changeCampaign(c.id, action, actor);
        onToast?.('戦況を更新しました', 'success');
      } catch (err) {
        onToast?.((err as Error).message, 'error');
      } finally {
        await onRefresh?.().catch(() => onToast?.('戦況の再取得に失敗しました', 'error'));
        setBusy(false);
      }
    };
    const name = (id: number) => {
      const m = roster.get(id);
      return m ? (m.current_name ?? m.name) : '#' + id;
    };
    const joinPlan = canJoin && fid ? buildCampaignJoinConfirmMessage(members, fid, diplomacy) : null;
    const cease = '承認後も発効まで交戦は続きます。発効時に同盟に残る参戦勢力の交戦を一括で終了します。脱退済みの勢力との戦争は継続します。';
    const otherWars = new Set<number>();
    const checkOtherWars = members.some(m => m.joined && !m.enemies.length);
    for (const w of checkOtherWars ? diplomacy.wars : []) {
      if (w.war_id === c.id) continue;
      const a = roster.get(w.faction_a);
      const b = roster.get(w.faction_b);
      if (a && b && a.attacking !== b.attacking) {
        otherWars.add(a.id);
        otherWars.add(b.id);
      }
    }
    const side = (attacking: boolean) => {
      const { visible, candidates } = splitCampaignMembers(campaignSideMembers(members, attacking, c.defender));
      const row = (m: typeof members[number]) => {
        const wait = c.waiting.some(pair => pair.includes(m.id));
        const status = !m.alive ? '滅亡' : !m.leader ? '脱退済み' : !m.joined ? '未参戦'
          : !m.enemies.length ? (wait ? '停戦待機' : otherWars.has(m.id) ? '別の戦争で交戦中' : '停戦済み')
          : m.id === c.attacker ? '宣戦国' : m.id === c.defender ? '被侵略国' : attacking ? '途中参戦' : '自動参戦';
        const target = !attacking && m.id === c.defender;
        return <div class={target ? 'campaign-row campaign-target' : 'campaign-row'} key={m.id}>
          <span>{m.current_name ?? m.name}</span><small class="muted-note">{target && status !== '被侵略国' ? `被侵略国・${status}` : status}</small>
        </div>;
      };
      return <div class="campaign-side">
        <b class={attacking ? 'war-col-attacker' : 'war-col-defender'}>{attacking ? '侵略側' : '防衛側'}</b>
        {visible.map(row)}
        {candidates.length > 0 && <details class="campaign-result">
          <summary>参戦可能性国（{candidates.length}か国）</summary>
          {candidates.map(row)}
        </details>}
      </div>;
    };
    return <section class="campaign-card" key={c.id}>
      <div class="campaign-row">
        <b><span class="muted-note">#{c.id}</span>　{heading ? heading.title : <>
          <span class="war-col-attacker">{c.attack_name ?? name(c.attacker)}</span> vs <span class="war-col-defender">{c.defense_name ?? name(c.defender)}</span>
        </>}</b>
        {heading && <strong>{active}か国参戦</strong>}
      </div>
      <div class="campaign-row">
        {heading && <span>
          <span class="war-col-attacker">{latest.attack_alliance ? heading.left + '（' + name(c.attacker) + '）' : name(c.attacker)}</span>
          {' → '}
          <span class="war-col-defender">{latest.defense_alliance ? heading.right + '（' + name(c.defender) + '）' : name(c.defender)}</span>
        </span>}
        <span class="muted-note">{new Date(c.started_at).toLocaleString('ja-JP')} 開戦</span>
      </div>
      <WarCaptureBar variant="world" leftCount={attack} rightCount={defense}
        leftText={`侵略側 奪取 ${attack.toLocaleString()} マス`} rightText={`防衛側 奪取 ${defense.toLocaleString()} マス`} />
      <div class="campaign-sides">{side(true)}{side(false)}</div>
      {heading && <CampaignTimeline campaign={c} />}
      <details>
        <summary>勢力別戦績・交戦相手</summary>
        {members.filter(m => m.joined).map(m => <div class="campaign-result" key={m.id}>
          <div class="campaign-row">
            <b class={m.attacking ? 'war-col-attacker' : 'war-col-defender'}>{m.current_name ?? m.name}</b>
            <span>奪取 {m.captured.toLocaleString()} ／ 被奪取 {m.lost.toLocaleString()}</span>
          </div>
          <span class="muted-note">交戦相手　</span>{m.enemies.map(name).join('・') || 'なし'}
        </div>)}
        {c.waiting.map(([a,b]) => <p key={a+'-'+b}>{name(a)} と {name(b)} は停戦期間満了後に交戦予定</p>)}
      </details>
      {!!canJoin && !joinPlan && <p>防衛側の全勢力と停戦中または交戦中のため、現在は参戦できません。</p>}
      {!!canJoin && joinPlan && <button class="btn btn-primary" disabled={disabled}
        onClick={() => act(
          {
            action: 'join',
            expected_immediate: joinPlan.immediateIds,
            expected_waiting: joinPlan.deferredIds,
          },
          joinPlan.message
        )}>参戦する</button>}
      {c.effective_in != null && <strong>一括停戦発効まであと {c.effective_in} Tick</strong>}
      {leader && c.effective_in == null && <>
        {outgoing && <div>一括停戦提案中{ceasefireTiming(outgoing)}</div>}
        {incoming && <div>一括停戦の提案が届いています。{ceasefireTiming(incoming)}{' '}
          <button class="btn btn-primary" disabled={disabled} onClick={() => act({action:'respond',offer_id:incoming.id,accept:true},cease)}>承認</button>{' '}
          <button class="btn" disabled={disabled} onClick={() => act({action:'respond',offer_id:incoming.id,accept:false})}>拒否</button>
        </div>}
        {outgoing ? <button class="btn" disabled={disabled} onClick={() => act({action:'cancel',offer_id:outgoing.id})}>一括停戦の提案を取消</button>
          : !incoming && <button class="btn" disabled={disabled} onClick={() => act({action:'propose'},cease+' 提案しますか？')}>一括停戦を提案</button>}
      </>}
    </section>;
  })}</>;
}
