import { useProtectorateConnectivity, type SubscribeGeography } from '../hooks/useProtectorateConnectivity';
import { useEffect, useState } from 'preact/hooks';
import { api, ApiError, type ActorContext } from '../../shared/api';
import { incomingProtectorateProposals } from '../../shared/diplomacy';
import {
  DiplomacyState,
  FactionSummary,
  ProtectorateAction,
} from '../../shared/protocol';
import { FactionLabel } from './FactionLabel';

export interface ProtectoratePanelProps {
  diplomacy: DiplomacyState;
  factions: FactionSummary[];
  myFactionId: number;
  canManage: boolean;
  locked: boolean;
  actor: ActorContext;
  boardSyncSeq?: number;
  subscribeGeography?: SubscribeGeography;
  onRefresh: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 通常の保護国提案・要請でクライアント側が既知の不成立理由を返す（サーバー確定時の再検証が最終正） */
export function getProtectorateProposalBlocker(
  diplomacy: Pick<DiplomacyState, 'protectorates' | 'alliances' | 'wars' | 'protectorate_max_subjects'>,
  suzerainFid: number,
  protectorateFid: number
): string | null {
  if (suzerainFid <= 0 || protectorateFid <= 0 || suzerainFid === protectorateFid) {
    return null;
  }
  const maxSubjects = diplomacy.protectorate_max_subjects ?? 0;
  if (maxSubjects > 0) {
    const count = (diplomacy.protectorates ?? []).filter(
      (p) => p.suzerain_faction_id === suzerainFid
    ).length;
    if (count >= maxSubjects) {
      return `相手の保護国保有上限（${maxSubjects}勢力）に達しています`;
    }
  }
  const suzAlliance = diplomacy.alliances?.find((a) => a.members.includes(suzerainFid));
  const suzCamp = new Set<number>(suzAlliance ? suzAlliance.members : [suzerainFid]);
  const atWar = (diplomacy.wars ?? []).some(
    (w) =>
      (suzCamp.has(w.faction_a) && w.faction_b === protectorateFid) ||
      (suzCamp.has(w.faction_b) && w.faction_a === protectorateFid)
  );
  if (atWar) {
    return '宗主国またはその同盟国と交戦中のため提案できません';
  }
  return null;
}

export function ProtectoratePanel({
  diplomacy,
  factions,
  myFactionId,
  canManage,
  locked,
  actor,
  boardSyncSeq = 0,
  subscribeGeography,
  onRefresh,
  onToast,
}: ProtectoratePanelProps) {
  const [busy, setBusy] = useState(false);
  const [role, setRole] = useState<'suzerain' | 'protectorate'>('suzerain');
  const [targetId, setTargetId] = useState<number>(0);

  const fMap = new Map(factions.map((f) => [f.id, f]));
  const mySuzerainRel = diplomacy.protectorates?.find((p) => p.protectorate_faction_id === myFactionId) ?? null;
  const mySubjectRels = (diplomacy.protectorates ?? []).filter((p) => p.suzerain_faction_id === myFactionId);
  const suzerainId = mySuzerainRel ? mySuzerainRel.suzerain_faction_id : null;
  const protectorateIds = mySubjectRels.map((p) => p.protectorate_faction_id);
  const myAlliance = diplomacy.alliances?.find((a) => a.members.includes(myFactionId));
  const tributePct = diplomacy.protectorate_point_tribute_pct ?? 50;
  const maxSubjects = diplomacy.protectorate_max_subjects ?? 0;
  const suzerainRankLimit = diplomacy.protectorate_suzerain_rank_limit ?? 5;
  const cooldownTicks = diplomacy.protectorate_rejoin_remaining_ticks ?? 0;
  const atSubjectLimit = maxSubjects > 0 && protectorateIds.length >= maxSubjects;

  // サーバー側と同じリアルタイムランキング順（領土数 DESC → 中核数 DESC → 勢力ID ASC）で順位を算出
  const sortedFactions = factions.filter(f => !f.is_extinct).sort((a, b) => {
    if (b.territory_count !== a.territory_count) return b.territory_count - a.territory_count;
    if (b.core_count !== a.core_count) return b.core_count - a.core_count;
    return a.id - b.id;
  });
  const rankByFactionId = new Map<number, number>();
  sortedFactions.forEach((f, idx) => {
    rankByFactionId.set(f.id, idx + 1);
  });
  const myRank = rankByFactionId.get(myFactionId) ?? null;
  const myRankOutOfSuzerainLimit =
    suzerainRankLimit > 0 && myRank !== null && myRank > suzerainRankLimit;

  const allProposals = diplomacy.protectorate_proposals ?? [];
  const incoming = incomingProtectorateProposals(diplomacy, myFactionId);
  const outgoing = allProposals.filter(
    (p) =>
      (p.initiated_by === 'suzerain' && p.suzerain_faction_id === myFactionId) ||
      (p.initiated_by === 'protectorate' && p.protectorate_faction_id === myFactionId)
  );

  const runAction = async (action: ProtectorateAction, okMsg: string) => {
    if (busy) return;
    setBusy(true);
    try {
      await api.changeProtectorate(action, actor);
      onToast(okMsg, action.action === 'release' && suzerainId !== null ? 'war' : 'success');
      await onRefresh();
    } catch (err) {
      const msg = err instanceof ApiError ? err.message : '保護国操作に失敗しました';
      onToast(msg, 'error');
      if (err instanceof ApiError && err.status === 409) {
        await onRefresh();
      }
    } finally {
      setBusy(false);
    }
  };

  // 提案候補リスト
  const allySet = new Set(diplomacy.alliances?.flatMap((a) => a.members) ?? []);
  const protSet = new Set(diplomacy.protectorates?.map((p) => p.protectorate_faction_id) ?? []);
  const suzSet = new Set(diplomacy.protectorates?.map((p) => p.suzerain_faction_id) ?? []);
  const candidates = sortedFactions.filter((f) => {
    if (f.id === myFactionId) return false;
    const targetRank = rankByFactionId.get(f.id);
    if (role === 'suzerain') {
      // 相手を保護国にする: 相手は同盟未加盟・既存の保護関係なし・自勢力より下位
      return (
        !allySet.has(f.id) &&
        !protSet.has(f.id) &&
        !suzSet.has(f.id) &&
        myRank !== null &&
        targetRank !== undefined &&
        targetRank > myRank
      );
    } else {
      // 相手を宗主国にする: 相手は他国の保護国でない・自勢力より上位・順位上限以内
      return (
        !protSet.has(f.id) &&
        myRank !== null &&
        targetRank !== undefined &&
        targetRank < myRank &&
        (suzerainRankLimit === 0 || targetRank <= suzerainRankLimit)
      );
    }
  });

  const canProposeAsSuzerain =
    canManage &&
    !locked &&
    suzerainId === null &&
    !atSubjectLimit &&
    !myRankOutOfSuzerainLimit &&
    cooldownTicks <= 0;
  const canProposeAsProtectorate =
    canManage &&
    !locked &&
    suzerainId === null &&
    protectorateIds.length === 0 &&
    !myAlliance &&
    cooldownTicks <= 0;
  const canSubmitPropose =
    role === 'suzerain' ? canProposeAsSuzerain : canProposeAsProtectorate;

  const selectedCandidateValid = targetId > 0 && candidates.some((c) => c.id === targetId);
  const effectiveTargetId = selectedCandidateValid ? targetId : 0;
  const getCandidateBlocker = (cid: number) =>
    getProtectorateProposalBlocker(
      diplomacy,
      role === 'suzerain' ? myFactionId : cid,
      role === 'suzerain' ? cid : myFactionId
    );
  const targetProposalBlocker =
    effectiveTargetId > 0 ? getCandidateBlocker(effectiveTargetId) : null;

  // 選択中の相手との地理的可否を版付きで事前照会する（領土数が同じでも盤面更新・世代切替時は古い結果を破棄）
  const connKey = canSubmitPropose && effectiveTargetId > 0
    ? JSON.stringify([myFactionId, effectiveTargetId, diplomacy.season_id, diplomacy.map_generation,
        boardSyncSeq, subscribeGeography ? null : [
          fMap.get(myFactionId)?.territory_count, fMap.get(effectiveTargetId)?.territory_count,
        ]])
    : '';
  const activeConnCheck = useProtectorateConnectivity(
    myFactionId, effectiveTargetId, connKey, subscribeGeography
  );
  const connBlocked = Boolean(activeConnCheck && !activeConnCheck.connected);

  // 順位逆転・設定変更・立場切替などで選択先が候補外になったら未選択へ戻し、再選択を必須にする
  useEffect(() => {
    if (targetId > 0 && !selectedCandidateValid) {
      setTargetId(0);
    }
  }, [targetId, selectedCandidateValid]);

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
      <div class="section-title">保護国関係</div>
      <div style={{ fontSize: '0.86rem', color: 'var(--text-muted)', lineHeight: 1.5 }}>
        決算ごとに保護国の純利益（中核産出 − 占領地維持費）が正のとき <strong>{tributePct}%</strong>（端数切捨）を宗主国へ移転する代わりに（AP上納はなし）、
        保護国が宣戦されると宗主国が自動防衛参戦します（宗主国の同盟国は任意参戦可）。宗主国⇔保護国間では隣接支援塗り・海上補給も有効です。
        新規締結時は宗主国と保護国の領土が隣接しているか、同じ海域で港を通して繋がっており、宗主国が保護国よりランキング上位である必要があります
        {suzerainRankLimit > 0
          ? `（また、保護国を持てるのはランキング上位 ${suzerainRankLimit} 勢力のみです。締結後に圏外へ落ちても既存の保護国は維持されます）。`
          : '（宗主国の順位上限はなし。締結後に順位が逆転しても既存の保護国は維持されます）。'}
      </div>

      {cooldownTicks > 0 && (
        <div class="alert-box" style={{ fontSize: '0.85rem' }}>
          保護国関係の再締結まであと <strong>{cooldownTicks} Tick</strong> の待機が必要です。
        </div>
      )}

      {/* 現在の状態 */}
      {suzerainId !== null ? (
        <div class="card-box" style={{ padding: '10px 12px', border: '1px solid var(--border)', borderRadius: '8px' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
            <div>
              <div style={{ fontSize: '0.82rem', color: 'var(--text-muted)' }}>現在の立場: 保護国（同盟加盟不可）</div>
              <div style={{ marginTop: '4px', display: 'flex', alignItems: 'center', gap: '6px' }}>
                <span>宗主国:</span>
                <FactionLabel factionId={suzerainId} factionMap={fMap} />
              </div>
              <div style={{ marginTop: '4px', fontSize: '0.82rem', color: 'var(--text-muted)' }}>
                決算ごとに純利益の {tributePct}%（端数切捨）を宗主国へ移転中（赤字・0以下は移転なし）
              </div>
            </div>
            {canManage && !locked && (
              <button
                type="button"
                class="btn btn-sm btn-danger"
                disabled={busy}
                onClick={() => {
                  const suzName = fMap.get(suzerainId)?.name ?? `#${suzerainId}`;
                  if (
                    !window.confirm(
                      `宗主国「${suzName}」からの保護を解除し、独立戦争を宣言しますか？\n宗主国との戦争は直ちに開始され、設立保護期間も解除されます。宗主国の同盟国は参戦条件と既存の不可侵（停戦中は満了まで待機）に従います。`
                    )
                  ) {
                    return;
                  }
                  void runAction(
                    {
                      action: 'release',
                      target_faction_id: mySuzerainRel!.suzerain_faction_id,
                      protectorate_id: mySuzerainRel!.id,
                      role: 'protectorate',
                    },
                    `宗主国「${suzName}」からの保護を解除し、独立戦争を宣言しました`
                  );
                }}
              >
                保護解除（独立戦争）
              </button>
            )}
          </div>
        </div>
      ) : protectorateIds.length > 0 ? (
        <div class="card-box" style={{ padding: '10px 12px', border: '1px solid var(--border)', borderRadius: '8px' }}>
          <div style={{ fontSize: '0.85rem', fontWeight: 600, marginBottom: '6px' }}>
            保護中の勢力（{protectorateIds.length}
            {maxSubjects > 0 ? ` / ${maxSubjects}` : ''}）
          </div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
            {mySubjectRels.map((rel) => {
              const pid = rel.protectorate_faction_id;
              const pf = fMap.get(pid);
              return (
                <div
                  key={rel.id}
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    alignItems: 'center',
                    gap: '8px',
                    padding: '4px 0',
                  }}
                >
                  <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                    <FactionLabel factionId={pid} factionMap={fMap} />
                    {pf && (
                      <span style={{ fontSize: '0.8rem', color: 'var(--text-muted)' }}>
                        （{pf.member_count}人）
                      </span>
                    )}
                  </div>
                  {canManage && !locked && (
                    <button
                      type="button"
                      class="btn btn-sm"
                      disabled={busy}
                      onClick={() => {
                        const pName = pf?.name ?? `#${pid}`;
                        if (!window.confirm(`保護国「${pName}」の保護を解除しますか？（平和的に解除されます）`)) {
                          return;
                        }
                        void runAction(
                          {
                            action: 'release',
                            target_faction_id: pid,
                            protectorate_id: rel.id,
                            role: 'suzerain',
                          },
                          `保護国「${pName}」の保護を解除しました`
                        );
                      }}
                    >
                      保護解除
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      ) : (
        <div style={{ fontSize: '0.85rem', color: 'var(--text-muted)' }}>
          現在、保護国・宗主国の関係はありません。
        </div>
      )}

      {/* 届いている提案・要請 */}
      {incoming.length > 0 && (
        <div>
          <div class="section-title">届いている保護国提案・要請（{incoming.length}）</div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
            {incoming.map((p) => {
              const isOfferFromSuzerain = p.initiated_by === 'suzerain';
              const senderId = isOfferFromSuzerain
                ? p.suzerain_faction_id
                : p.protectorate_faction_id;
              return (
                <div
                  key={p.id}
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    alignItems: 'center',
                    gap: '8px',
                    flexWrap: 'wrap',
                    padding: '8px 10px',
                    border: '1px solid var(--border)',
                    borderRadius: '6px',
                  }}
                >
                  <div style={{ fontSize: '0.86rem' }}>
                    <FactionLabel factionId={senderId} factionMap={fMap} />{' '}
                    <span>
                      {isOfferFromSuzerain
                        ? 'から保護国化の提案（相手が宗主国）'
                        : 'から保護要請（相手が保護国）'}
                    </span>
                  </div>
                  {canManage && !locked && (
                    <div style={{ display: 'flex', gap: '6px' }}>
                      <button
                        type="button"
                        class="btn btn-sm btn-primary"
                        disabled={busy}
                        onClick={() =>
                          void runAction(
                            { action: 'respond', proposal_id: p.id, accept: true },
                            '保護国関係を締結しました'
                          )
                        }
                      >
                        承諾
                      </button>
                      <button
                        type="button"
                        class="btn btn-sm"
                        disabled={busy}
                        onClick={() =>
                          void runAction(
                            { action: 'respond', proposal_id: p.id, accept: false },
                            '保護国提案を却下しました'
                          )
                        }
                      >
                        却下
                      </button>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* 送信中の提案・要請 */}
      {outgoing.length > 0 && (
        <div>
          <div class="section-title">送信中の提案・要請（{outgoing.length}）</div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
            {outgoing.map((p) => {
              const isAsSuzerain = p.initiated_by === 'suzerain';
              const otherId = isAsSuzerain
                ? p.protectorate_faction_id
                : p.suzerain_faction_id;
              return (
                <div
                  key={p.id}
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    alignItems: 'center',
                    gap: '8px',
                    padding: '6px 10px',
                    border: '1px solid var(--border)',
                    borderRadius: '6px',
                  }}
                >
                  <div style={{ fontSize: '0.85rem' }}>
                    <FactionLabel factionId={otherId} factionMap={fMap} />{' '}
                    <span style={{ color: 'var(--text-muted)' }}>
                      {isAsSuzerain ? 'へ保護国化を提案中' : 'へ保護を要請中'}
                    </span>
                  </div>
                  {canManage && !locked && (
                    <button
                      type="button"
                      class="btn btn-sm"
                      disabled={busy}
                      onClick={() =>
                        void runAction(
                          { action: 'cancel', proposal_id: p.id },
                          '提案を取り下げました'
                        )
                      }
                    >
                      取り下げ
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* 新規提案フォーム */}
      {canManage && !locked && suzerainId === null && (
        <div style={{ borderTop: '1px solid var(--border)', paddingTop: '10px' }}>
          <div class="section-title">保護国化の提案・要請</div>
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap', marginBottom: '8px' }}>
            <button
              type="button"
              class={`btn btn-sm ${role === 'suzerain' ? 'btn-primary' : ''}`}
              onClick={() => setRole('suzerain')}
            >
              宗主国として提案（保護国を受け入れる）
            </button>
            <button
              type="button"
              class={`btn btn-sm ${role === 'protectorate' ? 'btn-primary' : ''}`}
              disabled={protectorateIds.length > 0 || Boolean(myAlliance)}
              title={
                myAlliance
                  ? '同盟に加盟中は保護国になれません'
                  : protectorateIds.length > 0
                    ? '既に保護国を持つ宗主国は他国の保護国になれません'
                    : ''
              }
              onClick={() => setRole('protectorate')}
            >
              保護国として要請（保護を求める）
            </button>
          </div>
          {role === 'suzerain' && atSubjectLimit && (
            <div style={{ fontSize: '0.83rem', color: 'var(--text-muted)', marginBottom: '6px' }}>
              保護国の保有上限（{maxSubjects}勢力）に達しています。
            </div>
          )}
          {role === 'suzerain' && myRankOutOfSuzerainLimit && (
            <div style={{ fontSize: '0.83rem', color: 'var(--text-muted)', marginBottom: '6px' }}>
              保護国を持てるのはランキング上位 {suzerainRankLimit} 勢力のみです（現在 {myRank} 位）。
            </div>
          )}
          <div style={{ display: 'flex', gap: '8px', alignItems: 'center', flexWrap: 'wrap' }}>
            <select
              class="input"
              style={{ minWidth: '180px', flex: '1 1 auto' }}
              value={effectiveTargetId}
              disabled={!canSubmitPropose || candidates.length === 0}
              onChange={(e) => setTargetId(Number((e.target as HTMLSelectElement).value))}
            >
              {candidates.length === 0 ? (
                <option value={0}>対象となる勢力がありません</option>
              ) : (
                <>
                  <option value={0}>対象勢力を選択してください</option>
                  {candidates.map((c) => {
                    const reason = getCandidateBlocker(c.id);
                    return (
                      <option key={c.id} value={c.id} disabled={Boolean(reason)}>
                        {c.name}（{rankByFactionId.get(c.id)}位 / {c.member_count}人 / 領土{c.territory_count}
                        {reason ? `・不可: ${reason}` : ''}）
                      </option>
                    );
                  })}
                </>
              )}
            </select>
            <button
              type="button"
              class="btn btn-sm btn-primary"
              disabled={
                busy ||
                !canSubmitPropose ||
                effectiveTargetId <= 0 ||
                connBlocked ||
                Boolean(targetProposalBlocker)
              }
              onClick={() => {
                if (effectiveTargetId <= 0 || connBlocked || targetProposalBlocker) return;
                void runAction(
                  { action: 'propose', target_faction_id: effectiveTargetId, role },
                  role === 'suzerain' ? '保護国化を提案しました' : '保護を要請しました'
                );
              }}
            >
              {role === 'suzerain' ? '提案を送信' : '要請を送信'}
            </button>
          </div>
          {targetProposalBlocker && (
            <div style={{ fontSize: '0.82rem', color: '#f87171', marginTop: '6px' }}>
              {targetProposalBlocker}
            </div>
          )}
          {!targetProposalBlocker && connBlocked && activeConnCheck?.reason && (
            <div style={{ fontSize: '0.82rem', color: '#f87171', marginTop: '6px' }}>
              {activeConnCheck.reason}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
