import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import { api, ApiError, isUnknownOutcomeError, type ConfirmedActor } from '../../shared/api';
import {
  ceasefireTiming,
  campaignStats,
  campaignOpponents,
  groupWarsByCampaignId,
  hasJoinInvitation,
  isProtectorateNonAggression,
} from '../../shared/diplomacy';
import { UserProfile, Campaign, CampaignEvent, DiplomacyState, WarAction, WarParticipant } from '../../shared/protocol';
import { PeaceConference } from './PeaceConference';
import { WarCaptureBar } from './WarCaptureBar';

/** 任意参戦時の確認文言を「すぐ交戦する相手」と「停戦満了後に交戦し得る相手」に分けて構築する */
export function buildCampaignJoinConfirmMessage(
  members: ReadonlyArray<
    Pick<
      WarParticipant,
      'id' | 'name' | 'current_name' | 'attacking' | 'alive' | 'leader' | 'alliance_id'
    > &
    Partial<Pick<WarParticipant, 'joined' | 'protectorate_id' | 'protectorate_active'>>
  >,
  fid: number,
  diplomacy: Pick<DiplomacyState, 'wars' | 'truces' | 'alliances' | 'protectorates'>
): {
  immediate: string[];
  deferred: string[];
  immediateIds: number[];
  deferredIds: number[];
  message: string;
} | null {
  const { inTruce, atWar } = campaignOpponents(fid, diplomacy);
  const displayName = (m: { name: string; current_name?: string }) => m.current_name ?? m.name;
  const me = members.find((m) => m.id === fid);
  const joinAsAttacker = me ? Boolean(me.attacking) : true;
  const isProtActive = (m: { protectorate_id?: number | null; protectorate_active?: number | boolean }) =>
    m.protectorate_active != null ? Boolean(m.protectorate_active) : m.protectorate_id != null;
  const immediateMembers = members.filter(
    (m) =>
      Boolean(m.attacking) !== joinAsAttacker &&
      m.joined !== 0 &&
      m.alive &&
      m.leader &&
      (m.protectorate_id == null || isProtActive(m)) &&
      !isProtectorateNonAggression(diplomacy, fid, m.id) &&
      !inTruce.has(m.id) &&
      !atWar.has(m.id)
  );
  if (immediateMembers.length === 0) return null;
  const deferredMembers = members.filter(
    (m) =>
      Boolean(m.attacking) !== joinAsAttacker &&
      m.joined !== 0 &&
      m.alive &&
      ((m.protectorate_id == null && m.alliance_id != null) || isProtActive(m)) &&
      !isProtectorateNonAggression(diplomacy, fid, m.id) &&
      inTruce.has(m.id) &&
      !atWar.has(m.id)
  );
  const immediate = immediateMembers.map(displayName);
  const deferred = deferredMembers.map(displayName);
  const immediateIds = immediateMembers.map((m) => m.id).sort((a, b) => a - b);
  const deferredIds = deferredMembers.map((m) => m.id).sort((a, b) => a - b);
  const sideLabel = joinAsAttacker ? '侵略側' : '防衛側';
  const message =
    deferred.length > 0
      ? `すぐ交戦する相手: ${immediate.join('・')}\n停戦満了後に交戦し得る相手: ${deferred.join('・')}\n設立保護が解除されます。${sideLabel}で参戦しますか？`
      : `すぐ交戦する相手: ${immediate.join('・')}\n設立保護が解除されます。${sideLabel}で参戦しますか？`;
  return { immediate, deferred, immediateIds, deferredIds, message };
}

function campaignJoinPlan(c: Campaign, fid: number, diplomacy: DiplomacyState) {
  const members = c.members.filter(m => !c.closed?.some(([who, opp]) => who === fid && opp === m.id));
  return buildCampaignJoinConfirmMessage(members, fid, diplomacy);
}

export function canRequestJoin(
  c: Campaign, diplomacy: DiplomacyState,
  sender: (WarParticipant & { enemies: number[] }) | undefined, ally: WarParticipant,
) {
  return !!sender?.joined && sender.enemies.length > 0 && !!sender.alliance_id &&
    sender.alliance_id === ally.alliance_id && sender.attacking === ally.attacking &&
    !!ally.alive && !!ally.leader && !ally.joined && hasJoinInvitation(c, ally.id, diplomacy) &&
    campaignJoinPlan(c, ally.id, diplomacy) !== null;
}

