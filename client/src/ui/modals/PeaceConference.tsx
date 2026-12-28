import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import { conferenceReader, watchConference } from '../../shared/conferenceSync';
import { api, type ConfirmedActor } from '../../shared/api';
import { DEFAULT_POINT_UNIT, type PeaceDemand, type UserProfile, type WarAction } from '../../shared/protocol';

type Decision = Extract<WarAction, { action: 'decide' }>['decision'];
interface Props {
  actor: ConfirmedActor & Pick<UserProfile, 'season_id' | 'map_generation'>;
  pointUnit?: string;
  war: number;
  name: (id: number) => string;
  opponents: number[];
  representatives: number[];
  locked: boolean;
  onPropose?: (target: number, war: number, conference: boolean) => void;
  onToast?: (message: string, kind: 'error' | 'success') => void;
  onRefresh?: () => Promise<void>;
}

export function conferenceBundle(rows: PeaceDemand[], fid: number, other: number) {
  return rows.filter(d => d.adopted && d.agreed && d.offer_id == null &&
    ((d.own_rep === fid && d.enemy_rep === other) || (d.own_rep === other && d.enemy_rep === fid)));
}

function Area({actor, war, id, index, count}: Pick<Props,'actor'|'war'> & {id:number; index:number; count:number}) {
  const [open, setOpen] = useState(false);
  const [spans, setSpans] = useState<[number, number, number][] | null>(null);
  const [error, setError] = useState('');
  const pending = useRef(false);
  async function toggle(value: boolean) {
    setOpen(value);
    if (!value || pending.current || spans) return;
    pending.current = true;
    setError('');
    try {
      const result = await api.changeCampaign(war, {action:'conference_detail', demand_id:id}, actor);
      const row = result.demands?.[0];
      const term = row?.terms[index];
      if (result.user_id !== actor.id || result.faction_id !== actor.faction_id || result.war_id !== war ||
          result.season_id !== actor.season_id || result.map_generation !== actor.map_generation ||
          row?.id !== id || term?.kind !== 'cession' || !term.spans.length) throw new Error('要求を再確認してください');
      setSpans(term.spans);
    } catch (e) { setError(e instanceof Error ? e.message : '範囲を取得できませんでした'); }
    finally { pending.current = false; }
  }
  return <details onToggle={e => void toggle(e.currentTarget.open)}>
    <summary>割譲範囲 {count.toLocaleString()} マス</summary>
    {open && (spans ? <AreaMap spans={spans} /> : error || '取得中…')}
  </details>;
}

function AreaMap({ spans }: { spans: [number, number, number][] }) {
  let left = Infinity, right = 0, top = Infinity, bottom = 0, count = 0;
  for (const [y, x, end] of spans) {
    left = Math.min(left, x);
    right = Math.max(right, end);
    top = Math.min(top, y);
    bottom = Math.max(bottom, y);
    count += end - x + 1;
  }
  return <div>
    {count.toLocaleString()} マス（x {left}～{right}、y {top}～{bottom}）
    <svg width="100%" height="130" viewBox={`${left} ${top} ${right-left+1} ${bottom-top+1}`} role="img" aria-label="割譲範囲">
      <path fill="currentColor" d={spans.map(([y,x,end]) => `M${x} ${y}h${end-x+1}v1H${x}Z`).join('')} />
    </svg>
    <div style={{maxHeight: '6rem', overflow: 'auto'}}>{spans.map(([y,x,end]) => `y=${y} / x=${x}～${end}`).join('、')}</div>
  </div>;
}

