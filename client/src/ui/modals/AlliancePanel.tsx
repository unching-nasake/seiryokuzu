import { useEffect, useId, useState } from 'preact/hooks';
import { api } from '../../shared/api';
import { Alliance, AllianceAction, DiplomacyState, FactionSummary, PALETTE_HEX } from '../../shared/protocol';
import { getCharCounterClass } from '../appHelpers';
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
  const nameId = useId();
  const [nameDraft, setName] = useState<{ base?: string; value: string }>();
  const [colorDraft, setChoice] = useState<{ base?: number; value: number }>();
  const name = nameDraft?.value ?? mine?.name ?? '';
  const choice = colorDraft?.value ?? mine?.color_id;
  // 保存結果が届いた項目だけを確定し、他の項目の下書きは残す。
  useEffect(() => {
    if (mine && nameDraft && (nameDraft.value === mine.name || (nameDraft.base !== mine.name && nameDraft.value.trim() === mine.name))) setName(undefined);
    if (mine && colorDraft?.value === mine.color_id) setChoice(undefined);
  }, [mine, nameDraft, colorDraft]);
  const used = new Set(alliances.filter(a => a.id !== mine?.id).map(a => a.color_id));
  const color = choice != null && (mine || !used.has(choice)) ? choice : PALETTE_HEX.findIndex((_, i) => !used.has(i));
  const trimmed = name.trim();
  const duplicate = alliances.some(a => a.id !== mine?.id && a.name === trimmed);
  const nameLen = Array.from(trimmed).length;
  const overLimit = maxNameLen != null && nameLen > maxNameLen && trimmed !== mine?.name;
  const nameError = overLimit ? `同盟名は${maxNameLen}文字以内で入力してください。`
    : duplicate ? 'この同盟名は使用中です。' : '';
  const unchanged = !!mine && mine.name === trimmed && mine.color_id === color;
  const save = () => {
    if (!mine) return act({ action: 'create', name: trimmed, color_id: color });
    const rename = trimmed !== mine.name;
    const recolor = color !== mine.color_id;
    const conflicts = [];
    if (rename && nameDraft?.base !== mine.name) conflicts.push(`同盟名「${mine.name}」→「${trimmed}」`);
    if (recolor && colorDraft?.base !== mine.color_id) conflicts.push(`同盟色 ${mine.color_id} → ${color}`);
    if (conflicts.length && !window.confirm(`編集中に更新されました。最新の値を上書きしますか？\n${conflicts.join('\n')}`)) return;
    return act({
      action: 'update', alliance_id: mine.id,
      ...(rename && { name: trimmed, expected_name: mine.name }),
      ...(recolor && { color_id: color, expected_color_id: mine.color_id }),
    });
  };
  return <>
    <div class="form-field">
      <div class="form-field-label-row">
        <label for={nameId}>同盟名</label>
        <span class={maxNameLen == null ? 'char-counter' : getCharCounterClass(nameLen, maxNameLen)} aria-live="polite">
          {nameLen}{maxNameLen != null && ` / ${maxNameLen}`}文字
        </span>
      </div>
      <input id={nameId} class="input" value={name} disabled={disabled}
        aria-invalid={!!nameError} aria-describedby={nameError ? `${nameId}-error` : undefined}
        onInput={e => setName({ base: nameDraft?.base ?? mine?.name, value: e.currentTarget.value })} />
      {nameError && <div id={`${nameId}-error`} class="form-error" role="alert">{nameError}</div>}
    </div>
    <h3 class="section-title">同盟色</h3>
    <ColorPaletteGrid compact selectedColorId={color} onSelect={value => setChoice({ base: colorDraft?.base ?? mine?.color_id, value })} usedColors={used}
      disabled={disabled} ariaLabelPrefix="同盟色" />
    {color < 0 && <p>使用できる同盟色がありません。</p>}
    {used.has(color) && <p>この同盟色は使用中です。別の色を選んでください。</p>}
    <button type="button" class="btn btn-primary" disabled={disabled || !trimmed || !!nameError || color < 0 || used.has(color) || unchanged}
      onClick={save}>{mine ? '変更を保存' : '設立する'}</button>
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
      <AllianceForm key={JSON.stringify([mine.id, fid, logoutId])}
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