export function campaignSideMembers<T extends Pick<WarParticipant, 'id' | 'attacking'>>(
  members: T[], attacking: boolean, primary: number
) {
  const side = members.filter(m => !!m.attacking === attacking);
  const index = side.findIndex(m => m.id === primary);
  if (index > 0) side.unshift(...side.splice(index, 1));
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

export function campaignTitle(c: Campaign, event?: CampaignEvent) {
  const original = (id: number) => c.members.find(m => m.id === id)?.name ?? '#' + id;
  const attackAlliance = event?.attack_alliance;
  const defenseAlliance = event?.defense_alliance;
  const left = (attackAlliance && c.attack_name) || original(c.attacker);
  const right = (defenseAlliance && c.defense_name) || original(c.defender);
  const prefix = event && event.round > 1 ? `第${event.round}次` : '';
  const pair = attackAlliance || defenseAlliance ? `${left}対${right}` : `${left}・${right}`;
  return { left, right, title: `${prefix}${pair}戦争` };
}

// 世界情勢だけで統合する。個別の参戦・停戦操作には元の名簿とIDを渡す。
export function worldCampaigns(campaigns: Campaign[]) {
  const groups = new Map<number, Campaign[]>();
  for (const c of campaigns) {
    const id = c.parent_id ?? c.id;
    const existing = groups.get(id);
    if (existing) existing.push(c);
    else groups.set(id, [c]);
  }
  return [...groups].map(([id, live]) => {
    const info = live.find(c => c.group_info)?.group_info;
    if (!info) return { campaign: live[0], sources: live };
    const sources = [...live, ...info.archived].sort((a, b) => a.id - b.id);
    const members = new Map<number, WarParticipant>();
    for (const c of [...info.archived, ...live]) {
      for (const m of c.members) {
        const prev = members.get(m.id);
        const entry = prev && !m.joined && (prev.joined ||
          (prev.alive && prev.leader && (!m.alive || !m.leader))) ? prev : m;
        members.set(m.id, {
          ...entry, captured: (prev?.captured ?? 0) + m.captured, lost: (prev?.lost ?? 0) + m.lost,
        });
      }
    }
    // 親の開戦名は最初の戦線に固定し、後続戦線の改名や終了で変えない。
    for (const id of [sources[0].attacker, sources[0].defender]) {
      const original = sources[0].members.find(m => m.id === id);
      const member = members.get(id);
      if (original && member) member.name = original.name;
    }
    const campaign: Campaign = {
      id, attacker: sources[0].attacker, defender: sources[0].defender,
      started_at: sources[0].started_at, attack_name: info.attack_name, defense_name: info.defense_name,
      members: [...members.values()], history: info.history, offers: [], waiting: live.flatMap(c => c.waiting),
    };
    return { campaign, sources };
  });
}

// 旧データでは開戦日時にシーズン番号が保存され、Date が "1" を2001年と解釈する。
export function campaignStart(c: Campaign, wars: DiplomacyState['wars']) {
  if (!/^\d+$/.test(c.started_at)) return c.started_at;
  return c.history?.[0]?.at ?? wars.find(w => w.war_id === c.id && !/^\d+$/.test(w.started_at) &&
    w.faction_a === Math.min(c.attacker, c.defender) &&
    w.faction_b === Math.max(c.attacker, c.defender))?.started_at ?? '';
}

function CampaignTimeline({ campaign, sources, pairs }: {
  campaign: Campaign; sources: Campaign[]; pairs: ReturnType<typeof groupWarsByCampaignId>;
}) {
  const merged = sources.length > 1;
  const events = (c: Campaign, parentEvent: boolean) => {
    const name = (id: number) => c.members.find(m => m.id === id)?.name ?? '#' + id;
    const opening = `${name(c.attacker)} → ${name(c.defender)} 開戦`;
    // 開戦と同時に統合した戦線には独立した戦争名がない。
    if (!c.history?.length) {
      return [{ at: campaignStart(c, pairs.get(c.id) ?? []), label: opening, title: '', promoted: false, source: c.id, parentEvent }];
    }
    return c.history.map((event, i) => {
      const { title } = campaignTitle(c, event);
      const previous = c.history?.[i - 1];
      const promoted = !!previous && (
        (event.attack_alliance > 0 && !previous.attack_alliance) ||
        (event.defense_alliance > 0 && !previous.defense_alliance)
      );
      const entrants = event.entrants?.length ? event.entrants : event.entrant != null ? [event.entrant] : [];
      const label = entrants.length > 0 ? `${entrants.map(name).join('・')}が参戦` : parentEvent ? '戦争統合'
        : event.at == null ? '記録開始時の戦況' : opening;
      return { at: event.at, label, title, promoted, source: c.id, parentEvent };
    });
  };
  const timeline = [
    ...(merged ? sources.flatMap(c => events(c, false)) : []),
    ...events(campaign, merged),
  ].sort((a, b) => {
    if (!a.at || !b.at) {
      if (a.parentEvent !== b.parentEvent) return Number(a.parentEvent) - Number(b.parentEvent);
      return Number(!!a.at) - Number(!!b.at);
    }
    return Date.parse(a.at) - Date.parse(b.at);
  });
  return <details>
    <summary>戦争の変遷</summary>
    {timeline.map(({ at, label, title, promoted, source, parentEvent }, i) => <div class="campaign-result" key={i}>
      <span class="muted-note">{at ? new Date(at).toLocaleString('ja-JP') : '記録開始時点'}</span>
      {' '}{merged && !parentEvent && `#${source} `}{label}
      {title && <div>{title}{promoted && 'に発展'}</div>}
    </div>)}
  </details>;
}

interface Props {
  visibleCampaigns?: Campaign[];
  pointUnit?: string;
  onPropose?: (partner: number, war: number, conference?: boolean) => void;
  diplomacy: DiplomacyState;
  actor?: (ConfirmedActor & Pick<UserProfile, 'season_id' | 'map_generation'>) | null;
  locked?: boolean;
  onInspectJointCeasefire?: (war: number, partner: number, offerId?: number) => void;
  onRefresh?: () => Promise<void>;
  onToast?: (message: string, kind: 'error' | 'success') => void;
}

// 要請は戦況を変更しない。送信中の排他と応答の有効範囲は候補行に限定する。
function JoinRequestButton({ actor, war, warTitle, recipient, name, locked, onRefresh, onToast }:
  Pick<Props, 'locked' | 'onRefresh' | 'onToast'> & {
    actor: ConfirmedActor; war: number; warTitle: string; recipient: number; name: string;
  }) {
  const [sending, setSending] = useState(false);
  const [message, setMessage] = useState('');
  const [retryAt, setRetryAt] = useState(0);
  const pending = useRef(false);
  const deadline = useRef(0);
  const cooldown = (ms: unknown) => {
    const delay = typeof ms === 'number' && Number.isFinite(ms) && ms > 0 ? ms : 300_000;
    deadline.current = Date.now() + delay;
    setRetryAt(deadline.current);
  };
  useLayoutEffect(() => {
    if (!retryAt) return;
    const timer = setTimeout(() => {
      deadline.current = 0;
      setRetryAt(0);
      setMessage('再送できます');
    }, Math.max(0, retryAt - Date.now()));
    return () => clearTimeout(timer);
  }, [retryAt]);
  const active = useRef(true);
  useLayoutEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);
  const send = async () => {
    if (locked || pending.current || deadline.current > Date.now() ||
        !window.confirm(`「${name}」の勢力主・副主に「${warTitle}」への参戦要請を送りますか？参戦は任意です。`)) return;
    pending.current = true;
    setSending(true);
    setMessage('送信中…');
    try {
      const result = await api.changeCampaign(war, { action: 'request_join', recipient }, actor);
      if (!active.current) return;
      if (result?.ok !== true) throw new ApiError(0, '送信結果を確認できません');
      cooldown(result.retry_after_ms);
      setMessage('参戦要請を送りました');
      onToast?.('参戦要請を送りました', 'success');
    } catch (err) {
      if (!active.current) return;
      const error = err instanceof ApiError ? err : null;
      const limited = error?.status === 429 && error.code === 'join_request_cooldown';
      if (limited) cooldown((error.data as { retry_after_ms?: number } | null)?.retry_after_ms);
      const reason = limited ? '同盟から要請済みです'
        : error?.status === 401 ? 'ログイン情報を確認してください'
        : error?.code === 'actor_changed' ? '本人情報が変わりました。再確認してください'
        : error?.status === 409 ? '参戦資格または戦況が変わりました'
        : isUnknownOutcomeError(err) ? '通信エラーで送信結果を確認できません'
        : error?.message || '参戦要請に失敗しました';
      setMessage(reason);
      onToast?.(reason, 'error');
      if (err instanceof ApiError && [401, 403, 409].includes(err.status)) {
        void onRefresh?.().catch(() => {
          if (active.current) onToast?.('戦況の再取得に失敗しました', 'error');
        });
      }
    } finally {
      pending.current = false;
      if (active.current) setSending(false);
    }
  };
  return <>
    <button class="btn" disabled={locked || sending || retryAt > 0} onClick={send}>参戦要請を送る</button>
    <small role="status" class="muted-note">{message}
      {retryAt > 0 && `（${new Date(retryAt).toLocaleTimeString('ja-JP', { hour12: false })} から再送可）`}
    </small>
  </>;
}