export function PeaceConference({actor, pointUnit = DEFAULT_POINT_UNIT, war, name, opponents, representatives, locked, onPropose, onToast, onRefresh}: Props) {
  const [rows, setRows] = useState<PeaceDemand[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const alive = useRef(true);
  const expanded = useRef(false);
  const [loading, setLoading] = useState(false);
  const [readError, setReadError] = useState('');
  const reader = useRef<ReturnType<typeof conferenceReader<PeaceDemand[]>> | null>(null);
  const fid = actor.faction_id;
  const disabled = locked || busy || loading;
  const refresh = async () => {
    const current = reader.current;
    if (!current || !expanded.current) return;
    setLoading(true);
    await current.refresh();
    if (reader.current === current) setLoading(false);
  };
  // 親のkeyでセッション・所属・戦役・盤面世代ごとに再生成される。
  useLayoutEffect(() => {
    alive.current = true;
    const current = conferenceReader(async () => {
      const result = await api.changeCampaign(war, {action:'conference'}, actor);
      if (result.season_id !== actor.season_id || result.map_generation !== actor.map_generation ||
          result.user_id !== actor.id || result.faction_id !== fid || result.war_id !== war) {
        throw new Error('戦役または本人情報が変わりました。画面を更新してください');
      }
      return result.demands ?? [];
    }, data => { if (expanded.current) setRows(data); setReadError(''); }, e => {
      setRows([]);
      setReadError(e instanceof Error ? e.message : '講和会議を取得できませんでした');
    });
    reader.current = current;
    const stop = watchConference(actor, war, () => void refresh());
    return () => {
      alive.current = false;
      stop();
      current.dispose();
      reader.current = null;
    };
  }, []);
  async function run(action: WarAction) {
    if (disabled) return;
    if (action.action === 'decide' && action.decision === 'agree' &&
        !window.confirm(`要求 #${action.demand_id} の全条件に同意しますか？ 代表が正式提案した後は撤回できません。`)) return;
    setBusy(true);
    setError('');
    try {
      await api.changeCampaign(war, action, actor);
      if (!alive.current) return;
      const proposed = action.action === 'convene' || action.action === 'propose_to';
      onToast?.(proposed ? '講和案を正式に提案しました' : '講和会議を更新しました', 'success');
      if (proposed) await onRefresh?.();
    } catch (e) {
      if (alive.current) setError(e instanceof Error ? e.message : '講和会議を更新できませんでした');
    } finally {
      if (alive.current) await refresh();
      if (alive.current) setBusy(false);
    }
  }
  return <details class="campaign-result" onToggle={e => {
    expanded.current = e.currentTarget.open;
    if (expanded.current) void refresh();
    else setRows([]);
  }}>
    <summary>講和会議</summary>
    <p class="muted-note">要求提出 → 自陣営代表が採用 → 対象国が同意 → 両代表が決裁。正式提案後は各国で撤回できません。</p>
    <div class="campaign-row">
      <button class="btn btn-sm" disabled={busy || loading} onClick={() => { setError(''); void refresh(); }}>{busy || loading ? '更新中…' : '更新'}</button>
      {opponents.map(id => <button key={id} class="btn btn-sm" disabled={disabled || !onPropose || rows.some(d => d.author === fid && d.target === id)}
        onClick={() => onPropose?.(id, war, true)}>{name(id)} に要求</button>)}
    </div>
    {(error || readError) ? <p role="alert">{error || readError}</p> : !rows.length && !busy && !loading && <p class="muted-note">現在確認できる要求はありません。</p>}
    {rows.map(d => {
      const button = (decision: Decision, text: string) => <button class="btn btn-sm" disabled={disabled}
        onClick={() => run({action:'decide', demand_id:d.id, decision})}>{text}</button>;
      return <div class="campaign-result" key={d.id}>
        <strong>#{d.id}　{name(d.author)} から {name(d.target)} への要求</strong>
        <div class="muted-note">{d.offer_id != null ? '正式提案中' : d.agreed ? '対象国同意済み' : d.adopted ? '対象国の同意待ち' : '代表の採用待ち'}</div>
        {d.terms.map((t,i) => <div key={i}>
          {t.kind === 'cession' ? <>{name(t.from_faction_id)} → {name(t.to_faction_id)} <Area actor={actor} war={war} id={d.id} index={i} count={t.cell_count ?? 0} /></>
            : t.kind === 'disband_alliance' ? `${name(t.faction_id)} が同盟「${t.alliance_name ?? '#' + t.alliance_id}」を解散`
            : t.kind === 'alliance_ban' ? `${name(t.faction_id)} の同盟加入・設立禁止（${t.ticks} Tick）`
            : t.kind === 'point_transfer' ? `${name(t.from_faction_id)} → ${name(t.to_faction_id)}　賠償 ${t.amount.toLocaleString()}${pointUnit}`
            : `${name(t.suzerain_faction_id)} による ${name(t.protectorate_faction_id)} の${t.kind === 'protectorate' ? '保護国化' : '保護解除'}`}
        </div>)}
        {d.offer_id == null && <div class="campaign-row">
          {fid === d.author && button('withdraw','取り下げ')}
          {fid === d.own_rep && (d.adopted ? button('drop','採用取消') : button('adopt','採用'))}
          {fid === d.target && d.adopted && !d.agreed && button('agree','この内容に同意')}
          {fid === d.target && d.adopted && (d.agreed ? button('revoke','同意撤回') : button('refuse','拒否'))}
        </div>}
      </div>;
    })}
    {representatives.map(other => <button key={`unconditional-${other}`} class="btn" disabled={disabled}
      onClick={() => {
        if (window.confirm(`${name(other)} に無条件の一括停戦を提案しますか？ 同意済みの要求も含めません。相手の承認後も発効までは交戦が続きます。`))
          void run({action:'propose_to', recipient:other});
      }}>{name(other)} に無条件の一括停戦を提案</button>)}
    {representatives.map(other => {
      const ids = conferenceBundle(rows, fid, other).map(d => d.id);
      if (ids.length > 40) return <p role="alert" key={other}>{name(other)} との要求は40件までです。採用件数を減らしてください。</p>;
      return ids.length > 0 && <button key={other} class="btn btn-primary" disabled={disabled}
        onClick={() => {
          if (window.confirm(`同意済みの要求（#${ids.join('、#')}）をすべて承認し、${name(other)} に一括停戦を正式提案しますか？ 未同意の要求は含まれません。`))
            void run({action:'convene', recipient:other, demands:ids});
        }}>{name(other)} に同意済み {ids.length} 件を正式提案</button>;
    })}
  </details>;
}
