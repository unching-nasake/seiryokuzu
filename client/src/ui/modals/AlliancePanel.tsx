import { useEffect, useId, useState } from 'preact/hooks';
import { getSuzerainId, incomingAllianceRequests } from '../../shared/diplomacy';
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
  onRefresh: (resolved?: { id: number; generation?: string | null }) => Promise<void>;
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
  const warPairs = new Map<number, Set<number>>();
  const addWarPair = (a: number, b: number) => {
    let s = warPairs.get(a);
    if (!s) { s = new Set<number>(); warPairs.set(a, s); }
    s.add(b);
  };
  for (const w of diplomacy.wars) {
    addWarPair(w.faction_a, w.faction_b);
    addWarPair(w.faction_b, w.faction_a);
    if (w.faction_a === fid) enemies.add(w.faction_b);
    if (w.faction_b === fid) enemies.add(w.faction_a);
  }
  const protectoratesBySuzerain = new Map<number, number[]>();
  for (const p of diplomacy.protectorates ?? []) {
    const list = protectoratesBySuzerain.get(p.suzerain_faction_id) ?? [];
    list.push(p.protectorate_faction_id);
    protectoratesBySuzerain.set(p.suzerain_faction_id, list);
  }
  const isAtWar = (a: number, b: number) => warPairs.get(a)?.has(b) ?? false;
  // 実際の加盟条件（check_join）と同じく、直接交戦および保護国を含む両方向の交戦を判定する。
  const joinWarReason = (a: Alliance, candidateFid: number, directMsg: string): string => {
    if (a.members.some(m => isAtWar(candidateFid, m))) return directMsg;
    const candProts = protectoratesBySuzerain.get(candidateFid) ?? [];
    for (const m of a.members) {
      if (candProts.some(p => isAtWar(p, m))) {
        return '保護国と交戦中の勢力が関係する同盟には参加できません';
      }
      const memberProts = protectoratesBySuzerain.get(m) ?? [];
      if (memberProts.some(p => isAtWar(p, candidateFid))) {
        return '保護国と交戦中の勢力が関係する同盟には参加できません';
      }
    }
    return '';
  };
  const memberSeatOf = (a: Alliance, memberFid: number): number | undefined => {
    const idx = a.members.indexOf(memberFid);
    const seat = idx >= 0 && a.member_seats?.length === a.members.length ? a.member_seats[idx] : undefined;
    return seat && Number.isSafeInteger(seat) && seat > 0 ? seat : undefined;
  };
  const [target, setTarget] = useState(0);
  const [destination, setDestination] = useState(0);
  const alliances = diplomacy.alliances ?? [];
  const mine = alliances.find(a => a.members.includes(fid));
  const suzerainId = getSuzerainId(diplomacy, fid);
  const invites = diplomacy.alliance_invites ?? [];
  const [settled, setSettled] = useState<Set<string>>(() => new Set());
  const [refreshFailed, setRefreshFailed] = useState(false);
  const requestKey = (id: number) => JSON.stringify([logoutId, fid, diplomacy.alliance_generation, id]);
  const requests = (diplomacy.alliance_requests ?? []).filter(r => !settled.has(requestKey(r.id)));
  const reload = async (id?: number) => {
    try {
      await onRefresh(id == null ? undefined : { id, generation: diplomacy.alliance_generation });
      setRefreshFailed(false);
    } catch {
      setRefreshFailed(true);
    }
  };
  const unavailable = suzerainId !== null ? '保護国となっている勢力は同盟に加盟・設立できません'
    : locked ? '現在は同盟操作ができません' : busy ? '処理中です'
    : !diplomacy.alliance_generation ? '同盟情報を再取得してください' : '';
  const map = new Map(factions.map(f => [f.id, f]));
  const factionName = (id: number) => map.get(id)?.name ?? `勢力 #${id}`;
  const disabled = locked || busy;
  const act = async (action: AllianceAction, warning?: string) => {
    if (disabled || !manage || (warning && !window.confirm(warning))) return;
    setBusy(true);
    let resolved: number | undefined;
    try {
      await api.changeAlliance(action, { logout_id: logoutId, faction_id: fid }, diplomacy.alliance_generation);
      setTarget(0);
      if (action.action === 'review') {
        resolved = action.request_id;
        const key = requestKey(action.request_id);
        setSettled(prev => new Set(prev).add(key));
      }
      onToast(action.action === 'review' && action.approve ? '加盟申請を承認しました' : '同盟情報を更新しました', 'success');
    } catch (err) {
      onToast((err as Error).message, 'error');
    } finally {
      await reload(resolved);
      setBusy(false);
    }
  };
  const incoming = invites.filter(i => i.faction_id === fid).map(i => {
    const a = alliances.find(a => a.id === i.alliance_id);
    if (!a) return null;
    const reason = suzerainId !== null ? unavailable : remaining > 0 ? `再加盟まであと${remaining} Tick` : full(a) ? '加盟上限に達しています'
      : joinWarReason(a, fid, '交戦相手が加盟しています');
    return <div class="notif-card" key={i.id}>
      <b><span class="color-dot" style={{background: PALETTE_HEX[a.color_id]}} />{a.name}</b> からの同盟招待
      <p>{a.members.map(factionName).join('・')}</p>
      {reason && <p>{reason}</p>}
      {manage && <>{suzerainId === null && <button class="btn btn-primary" disabled={disabled || !!reason} onClick={() => act({ action:'respond', invite_id:i.id, accept:true },
        '進行中の防衛戦にも自動参戦し、交戦すると設立保護が解除されます。加盟しますか？')}>加盟する</button>}{' '}
      <button class="btn" disabled={disabled} onClick={() => act({action:'respond', invite_id:i.id, accept:false})}>辞退</button></>}
    </div>;
  });
  const refreshWarning = refreshFailed && <p role="alert">同盟一覧を更新できませんでした。
    <button class="btn" disabled={disabled} onClick={() => reload()}>一覧を再取得</button>
  </p>;
  if (invitesOnly) return <>{refreshWarning}{incoming}</>;
  if (!mine) {
    const pending = requests.find(r => r.faction_id === fid);
    const selected = alliances.find(a => a.id === (pending?.alliance_id ?? destination));
    const reason = unavailable || (!selected ? (alliances.length ? '申請先を選んでください' : '申請できる同盟がありません')
      : invites.some(i => i.faction_id === fid && i.alliance_id === selected.id) ? '招待が届いています。招待から加盟してください'
      : remaining > 0 ? `再加盟まであと${remaining} Tick` : full(selected) ? '加盟上限に達しています'
      : joinWarReason(selected, fid, '交戦相手が加盟しています'));
    return <>
      <div class="section-title">同盟未加盟</div>
      {refreshWarning}
      {incoming}
      <div class="section-title">同盟への加盟申請</div>
      {!manage && <p>申請・取り下げは勢力主・副主が行えます。</p>}
      {pending ? <div class="notif-card">
        <b>{selected?.name ?? '同盟'} に申請中</b>
        <p>他の同盟に加盟するか、自ら同盟を設立すると申請は取り消されます。</p>
        {manage && <button class="btn" disabled={!!unavailable}
          onClick={() => act({action:'withdraw', request_id:pending.id})}>取り下げ</button>}
        {manage && unavailable && <p>{unavailable}</p>}
      </div> : manage && <>
        <div class="alliance-action-row">
          <select aria-label="加盟申請先" value={selected?.id ?? 0} disabled={disabled || !alliances.length}
            onInput={e => setDestination(Number(e.currentTarget.value))}>
            <option value={0}>申請先を選択</option>
            {alliances.map(a => <option key={a.id} value={a.id}>{a.name}（{a.members.length}勢力）</option>)}
          </select>
          <button class="btn" disabled={!!reason} onClick={() => selected && act({action:'apply', alliance_id:selected.id},
            `「${selected.name}」に加盟申請しますか？承認されると進行中の防衛戦にも自動参戦し、交戦すると設立保護が解除されます。`)}>加盟申請</button>
        </div>
        {reason && <p>{reason}</p>}
        <p class="muted-note">申請は1件まで。加盟枠は予約されません。</p>
      </>}
      {manage && <>
        {remaining > 0 && <p>同盟の設立・加盟まであと{remaining} Tickです。</p>}
        <details>
          <summary class="section-title" tabIndex={0} style={{ cursor: 'pointer', padding: '8px 0' }}>同盟を設立</summary>
          <AllianceForm alliances={alliances} maxNameLen={maxNameLen} disabled={disabled || remaining > 0 || suzerainId !== null} act={act} />
        </details>
      </>}
    </>;
  }
  const leader = manage && mine.members[0] === fid;
  const taken = new Set([...alliances.flatMap(a => a.members), ...invites.map(i => i.faction_id)]);
  for (const p of diplomacy.protectorates ?? []) taken.add(p.protectorate_faction_id);
  const members = new Set(mine.members);
  const opponents = new Set<number>();
  for (const w of diplomacy.wars) {
    if (members.has(w.faction_a)) opponents.add(w.faction_b);
    if (members.has(w.faction_b)) opponents.add(w.faction_a);
  }
  const received = incomingAllianceRequests({ ...diplomacy, alliance_requests: requests }, fid);
  for (const r of received) taken.add(r.faction_id);
  const outgoing = invites.filter(i => i.alliance_id === mine.id);
  const cannotInvite = disabled || full(mine) || outgoing.length >= INVITE_LIMIT;
  const candidates = factions.filter(f => !taken.has(f.id) && !joinWarReason(mine, f.id, '同盟員と交戦中です'));
  const validTarget = candidates.some(f => f.id === target);
  const alliance_id = mine.id;
  const cooldown = diplomacy.alliance_rejoin_cooldown_ticks ?? 0;
  const leaveWarning = cooldown > 0 ? `操作後${cooldown} Tickは同盟を設立・加盟できません。` : '';
  const warning = '交戦中の戦争は継続し、停戦は個別交渉になります。';
  const mySeatId = memberSeatOf(mine, fid);
  return <>
    <div class="section-title"><span class="color-dot" style={{background: PALETTE_HEX[mine.color_id]}} />{mine.name}（{mine.members.length}{limit > 0 && ` / ${limit}`}勢力）</div>
    <p class="muted-note">防衛は自動参戦、侵略は任意参戦です。参戦時に設立保護が解除されます。</p>
    {remaining > 0 && <p>同盟の新規設立・加盟まであと{remaining} Tickです。現在の所属は維持されます。</p>}
    {leader && <details>
      <summary>同盟名・同盟色を変更</summary>
      <AllianceForm key={JSON.stringify([mine.id, fid, logoutId])}
        mine={mine} alliances={alliances} maxNameLen={maxNameLen} disabled={disabled} act={act} />
    </details>}
    {refreshWarning}
    {manage && mine.members.some(id => !memberSeatOf(mine, id)) && <p>
      加盟席を確認できません。<button class="btn" disabled={disabled}
        onClick={() => onRefresh().catch(() => onToast('同盟情報の再取得に失敗しました', 'error'))}>最新の加盟席を取得</button>
    </p>}
    {mine.members.map((id, index) => {
      const targetSeatId = memberSeatOf(mine, id);
      const seatFields = {
        ...(mySeatId != null && { expected_member_id: mySeatId }),
        ...(targetSeatId != null && { expected_target_member_id: targetSeatId }),
      };
      return <div key={id} class="notif-card">
        <FactionLabel factionId={id} factionMap={map} /> {index === 0 && <b>盟主</b>}
        {leader && id !== fid && <button class="btn btn-sm" disabled={disabled || !mySeatId || !targetSeatId}
          onClick={() => act({action:'transfer', alliance_id, faction_id:id, ...seatFields},
            factionName(id) + 'に盟主を委譲しますか？この同盟が交渉中の一括停戦提案は取り消されます。')}>盟主を委譲</button>}
        {leader && id !== fid && <button class="btn btn-sm" disabled={disabled || !mySeatId || !targetSeatId}
          onClick={() => act({action:'remove', alliance_id, faction_id:id, ...seatFields}, factionName(id) + 'を除名しますか？' + warning)}>除名</button>}
      </div>;
    })}
    {received.length > 0 && <>
      <div class="section-title">加盟申請（{received.length} / 10件）</div>
      <p>{leader ? '申請中の勢力は招待せず、ここで承認してください。' : '承認・却下は盟主勢力の勢力主・副主が行えます。'}</p>
      {received.map(r => {
        const reason = unavailable || (full(mine) ? '加盟上限に達しています'
          : joinWarReason(mine, r.faction_id, '同盟員と交戦中です'));
        return <div key={r.id} class="notif-card">
          <FactionLabel factionId={r.faction_id} factionMap={map} />
          {leader && <>
            <button class="btn btn-primary" disabled={!!reason}
              onClick={() => act({action:'review', request_id:r.id, approve:true})}>承認</button>{' '}
            <button class="btn" disabled={!!unavailable}
              onClick={() => act({action:'review', request_id:r.id, approve:false})}>却下</button>
            {reason && <p>{reason}</p>}
          </>}
        </div>;
      })}
    </>}
    {leader && <>
      <div class="section-title">勢力を招待</div>
      <p class="muted-note">未処理の招待 {outgoing.length} / {INVITE_LIMIT} 件（残り{Math.max(0, INVITE_LIMIT - outgoing.length)}件）</p>
      {full(mine) && <p>加盟上限に達しています。</p>}
      <div class="alliance-action-row">
        <select aria-label="招待する勢力" value={validTarget ? target : 0} disabled={cannotInvite}
          onChange={e => setTarget(Number(e.currentTarget.value))}>
          <option value={0}>{candidates.length ? '未加盟の勢力を選択' : '招待できる勢力がありません'}</option>
          {candidates.map(f => <option key={f.id} value={f.id}>{f.name}</option>)}
        </select>
        <button class="btn" disabled={cannotInvite || !validTarget} onClick={() => act({action:'invite', alliance_id, faction_id:target})}>招待</button>
      </div>
    </>}
    {outgoing.map(i => <p key={i.id}>{factionName(i.faction_id)} に招待中{' '}
      {leader && <button class="btn btn-sm" disabled={disabled} onClick={() => act({action:'cancel', invite_id:i.id})}>取消</button>}</p>)}
    <div style={{marginTop:'16px'}}>
      {manage && <button class="btn" disabled={disabled || !mySeatId} onClick={() => act({action:'leave', alliance_id, ...(mySeatId != null && { expected_member_id: mySeatId })}, '同盟から脱退しますか？' + warning + leaveWarning)}>同盟を脱退</button>}{' '}
      {leader && <button class="btn btn-danger" disabled={disabled || !mySeatId} onClick={() => mySeatId && act({action:'disband', alliance_id, expected_member_id:mySeatId}, '同盟を解散しますか？' + warning + leaveWarning)}>同盟を解散</button>}
    </div>
  </>;
}