export function ceasefireScope(
  pairs: [number, number][] | null | undefined, fid: number | undefined,
  name: (id: number) => string, waiting: [number, number][],
): string {
  if (!pairs) return '旧形式の予約です。発効時の代表資格で判定します。';
  const waits = new Set(waiting.map(([a, b]) => Math.min(a, b) + ':' + Math.max(a, b)));
  const list = pairs.map(([a, b]) => name(a) + '－' + name(b) +
    (waits.has(a + ':' + b) ? '（待機解除）' : '（交戦終了）'));
  const own = fid && pairs.some(pair => pair.includes(fid));
  return '対象 ' + list.join('、') + '。' + (fid && !own ? '自勢力は対象外です。' : '') +
    '対象外の交戦・待機は続きます。';
}

export function Campaigns({visibleCampaigns, diplomacy, pointUnit, actor, locked, onRefresh, onToast, onPropose, onInspectJointCeasefire}: Props) {
  const [busy, setBusy] = useState(false);
  const fid = actor?.faction_id;
  const disabled = busy || locked;
  const pairs = groupWarsByCampaignId(diplomacy.wars);
  const campaigns = diplomacy.campaigns ?? [];
  const parentTitles = new Map<number, string>();
  if (actor && campaigns.some(c => c.parent_id != null)) {
    for (const { campaign } of worldCampaigns(campaigns)) {
      const event = campaign.history?.at(-1);
      if (event && campaign.parent_id == null) parentTitles.set(campaign.id, campaignTitle(campaign, event).title);
    }
  }
  const cards = actor ? (visibleCampaigns ?? campaigns).map(c => ({ campaign: c, sources: [c] })) : worldCampaigns(campaigns);
  return <>{cards.map(({ campaign: c, sources }) => {
    // 勢力画面の単独戦は従来の個別停戦欄で扱う（ただし保護国防衛戦は戦役カードで表示する）。
    const hasProtectorateDefense = c.members.some(m => m.protectorate_id != null);
    if (actor && c.attack_name == null && c.defense_name == null && !hasProtectorateDefense) return null;
    const startedAt = campaignStart(sources[0], pairs.get(sources[0].id) ?? []);
    const ids = new Set(sources.map(s => s.id));
    const defenders = new Set(sources.map(s => s.defender));
    const attackers = new Set(sources.map(s => s.attacker));
    const wars = sources.length === 1 ? pairs.get(c.id) ?? []
      : sources.flatMap(s => (pairs.get(s.id) ?? []).map(w => ({ ...w, war_id: c.id })));
    const {members, roster, leaders, representatives, attack, defense, joint} = campaignStats(c, wars);
    const latest = c.history?.at(-1);
    const display = campaignTitle(c, latest);
    const heading = latest && display;
    const parentTitle = c.parent_id == null ? null : parentTitles.get(c.parent_id) ?? `統合戦争#${c.parent_id}`;
    const warTitle = !latest && parentTitle ? `${parentTitle}（戦線#${c.id}）` : display.title;
    const active = members.filter(m => m.enemies.length > 0).length;
    const me = fid ? roster.get(fid) : undefined;
    const leader = !!fid && leaders.has(fid);
    const canJoin = !!fid && hasJoinInvitation(c, fid, diplomacy);
    const incoming = c.offers.filter(p => p.to === fid);
    const outgoing = c.offers.filter(p => p.from === fid);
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
    const joinPlan = canJoin && fid ? campaignJoinPlan(c, fid, diplomacy) : null;
    const cease = '承認後も発効まで交戦は続きます。承認時に合意した交戦・参戦待機のうち、発効時も双方の参戦資格が有効な組だけを終了します。後から加わった交戦・待機は続きます。';
    const otherWars = new Set<number>();
    const checkOtherWars = members.some(m => m.joined && !m.enemies.length);
    for (const w of checkOtherWars ? diplomacy.wars : []) {
      if (w.war_id != null && ids.has(w.war_id)) continue;
      const a = roster.get(w.faction_a);
      const b = roster.get(w.faction_b);
      if (a && b && a.attacking !== b.attacking) {
        otherWars.add(a.id);
        otherWars.add(b.id);
      }
    }
    // 統合戦争では、現在も参戦権のある戦線が一つでも残っている国だけを候補にする。
    const eligible = new Set<number>();
    for (const source of sources) {
      for (const m of source.members) {
        if (!m.joined && m.alive && m.leader && hasJoinInvitation(source, m.id, diplomacy)) eligible.add(m.id);
      }
    }
    const side = (attacking: boolean) => {
      const primary = attacking ? c.attacker : c.defender;
      const primaries = attacking ? attackers : defenders;
      const { visible, candidates } = splitCampaignMembers(campaignSideMembers(members, attacking, primary)
        .filter(m => m.joined || eligible.has(m.id)));
      if (primaries.size > 1) {
        visible.sort((a, b) => Number(primaries.has(b.id)) - Number(primaries.has(a.id)));
      }
      const row = (m: typeof members[number]) => {
        const wait = c.waiting.some(pair => pair.includes(m.id));
        const status = !m.alive ? '滅亡' : !m.leader ? '脱退済み' : !m.joined ? '未参戦'
          : !m.enemies.length ? (wait ? '停戦待機' : otherWars.has(m.id) ? '別の戦争で交戦中' : '停戦済み')
          : attackers.has(m.id) ? '宣戦国'
          : defenders.has(m.id) ? (hasProtectorateDefense ? '保護国・被侵略' : '被侵略国')
          : m.protectorate_id != null ? '宗主国・自動参戦'
          : attacking ? '途中参戦' : '自動参戦';
        const isPrimary = primaries.has(m.id);
        const primaryLabel = attacking ? '宣戦国' : '被侵略国';
        const rowClass = !isPrimary ? 'campaign-row'
          : attacking ? 'campaign-row campaign-declarer' : 'campaign-row campaign-target';
        return <div class={rowClass} key={m.id}>
          <span>{m.current_name ?? m.name}</span><small class="muted-note">{isPrimary && status !== primaryLabel ? `${primaryLabel}・${status}` : status}</small>
          {actor && canRequestJoin(c, diplomacy, me, m) && <JoinRequestButton
            key={JSON.stringify([actor.id, actor.logout_id, actor.faction_id, actor.season_id, actor.map_generation, diplomacy.season_id,
              diplomacy.map_generation, c.id, m.id])}
            actor={actor} war={c.id} warTitle={warTitle} recipient={m.id} name={name(m.id)} locked={disabled}
            onRefresh={onRefresh} onToast={onToast} />}
        </div>;
      };
      return <div class="campaign-side">
        <b class={attacking ? 'war-col-attacker' : 'war-col-defender'}>{attacking ? '侵略側' : '防衛側'}</b>
        {visible.map(row)}
        {candidates.length > 0 && <details class="campaign-result">
          <summary>任意参戦候補（{candidates.length}か国）</summary>
          {candidates.map(row)}
        </details>}
      </div>;
    };
    return <section class="campaign-card" key={c.id}>
      <div class="campaign-row">
        <b>{(latest || !parentTitle) && <span class="muted-note">#{c.id}　</span>}{warTitle}</b>
        {heading && <strong>{active}か国参戦</strong>}
        {actor && latest && parentTitle && <span class="muted-note">「{parentTitle}」の個別戦線</span>}
      </div>
      <div class="campaign-row">
        {heading && <span>
          <span class="war-col-attacker">{latest.attack_alliance
            ? heading.left + '（' + [...attackers].map(name).join('・') + '）' : name(c.attacker)}</span>
          {' → '}
          <span class="war-col-defender">{latest.defense_alliance
            ? heading.right + '（' + [...defenders].map(name).join('・') + '）' : name(c.defender)}</span>
        </span>}
        <span class="muted-note">{startedAt ? new Date(startedAt).toLocaleString('ja-JP') + ' 開戦' : '開戦日時不明'}</span>
      </div>
      <WarCaptureBar variant="world" leftCount={attack} rightCount={defense}
        leftText={`侵略側 奪取 ${attack.toLocaleString()} マス`} rightText={`防衛側 奪取 ${defense.toLocaleString()} マス`} />
      <div class="campaign-sides">{side(true)}{side(false)}</div>
      {actor && fid && joint.size > 0 && (leader || me?.enemies.length) ? <PeaceConference
        key={JSON.stringify([actor.id, actor.logout_id, fid, actor.season_id, actor.map_generation, diplomacy.season_id, diplomacy.map_generation, c.id])}
        actor={actor} pointUnit={pointUnit} war={c.id} name={name} locked={!!disabled} onToast={onToast} onRefresh={onRefresh}
        onPropose={onPropose} opponents={[...joint].flatMap(w => w.faction_a === fid ? [w.faction_b] : w.faction_b === fid ? [w.faction_a] : [])}
        representatives={leader && (c.schedules || c.effective_in == null)
          ? [...(representatives.get(fid) ?? [])].filter(id => !incoming.some(o => o.from === id)
            && !outgoing.some(o => o.to === id)
            && !c.schedules?.some(p => (p.from === fid && p.to === id) || (p.to === fid && p.from === id)))
          : []} /> : null}
      {(heading || c.parent_id != null) && <CampaignTimeline campaign={c} sources={sources} pairs={pairs} />}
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
          (c.schedules?.some(s => s.pairs?.length)
            ? '今回の参戦で始まる交戦・待機は、承認済みの一括停戦の対象外です。\n' : '') + joinPlan.message
        )}>参戦する</button>}
      {sources.map(s => s.schedules?.map(p => <strong key={s.id+'-'+p.from+'-'+p.to}>
        {name(p.from)}・{name(p.to)} 一括停戦発効まであと {p.effective_in} Tick
        {!!p.changed && <span>（代表または講和当事国の参戦状況が変わったため、このままでは不成立）</span>}
        {!!p.conditional && !p.changed && (fid === p.from || fid === p.to) && <button class="btn" disabled={disabled}
          onClick={() => onInspectJointCeasefire?.(s.id, fid === p.from ? p.to : p.from)}>一括停戦の条件を確認</button>}
        <br />{ceasefireScope(p.pairs, fid, name, s.waiting)}
      </strong>) ?? (s.effective_in != null && <strong key={s.id}>一括停戦発効まであと {s.effective_in} Tick</strong>))}
      {leader && (c.schedules || c.effective_in == null) && <>
        {outgoing.map(o => <div key={o.id}>{name(o.to)} に一括停戦提案中{ceasefireTiming(o)}
          {!!o.conditional && <button class="btn" disabled={disabled} onClick={() => onInspectJointCeasefire?.(c.id, o.to, o.id)}>条件を確認</button>}
          <button class="btn" disabled={disabled} onClick={() => act({action:'cancel',offer_id:o.id})}>一括停戦の提案を取消</button></div>)}
        {incoming.map(offer => <div key={offer.id}>{name(offer.from)} から一括停戦の提案が届いています。{ceasefireTiming(offer)}{' '}
          {offer.conditional ? <button class="btn btn-primary" disabled={disabled || !onInspectJointCeasefire}
            onClick={() => onInspectJointCeasefire?.(c.id, offer.from, offer.id)}>条件を確認して回答</button> :
          <button class="btn btn-primary" disabled={disabled} onClick={() => act({action:'respond',offer_id:offer.id,accept:true},name(offer.from)+" との停戦です。"+cease)}>承認</button>}{' '}
          <button class="btn" disabled={disabled} onClick={() => act({action:'respond',offer_id:offer.id,accept:false})}>拒否</button>
        </div>)}
      </>}
    </section>;
  })}</>;
}
