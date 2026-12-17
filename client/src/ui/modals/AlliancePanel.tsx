import { useState } from 'preact/hooks';
import { api } from '../../shared/api';
import { Alliance, AllianceAction, DiplomacyState, FactionSummary, PALETTE_HEX } from '../../shared/protocol';
import { ColorPaletteGrid } from '../ColorPaletteGrid';
import { FactionLabel } from './FactionLabel';

interface Props {
  diplomacy: DiplomacyState;
  factions: FactionSummary[];
  fid: number;
  logoutId?: string;
  manage: boolean;
  locked: boolean;
  maxNameLen?: number;
  invitesOnly?: boolean;
  onRefresh: () => Promise<void>;
  onToast: (message: string, kind: 'error' | 'success') => void;
}

const INVITE_LIMIT = 10;

function AllianceForm({ mine, alliances, maxNameLen, disabled, act }: {
  mine?: Alliance;
  alliances: Alliance[];
  maxNameLen?: number;
  disabled: boolean;
  act: (action: AllianceAction) => Promise<void>;
}) {
  const [name, setName] = useState(mine?.name ?? '');
  const [choice, setChoice] = useState(mine?.color_id);
  const used = new Set(alliances.filter(a => a.id !== mine?.id).map(a => a.color_id));
  const color = choice != null && !used.has(choice) ? choice : PALETTE_HEX.findIndex((_, i) => !used.has(i));
  const trimmed = name.trim();
  const duplicate = alliances.some(a => a.id !== mine?.id && a.name === trimmed);
  const unchanged = mine && mine.name === trimmed && mine.color_id === color;
  return <>
    <input aria-label="同盟名" placeholder="同盟名" maxLength={maxNameLen} value={name}
      disabled={disabled} onInput={e => setName(e.currentTarget.value)} />
    <ColorPaletteGrid compact selectedColorId={color} onSelect={setChoice} usedColors={used}
      disabled={disabled} ariaLabelPrefix="同盟色" />
    {color < 0 && <p>使用できる同盟色がありません。</p>}
    {duplicate && <p>この同盟名は使用中です。</p>}
    <button class="btn btn-primary" disabled={disabled || !trimmed || duplicate || color < 0 || unchanged}
      onClick={() => act(mine
        ? { action: 'update', alliance_id: mine.id, name: trimmed, color_id: color }
        : { action: 'create', name: trimmed, color_id: color })}>{mine ? '変更を保存' : '設立する'}</button>
  </>;
}

