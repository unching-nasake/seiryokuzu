import { useEffect } from 'preact/hooks';
import { api, ApiError, type ConfirmedActor } from '../../shared/api';
import {
  canAcceptCession,
  canManageOutgoingCession,
  normalizeCessionDirection,
} from '../../shared/cession';
import { ceasefireTiming, getMyWarPerspective } from '../../shared/diplomacy';
import {
  CeasefireProposal,
  CeasefireScheduleSummary,
  CessionDirection,
  CessionProposalSummary,
  FactionSummary,
  TruceEntry,
  WarEntry,
} from '../../shared/protocol';
import { executeRespondCeasefire } from './ceasefireActions';
import { CeasefireTermsSummary } from './CeasefireTermsSummary';
import { FactionLabel } from './FactionLabel';
import { WarCaptureBar } from './WarCaptureBar';

export interface FactionWarTabProps {
  actor: ConfirmedActor;
  myFactionId: number;
  myFactionSummary: FactionSummary | null;
  factionMap: ReadonlyMap<number, FactionSummary>;
  myWars: WarEntry[];
  myTruces: TruceEntry[];
  incomingProposals: CeasefireProposal[];
  outgoingProposals: CeasefireProposal[];
  ceasefireSchedules?: CeasefireScheduleSummary[];
  ceasefireDurationTicks: number;
  pointUnit?: string;
  isPhaseLocked: boolean;
  wsConnected?: boolean;
  busy: boolean;
  busyRef: { current: boolean };
  mountedRef: { current: boolean };
  setBusy: (busy: boolean) => void;
  onRefresh: () => Promise<void>;
  onOpenCeasefireModal?: (targetFactionId: number) => void;
  onCounterCeasefire?: (proposal: CeasefireProposal) => void;
  onInspectCeasefire?: (proposalId: number, fallbackPartnerId?: number) => void;
  onInspectScheduledCeasefire?: (targetFactionId: number) => void;
  onCeasefireAcceptStart?: (fromFactionId: number) => number | null;
  onCeasefireAcceptCancel?: (token: number | null) => void;
  onCeasefireAcceptConfirmed?: (
    token: number | null,
    fallbackMessage?: string,
    immediate?: boolean
  ) => void;
  onCeasefireResponded?: (fromFactionId: number, accept: boolean, proposalId: number) => void;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 勢力モーダル内の「戦争・停戦」タブ（停戦権限を持つユーザー向け） */
export function FactionWarTab({
  actor,
  myFactionId,
  myFactionSummary,
  factionMap,
  myWars,
  myTruces,
  incomingProposals,
  outgoingProposals,
  ceasefireSchedules = [],
  ceasefireDurationTicks,
  pointUnit,
  isPhaseLocked,
  wsConnected,
  busy,
  busyRef,
  mountedRef,
  setBusy,
  onRefresh,
  onOpenCeasefireModal,
  onCounterCeasefire,
  onInspectCeasefire,
  onInspectScheduledCeasefire,
  onCeasefireAcceptStart,
  onCeasefireAcceptCancel,
  onCeasefireAcceptConfirmed,
  onCeasefireResponded,
  onToast,
}: FactionWarTabProps) {
  const runCeasefireAction = async (action: () => Promise<unknown>, successMsg: string) => {
    if (busyRef.current || isPhaseLocked) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await action();
      onToast(successMsg, 'info');
      await onRefresh();
    } catch (err) {
      onToast((err as Error).message, 'error');
      if (err instanceof ApiError && ([401, 404, 409].includes(err.status))) {
        void onRefresh().catch(() => {});
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const handleProposeCeasefire = (targetFid: number) => {
    if (onOpenCeasefireModal) {
      onOpenCeasefireModal(targetFid);
      return;
    }
    const target = factionMap.get(targetFid)?.name ?? '#' + targetFid;
    if (!window.confirm(`「${myFactionSummary?.name ?? '#' + myFactionId}」から「${target}」に個別停戦を提案しますか？`)) return;
    const war = myWars.find(w => w.faction_a === targetFid || w.faction_b === targetFid);
    if (!war) return;
    return runCeasefireAction(() => api.proposeCeasefire(targetFid, actor, {
      expected_war: [war.war_id ?? null, war.started_at],
    }), '停戦提案を送信しました');
  };

  const handleCancelCeasefire = (proposalId: number) =>
    runCeasefireAction(() => api.cancelCeasefire(proposalId, actor), '停戦提案を取り下げました');

  const handleRespondCeasefire = (proposalId: number, accept: boolean) => {
    if (accept) {
      const target = incomingProposals.find((p) => p.id === proposalId);
      if (target?.terms?.length) {
        const fromName = factionMap.get(target.from_faction_id)?.name ?? `勢力 #${target.from_faction_id}`;
        if (!window.confirm(`「${fromName}」からの条件付き停戦提案（${target.terms.length}件の条件）を承認しますか？\n承認後は取り消せず、発効時点で条件が1つでも不成立なら停戦自体が不成立となります。`)) {
          return;
        }
      }
    }
    return executeRespondCeasefire({
      actor,
      proposalId,
      accept,
      incomingProposals,
      isPhaseLocked,
      wsConnected,
      acceptedMessage: '停戦を承認しました。発効まで交戦は続きます',
      busyRef,
      mountedRef,
      setBusy,
      onRefresh,
      onToast,
      onCeasefireAcceptStart,
      onCeasefireAcceptConfirmed,
      onCeasefireAcceptCancel,
      onCeasefireResponded,
    });
  };

  return (
    <div>
      {(myFactionSummary?.protection_remaining_ticks ?? 0) > 0 && (
        <div
          style={{
            marginTop: '10px',
            marginBottom: '10px',
            padding: '8px 10px',
            borderRadius: '8px',
            background: 'rgba(14, 165, 233, 0.14)',
            border: '1px solid rgba(56, 189, 248, 0.35)',
            fontSize: '12px',
            color: '#bae6fd',
          }}
        >
          <span class="mini-badge badge-protection" style={{ marginRight: '8px' }}>
            保護期間中
          </span>
          自勢力は設立後の保護期間中です（残り{' '}
          <strong>{myFactionSummary?.protection_remaining_ticks} Tick</strong>
          ）。他勢力から攻撃されませんが、自勢力から他勢力へ開戦すると保護は即座に解除されます。
        </div>
      )}

      <div class="section-title">自勢力宛ての停戦提案</div>
      {incomingProposals.length === 0 ? (
        <p style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
          届いている停戦提案はありません。
        </p>
      ) : (
        incomingProposals.map((p) => {
          const hasTerms = Boolean(p.terms && p.terms.length > 0);
          const hasTiming = p.expires_in != null && p.effective_in != null;
          return (
          <div key={p.id} class="ceasefire-offer-card">
            <div class="ceasefire-offer-header">
              <div class="ceasefire-offer-title">
                {hasTerms && (
                  <span class="mini-badge badge-ceasefire">
                    条件付き
                  </span>
                )}
                <span>
                  <FactionLabel factionId={p.from_faction_id} factionMap={factionMap} /> からの停戦提案
                </span>
              </div>
              {hasTiming && (
                <div class="ceasefire-offer-timing">
                  <span class="ceasefire-offer-pill">
                    回答期限 <strong>{p.expires_in}</strong> Tick
                  </span>
                  <span class="ceasefire-offer-pill">
                    発効まで <strong>{p.effective_in}</strong> Tick
                  </span>
                </div>
              )}
            </div>
            {hasTerms && p.terms && (
              <div class="ceasefire-offer-body">
                <CeasefireTermsSummary
                  terms={p.terms}
                  viewerFactionId={myFactionId}
                  factionMap={factionMap}
                  pointUnit={pointUnit}
                  compact
                />
              </div>
            )}
            <div class="ceasefire-offer-actions">
              {hasTerms && onInspectCeasefire && (
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={busy}
                  onClick={() => onInspectCeasefire(p.id, p.from_faction_id)}
                >
                  詳細・マップ確認
                </button>
              )}
              <div class="ceasefire-offer-actions-group">
                {onCounterCeasefire && (
                  <button
                    type="button"
                    class="btn btn-sm"
                    disabled={busy || isPhaseLocked}
                    onClick={() => onCounterCeasefire(p)}
                  >
                    条件を変えて逆提案
                  </button>
                )}
                <button
                  class="btn btn-danger btn-sm"
                  disabled={busy || isPhaseLocked}
                  onClick={() => handleRespondCeasefire(p.id, false)}
                >
                  却下
                </button>
                <button
                  class="btn btn-primary btn-sm"
                  disabled={busy || isPhaseLocked}
                  onClick={() => handleRespondCeasefire(p.id, true)}
                >
                  停戦を承認
                </button>
              </div>
            </div>
          </div>
          );
        })
      )}

      <div class="section-title">個別停戦の対象</div>
      {myWars.length === 0 ? (
        <p style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
          現在、個別に停戦できる交戦相手はありません。
        </p>
      ) : (
        myWars.map((w) => {
          const { enemyId, myRole, capturedCount, lostCount } = getMyWarPerspective(
            w,
            myFactionId
          );
          const outgoingProposal = outgoingProposals.find(
            (p) => p.to_faction_id === enemyId
          );
          const scheduled = ceasefireSchedules.find(
            (s) =>
              (s.sender === myFactionId && s.recipient === enemyId) ||
              (s.sender === enemyId && s.recipient === myFactionId)
          );
          const scheduledHasTerms = Boolean(scheduled && scheduled.terms.length > 0);
          const outgoingHasTerms = Boolean(outgoingProposal?.terms && outgoingProposal.terms.length > 0);
          return (
            <div
              key={`${w.faction_a}-${w.faction_b}`}
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                gap: '8px',
                flexWrap: 'wrap',
                padding: '8px 10px',
                background: 'rgba(239,68,68,0.14)',
                borderRadius: '8px',
                marginBottom: '6px',
              }}
            >
              <div style={{ minWidth: 0, flex: '1 1 180px', overflowWrap: 'anywhere', wordBreak: 'break-word' }}>
                <div>
                  {myRole === 'attacker' ? (
                    <span
                      class="mini-badge badge-war-attacker"
                      style={{ marginRight: '8px' }}
                      title="自勢力が侵略側"
                    >
                      侵略側
                    </span>
                  ) : myRole === 'defender' ? (
                    <span
                      class="mini-badge badge-war-defender"
                      style={{ marginRight: '8px' }}
                      title="自勢力が防衛側"
                    >
                      防衛側
                    </span>
                  ) : (
                    <span
                      class="mini-badge badge-war-unknown"
                      style={{ marginRight: '8px' }}
                      title="開戦記録から侵略側・防衛側を判定できません"
                    >
                      侵略・防衛不明
                    </span>
                  )}
                  <FactionLabel factionId={enemyId} factionMap={factionMap} />
                </div>
                <WarCaptureBar
                  leftCount={capturedCount}
                  rightCount={lostCount}
                  leftText={`奪った ${capturedCount.toLocaleString()} マス`}
                  rightText={`奪われた ${lostCount.toLocaleString()} マス`}
                  variant="self"
                  title={`この戦争で自勢力が奪ったマス数: ${capturedCount.toLocaleString()} / 相手に奪われたマス数: ${lostCount.toLocaleString()}`}
                />
              </div>
              {w.effective_in != null ? (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', alignItems: 'flex-end', maxWidth: '100%' }}>
                  <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
                    <strong>停戦発効まであと {w.effective_in} Tick</strong>
                    {scheduledHasTerms && onInspectScheduledCeasefire && (
                      <button
                        type="button"
                        class="btn btn-sm"
                        disabled={busy}
                        onClick={() => onInspectScheduledCeasefire(enemyId)}
                      >
                        条件を確認
                      </button>
                    )}
                  </div>
                  {scheduledHasTerms && scheduled && (
                    <CeasefireTermsSummary
                      terms={scheduled.terms}
                      viewerFactionId={myFactionId}
                      factionMap={factionMap}
                      pointUnit={pointUnit}
                      compact
                    />
                  )}
                </div>
              ) : outgoingProposal ? (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', alignItems: 'flex-end', maxWidth: '100%' }}>
                  <div
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      gap: '6px',
                      flexWrap: 'wrap',
                      flexShrink: 0,
                    }}
                  >
                    <span class="mini-badge badge-ceasefire">
                      {outgoingHasTerms ? '条件付き停戦提案中' : '停戦提案中'}
                      {ceasefireTiming(outgoingProposal)}
                    </span>
                    {outgoingHasTerms && onInspectCeasefire && (
                      <button
                        type="button"
                        class="btn btn-sm"
                        disabled={busy}
                        onClick={() => onInspectCeasefire(outgoingProposal.id, enemyId)}
                      >
                        詳細・マップ確認
                      </button>
                    )}
                    <button
                      type="button"
                      class="btn btn-danger btn-sm"
                      disabled={busy || isPhaseLocked}
                      onClick={() => handleCancelCeasefire(outgoingProposal.id)}
                    >
                      提案を取り下げ
                    </button>
                  </div>
                  {outgoingHasTerms && outgoingProposal.terms && (
                    <CeasefireTermsSummary
                      terms={outgoingProposal.terms}
                      viewerFactionId={myFactionId}
                      factionMap={factionMap}
                      pointUnit={pointUnit}
                      compact
                    />
                  )}
                </div>
              ) : (
                <button
                  type="button"
                  class="btn btn-sm"
                  style={{ flexShrink: 0 }}
                  disabled={busy || isPhaseLocked}
                  onClick={() => handleProposeCeasefire(enemyId)}
                >
                  停戦を提案
                </button>
              )}
            </div>
          );
        })
      )}
      <p style={{ fontSize: '11px', color: 'var(--text-muted)', marginTop: '4px' }}>
        {ceasefireDurationTicks > 0
          ? `※ 停戦発効後 ${ceasefireDurationTicks} Tick の間は互いに攻撃・再宣戦できません。`
          : '※ 現在のルール設定では停戦期間はありません（停戦発効後すぐに再宣戦可能）。'}
      </p>