export function AlliancePanel({diplomacy, factions, fid, logoutId, manage, locked, maxNameLen, invitesOnly, onRefresh, onToast}: Props) {
  const [busy, setBusy] = useState(false);
  const limit = diplomacy.alliance_max_members ?? 0;
  const remaining = diplomacy.alliance_rejoin_remaining_ticks ?? 0;
  const full = (a: Alliance) => limit > 0 && a.members.length >= limit;
  const enemies = new Set<number>();
  for (const w of diplomacy.wars) {
    if (w.faction_a === fid) enemies.add(w.faction_b);
    if (w.faction_b === fid) enemies.add(w.faction_a);
  }
  const [target, setTarget] = useState(0);
  const alliances = diplomacy.alliances ?? [];
  const mine = alliances.find(a => a.members.includes(fid));
  const invites = diplomacy.alliance_invites ?? [];
  const map = new Map(factions.map(f => [f.id, f]));
  const disabled = locked || busy;
  const act = async (action: AllianceAction, warning?: string) => {
    if (disabled || !manage || (warning && !window.confirm(warning))) return;
    setBusy(true);
    try {
      await api.changeAlliance(action, { logout_id: logoutId, faction_id: fid });
      setTarget(0);
      onToast('同盟情報を更新しました', 'success');
    } catch (err) {
      onToast((err as Error).message, 'error');
    } finally {
      await onRefresh().catch(() => onToast('同盟情報の再取得に失敗しました', 'error'));
      setBusy(false);
    }
  };
  const incoming = invites.filter(i => i.faction_id === fid).map(i => {
    const a = alliances.find(a => a.id === i.alliance_id);
    if (!a) return null;
    const reason = remaining > 0 ? `再加盟まであと${remaining} Tick` : full(a) ? '加盟上限に達しています'
      : a.members.some(id => enemies.has(id)) ? '交戦相手が加盟しています' : '';
    return <div class="notif-card" key={i.id}>
      <b><span class="color-dot" style={{background: PALETTE_HEX[a.color_id]}} />{a.name}</b> からの同盟招待
      <p>{a.members.map(id => map.get(id)?.name).join('・')}</p>
      {reason && <p>{reason}</p>}
      {manage && <><button class="btn btn-primary" disabled={disabled || !!reason} onClick={() => act({ action:'respond', invite_id:i.id, accept:true },
        '加盟後、同盟国が侵略されると自動参戦し、設立保護が解除されます。加盟しますか？')}>加盟する</button>{' '}
      <button class="btn" disabled={disabled} onClick={() => act({action:'respond', invite_id:i.id, accept:false})}>辞退</button></>}
    </div>;
  });
  if (invitesOnly) return <>{incoming}</>;
  if (!mine) {
    return <>
      <div class="section-title">同盟未加盟</div>
      {incoming}
      {manage && <>
        <div class="section-title">同盟を設立</div>
        {remaining > 0 && <p>同盟の設立・加盟まであと{remaining} Tickです。</p>}
        <AllianceForm alliances={alliances} maxNameLen={maxNameLen} disabled={disabled || remaining > 0} act={act} />
      </>}
    </>;
  }
  const leader = manage && mine.members[0] === fid;
  const taken = new Set([...alliances.flatMap(a => a.members), ...invites.map(i => i.faction_id)]);
  const members = new Set(mine.members);
  for (const w of diplomacy.wars) {
    if (members.has(w.faction_a)) taken.add(w.faction_b);
    if (members.has(w.faction_b)) taken.add(w.faction_a);
  }
  const outgoing = invites.filter(i => i.alliance_id === mine.id);
  const cannotInvite = disabled || full(mine) || outgoing.length >= INVITE_LIMIT;
  const candidates = factions.filter(f => !taken.has(f.id));
  const validTarget = candidates.some(f => f.id === target);
  const alliance_id = mine.id;
  const cooldown = diplomacy.alliance_rejoin_cooldown_ticks ?? 0;
  const leaveWarning = cooldown > 0 ? `操作後${cooldown} Tickは同盟を設立・加盟できません。` : '';
  const warning = '交戦中の戦争は継続し、停戦は個別交渉になります。';
  return <>
    <div class="section-title"><span class="color-dot" style={{background: PALETTE_HEX[mine.color_id]}} />{mine.name}（{mine.members.length}{limit > 0 && ` / ${limit}`}勢力）</div>
    <p class="muted-note">防衛は自動参戦、侵略は任意参戦です。参戦時に設立保護が解除されます。</p>
    {leader && <details>
      <summary>同盟名・同盟色を変更</summary>
      <AllianceForm key={JSON.stringify([mine.id, mine.name, mine.color_id])}
        mine={mine} alliances={alliances} maxNameLen={maxNameLen} disabled={disabled} act={act} />
    </details>}
    {mine.members.map((id, index) => <div key={id} class="notif-card">
      <FactionLabel factionId={id} factionMap={map} /> {index === 0 && <b>盟主</b>}
      {leader && id !== fid && <button class="btn btn-sm" disabled={disabled}
        onClick={() => act({action:'transfer', alliance_id, faction_id:id},
          map.get(id)?.name + 'に盟主を委譲しますか？この同盟が交渉中の一括停戦提案は取り消されます。')}>盟主を委譲</button>}
      {leader && id !== fid && <button class="btn btn-sm" disabled={disabled}
        onClick={() => act({action:'remove', alliance_id, faction_id:id}, map.get(id)?.name + 'を除名しますか？' + warning)}>除名</button>}
    </div>)}
    {leader && <>
      <div class="section-title">勢力を招待</div>
      <p class="muted-note">未処理の招待 {outgoing.length} / {INVITE_LIMIT} 件（残り{Math.max(0, INVITE_LIMIT - outgoing.length)}件）</p>
      {full(mine) && <p>加盟上限に達しています。</p>}
      <select aria-label="招待する勢力" value={validTarget ? target : 0} disabled={cannotInvite}
        onChange={e => setTarget(Number(e.currentTarget.value))}>
        <option value={0}>{candidates.length ? '未加盟の勢力を選択' : '招待できる勢力がありません'}</option>
        {candidates.map(f => <option key={f.id} value={f.id}>{f.name}</option>)}
      </select>{' '}
      <button class="btn" disabled={cannotInvite || !validTarget} onClick={() => act({action:'invite', alliance_id, faction_id:target})}>招待</button>
    </>}
    {outgoing.map(i => <p key={i.id}>{map.get(i.faction_id)?.name} に招待中{' '}
      {leader && <button class="btn btn-sm" disabled={disabled} onClick={() => act({action:'cancel', invite_id:i.id})}>取消</button>}</p>)}
    <div style={{marginTop:'16px'}}>
      {manage && <button class="btn" disabled={disabled} onClick={() => act({action:'leave', alliance_id}, '同盟から脱退しますか？' + warning + leaveWarning)}>同盟を脱退</button>}{' '}
      {leader && <button class="btn btn-danger" disabled={disabled} onClick={() => act({action:'disband', alliance_id}, '同盟を解散しますか？' + warning + leaveWarning)}>同盟を解散</button>}
    </div>
  </>;
}