      <div class="section-title">停戦期間中（不可侵）の勢力</div>
      {myTruces.length === 0 ? (
        <p style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
          現在、停戦期間中の勢力はありません。
        </p>
      ) : (
        myTruces.map((t) => {
          const partnerId = t.faction_a === myFactionId ? t.faction_b : t.faction_a;
          return (
            <div
              key={`${t.faction_a}-${t.faction_b}`}
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                gap: '8px',
                flexWrap: 'wrap',
                padding: '8px 10px',
                background: 'rgba(16,185,129,0.12)',
                borderRadius: '8px',
                marginBottom: '6px',
              }}
            >
              <div style={{ minWidth: 0, flex: '1 1 180px', overflowWrap: 'anywhere', wordBreak: 'break-word' }}>
                <span class="mini-badge badge-ceasefire" style={{ marginRight: '8px' }}>
                  停戦中
                </span>
                <FactionLabel factionId={partnerId} factionMap={factionMap} />
              </div>
              <span style={{ fontSize: '12px', fontWeight: 600, color: '#6ee7b7', flexShrink: 0 }}>
                残り {t.remaining_ticks} Tick
              </span>
            </div>
          );
        })
      )}
    </div>
  );
}

export interface FactionCessionTabProps {
  myFactionSummary: FactionSummary | null;
  otherFactionsCount: number;
  factionMap: ReadonlyMap<number, FactionSummary>;
  incomingCessions: CessionProposalSummary[];
  outgoingCessions: CessionProposalSummary[];
  isLeader: boolean;
  isVice: boolean;
  busy: boolean;
  isPhaseLocked: boolean;
  onStartCessionEdit?: (direction: CessionDirection) => void;
  timelapseMode?: boolean;
  cessionBusy?: boolean;
  cessionResponseId?: number | null;
  cessionFeedback?: string | null;
  onInspectCession?: (proposalId: number) => void;
  onCancelCessionPreview?: () => void;
  onRequestRespondCession?: (proposal: CessionProposalSummary, accept: boolean) => void;
  onCancelCession?: (proposalId: number, direction?: CessionDirection) => void;
}

/** 勢力モーダル内の「領土割譲」タブ（勢力主・副主向け） */
export function FactionCessionTab({
  myFactionSummary,
  otherFactionsCount,
  factionMap,
  incomingCessions,
  outgoingCessions,
  isLeader,
  isVice,
  busy: modalBusy,
  isPhaseLocked,
  onStartCessionEdit,
  timelapseMode = false,
  cessionBusy = false,
  cessionResponseId,
  cessionFeedback,
  onInspectCession,
  onCancelCessionPreview,
  onRequestRespondCession,
  onCancelCession,
}: FactionCessionTabProps) {
  const busy = modalBusy || cessionBusy;
  useEffect(() => {
    return () => {
      onCancelCessionPreview?.();
    };
  }, [onCancelCessionPreview]);

  return (
    <div style={{ marginTop: '10px' }}>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          gap: '10px',
          flexWrap: 'wrap',
          padding: '10px 12px',
          borderRadius: '8px',
          background: 'rgba(56, 189, 248, 0.08)',
          border: '1px solid rgba(56, 189, 248, 0.25)',
          marginBottom: '12px',
        }}
      >
        <div style={{ fontSize: '12px', lineHeight: 1.55, flex: '1 1 240px', minWidth: 0 }}>
          <strong>領土の割譲・併合・割譲要求</strong>
          <div style={{ color: 'var(--text-muted)', marginTop: '2px' }}>
            隣接する勢力（または双方が同じ海域の沿岸領土を持つ勢力）へ自勢力領土を割譲（提案）したり、相手領土の割譲を要求したりできます（部分割譲および相手への併合要求は勢力主・副主、自勢力の併合提案および併合要求の承認は勢力主のみ）。部分割譲・併合ともに、各マスは重ね塗り数を維持したまま、受取勢力の代表色の非中核マスになります。
          </div>
        </div>
        <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', maxWidth: '100%', minWidth: 0 }}>
          <button
            type="button"
            class="btn btn-primary btn-sm"
            disabled={
              busy ||
              isPhaseLocked ||
              timelapseMode ||
              !myFactionSummary ||
              myFactionSummary.territory_count <= 0 ||
              otherFactionsCount === 0
            }
            title={
              timelapseMode
                ? 'タイムラプス再生中は割譲範囲を選択できません（再生を終了してください）'
                : !myFactionSummary || myFactionSummary.territory_count <= 0
                  ? '割譲できる領土がありません'
                  : otherFactionsCount === 0
                    ? '割譲先となる他の生存勢力がありません'
                    : 'マップ上で割譲する自勢力領土を選択します'
            }
            onClick={() => onStartCessionEdit?.('offer')}
          >
            領土を割譲する（マップで選択）
          </button>
          <button
            type="button"
            class="btn btn-sm"
            disabled={
              busy ||
              isPhaseLocked ||
              timelapseMode ||
              !myFactionSummary ||
              myFactionSummary.territory_count <= 0 ||
              otherFactionsCount === 0
            }
            title={
              timelapseMode
                ? 'タイムラプス再生中は割譲範囲を選択できません（再生を終了してください）'
                : !myFactionSummary || myFactionSummary.territory_count <= 0
                  ? '隣接判定に必要な自勢力領土がありません'
                  : otherFactionsCount === 0
                    ? '要求先となる他の生存勢力がありません'
                    : 'マップ上で割譲を要求する相手勢力の領土を選択します'
            }
            onClick={() => onStartCessionEdit?.('request')}
          >
            領土の割譲を要求する（マップで選択）
          </button>
        </div>
      </div>

      {cessionFeedback && <div role="alert">{cessionFeedback}</div>}
      <div class="section-title">自勢力宛ての割譲提案・要求</div>
      {incomingCessions.length === 0 ? (
        <p style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
          届いている割譲提案・要求はありません。
        </p>
      ) : (
        incomingCessions.map((p) => {
          const isAnnex = p.mode === 'all';
          const dir = normalizeCessionDirection(p.direction);
          const isRequest = dir === 'request';
          const partnerId = isRequest ? p.to_faction_id : p.from_faction_id;
          const canAcceptThis = canAcceptCession(
            { direction: dir, mode: p.mode },
            isLeader,
            isVice
          );
          const bboxText = p.bbox
            ? `(${p.bbox[0]},${p.bbox[1]})〜(${p.bbox[2]},${p.bbox[3]})`
            : '';
          return (
            <div
              key={`ces-in-${p.id}`}
              class="cession-proposal-card"
              style={{
                background: isAnnex
                  ? 'rgba(239, 68, 68, 0.12)'
                  : isRequest
                    ? 'rgba(245, 158, 11, 0.12)'
                    : 'rgba(56, 189, 248, 0.1)',
                borderColor: isAnnex
                  ? 'rgba(239, 68, 68, 0.35)'
                  : isRequest
                    ? 'rgba(245, 158, 11, 0.35)'
                    : 'rgba(56, 189, 248, 0.3)',
              }}
            >
              <div style={{ minWidth: 0, flex: '1 1 200px' }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
                  <span
                    class={`mini-badge ${isAnnex ? 'badge-annex' : isRequest ? 'badge-cession-request' : 'badge-cession'}`}
                  >
                    {isRequest
                      ? isAnnex
                        ? '併合要求'
                        : '割譲要求'
                      : isAnnex
                        ? '併合提案'
                        : '領土割譲'}
                  </span>
                  <FactionLabel factionId={partnerId} factionMap={factionMap} />{' '}
                  {isRequest ? 'からの要求（自勢力領土の割譲）' : 'からの提案'}
                </div>
                <div style={{ fontSize: '11.5px', color: 'var(--text-muted)', marginTop: '4px' }}>
                  {p.cell_count.toLocaleString()}マス
                  {p.core_count > 0 ? `（うち中核 ${p.core_count.toLocaleString()}マス）` : ''}
                  {bboxText ? ` · 範囲 ${bboxText}` : ''}
                </div>
              </div>
              <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', maxWidth: '100%', minWidth: 0 }}>
                {cessionResponseId === p.id && <span role="status">割譲内容を確認中…</span>}
                <button
                  type="button"
                  class="btn btn-sm btn-primary"
                  disabled={busy}
                  onClick={() => onInspectCession?.(p.id)}
                >
                  マップで確認
                </button>
                <button
                  type="button"
                  class={`btn btn-sm ${isAnnex || isRequest ? 'btn-danger' : ''}`}
                  disabled={busy || isPhaseLocked || !canAcceptThis}
                  title={
                    isRequest && isAnnex && !isLeader
                      ? '全領土の割譲（併合）要求を承認できるのは勢力主のみです'
                      : ''
                  }
                  onClick={() => onRequestRespondCession?.(p, true)}
                >
                  承認
                </button>
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={busy || isPhaseLocked}
                  onClick={() => onRequestRespondCession?.(p, false)}
                >
                  却下
                </button>
              </div>
            </div>
          );
        })
      )}

      <div class="section-title">送信中の割譲提案・要求</div>
      {outgoingCessions.length === 0 ? (
        <p style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
          送信中の割譲提案・要求はありません。
        </p>
      ) : (
        outgoingCessions.map((p) => {
          const isAnnex = p.mode === 'all';
          const dir = normalizeCessionDirection(p.direction);
          const isRequest = dir === 'request';
          const targetPartnerId = isRequest ? p.from_faction_id : p.to_faction_id;
          const canCancelThis = canManageOutgoingCession(
            { direction: dir, mode: p.mode },
            isLeader,
            isVice
          );
          return (
            <div
              key={`ces-out-${p.id}`}
              class="cession-proposal-card"
              style={{
                background: 'rgba(148, 163, 184, 0.08)',
                borderColor: 'rgba(148, 163, 184, 0.25)',
              }}
            >
              <div style={{ minWidth: 0, flex: '1 1 200px' }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' }}>
                  <span
                    class={`mini-badge ${isAnnex ? 'badge-annex' : isRequest ? 'badge-cession-request' : 'badge-cession'}`}
                  >
                    {isRequest
                      ? isAnnex
                        ? '併合要求'
                        : '割譲要求'
                      : isAnnex
                        ? '併合提案'
                        : '領土割譲'}
                  </span>
                  <FactionLabel factionId={targetPartnerId} factionMap={factionMap} />{' '}
                  {isRequest ? 'へ要求中' : 'へ送信中'}
                </div>
                <div style={{ fontSize: '11.5px', color: 'var(--text-muted)', marginTop: '4px' }}>
                  {p.cell_count.toLocaleString()}マス
                  {p.core_count > 0 ? `（うち中核 ${p.core_count.toLocaleString()}マス）` : ''}
                </div>
              </div>
              <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', maxWidth: '100%', minWidth: 0 }}>
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={busy}
                  onClick={() => onInspectCession?.(p.id)}
                >
                  マップで確認
                </button>
                <button
                  type="button"
                  class="btn btn-sm btn-danger"
                  disabled={busy || isPhaseLocked || !canCancelThis}
                  title={
                    canCancelThis
                      ? ''
                      : isAnnex && !isRequest && !isLeader
                        ? '併合提案の取り下げは勢力主のみ実行できます'
                        : '勢力主または副主権限が必要です'
                  }
                  onClick={() => onCancelCession?.(p.id, dir)}
                >
                  取り下げ
                </button>
              </div>
            </div>
          );
        })
      )}
    </div>
  );
}
