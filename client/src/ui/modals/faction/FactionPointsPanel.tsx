import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { ApiError, api, type ConfirmedActor } from '../../../shared/api';
import {
  DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
  DEFAULT_POINT_AP_GRANT_COST_PER_MEMBER_AP,
  DEFAULT_POINT_AP_GRANT_MAX_AP,
  DEFAULT_POINT_UNIT,
  DiplomacyState,
  FactionDetail,
  FactionSummary,
  PALETTE_HEX,
} from '../../../shared/protocol';

export interface FactionPointsPanelProps {
  actor: ConfirmedActor;
  detail: FactionDetail;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  myFactionId: number;
  canManage: boolean;
  pointUnit?: string;
  pointApGrantCooldownTicks?: number;
  pointApGrantCostPerMemberAp?: number;
  pointApGrantMaxAp?: number;
  isPhaseLocked: boolean;
  busy: boolean;
  busyRef: { current: boolean };
  mountedRef: { current: boolean };
  setBusy: (busy: boolean) => void;
  onReloadDetail: (fid: number, silent?: boolean) => Promise<void>;
  onRefresh: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 勢力ポイントの残高・産出・全メンバーAP配布・送金/要求を扱うパネル */
export function FactionPointsPanel({
  actor,
  detail,
  factions,
  diplomacy,
  myFactionId,
  canManage,
  pointUnit = DEFAULT_POINT_UNIT,
  pointApGrantCooldownTicks = DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
  pointApGrantCostPerMemberAp = DEFAULT_POINT_AP_GRANT_COST_PER_MEMBER_AP,
  pointApGrantMaxAp = DEFAULT_POINT_AP_GRANT_MAX_AP,
  isPhaseLocked,
  busy,
  busyRef,
  mountedRef,
  setBusy,
  onReloadDetail,
  onRefresh,
  onToast,
}: FactionPointsPanelProps) {
  const [apAmountInput, setApAmountInput] = useState('10');
  const [targetFactionId, setTargetFactionId] = useState<string>('');
  const [transferAmountInput, setTransferAmountInput] = useState('');
  const pendingGrantOpRef = useRef<{ sig: string; opId: string } | null>(null);
  const pendingSendOpRef = useRef<{ sig: string; opId: string } | null>(null);

  const nextOpId = () =>
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(36).slice(2)}`;

  const isUnknownMutationError = (err: unknown) =>
    !(err instanceof ApiError) || err.status === 0 || err.status >= 500;

  const points = detail.points ?? 0;
  const income = detail.points_per_tick ?? 0;
  const cooldown = detail.ap_grant_cooldown_ticks ?? 0;
  const memberCount = detail.members.length;

  const otherFactions = useMemo(
    () => factions.filter((f) => f.id !== myFactionId),
    [factions, myFactionId]
  );

  const selectedTargetId = useMemo(() => {
    if (!targetFactionId) return 0;
    const parsed = Number(targetFactionId);
    if (Number.isInteger(parsed) && parsed > 0 && otherFactions.some((f) => f.id === parsed)) {
      return parsed;
    }
    return 0;
  }, [otherFactions, targetFactionId]);

  useEffect(() => {
    if (targetFactionId && selectedTargetId === 0) {
      setTargetFactionId('');
    }
  }, [selectedTargetId, targetFactionId]);

  const parsedApAmount = Number(apAmountInput.trim());
  const apAmountValid =
    Number.isInteger(parsedApAmount) &&
    parsedApAmount >= 1 &&
    parsedApAmount <= pointApGrantMaxAp;
  const grantTotalCost = apAmountValid
    ? memberCount * parsedApAmount * pointApGrantCostPerMemberAp
    : 0;
  const canGrant =
    canManage &&
    !isPhaseLocked &&
    !busy &&
    cooldown <= 0 &&
    memberCount > 0 &&
    apAmountValid &&
    points >= grantTotalCost;

  const parsedTransferAmount = Number(transferAmountInput.trim());
  const transferAmountValid =
    Number.isSafeInteger(parsedTransferAmount) && parsedTransferAmount > 0;
  const canSend =
    canManage &&
    !isPhaseLocked &&
    !busy &&
    selectedTargetId > 0 &&
    transferAmountValid &&
    points >= parsedTransferAmount;
  const canRequest =
    canManage && !isPhaseLocked && !busy && selectedTargetId > 0 && transferAmountValid;

  const proposals = diplomacy.point_proposals ?? [];
  const incomingProposals = proposals.filter((p) => p.from_faction_id === myFactionId);
  const outgoingProposals = proposals.filter((p) => p.to_faction_id === myFactionId);

  const runAction = async <T,>(
    fn: () => Promise<T>,
    successMsg: string | ((result: T) => string),
    opts?: {
      onSuccess?: () => void;
      onKnownError?: () => void;
      onUnknownError?: () => void;
    }
  ) => {
    if (busyRef.current || isPhaseLocked || !canManage) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const result = await fn();
      opts?.onSuccess?.();
      onToast(typeof successMsg === 'function' ? successMsg(result) : successMsg, 'success');
      if (mountedRef.current) {
        await onReloadDetail(myFactionId, true).catch(() => {});
      }
      await onRefresh().catch(() => {});
    } catch (err) {
      if (isUnknownMutationError(err)) {
        opts?.onUnknownError?.();
        onToast(
          `${(err as Error).message}（結果未確定のため操作IDと入力を保持しました。再実行すると二重消費せずに照合できます）`,
          'error'
        );
      } else {
        opts?.onKnownError?.();
        onToast((err as Error).message, 'error');
      }
      if (err instanceof ApiError && [401, 404, 409].includes(err.status)) {
        if (mountedRef.current) {
          await onReloadDetail(myFactionId, true).catch(() => {});
        }
        await onRefresh().catch(() => {});
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const handleGrantAp = (e: Event) => {
    e.preventDefault();
    if (!canGrant) return;
    const sig = `grant:${myFactionId}:${parsedApAmount}`;
    if (pendingGrantOpRef.current?.sig !== sig) {
      pendingGrantOpRef.current = { sig, opId: nextOpId() };
    }
    const opId = pendingGrantOpRef.current.opId;
    const confirmedMaxCost = grantTotalCost;
    void runAction(
      () =>
        api.grantFactionAp(myFactionId, parsedApAmount, actor, {
          idempotencyKey: opId,
          maxTotalCost: confirmedMaxCost,
        }),
      (res) =>
        `全メンバー（${res.member_count}人）へ +${res.ap_amount} AP を配布しました（消費: ${res.spent_points.toLocaleString()}${pointUnit}）`,
      {
        onSuccess: () => {
          pendingGrantOpRef.current = null;
        },
        onKnownError: () => {
          pendingGrantOpRef.current = null;
        },
      }
    );
  };

  const handleSend = () => {
    if (!canSend) return;
    const targetName =
      otherFactions.find((f) => f.id === selectedTargetId)?.name ?? `勢力 #${selectedTargetId}`;
    const sig = `send:${myFactionId}:${selectedTargetId}:${parsedTransferAmount}`;
    if (pendingSendOpRef.current?.sig !== sig) {
      pendingSendOpRef.current = { sig, opId: nextOpId() };
    }
    const opId = pendingSendOpRef.current.opId;
    void runAction(
      () => api.sendFactionPoints(selectedTargetId, parsedTransferAmount, actor, { idempotencyKey: opId }),
      `「${targetName}」へ ${parsedTransferAmount.toLocaleString()}${pointUnit} を送金しました`,
      {
        onSuccess: () => {
          pendingSendOpRef.current = null;
          if (mountedRef.current) setTransferAmountInput('');
        },
        onKnownError: () => {
          pendingSendOpRef.current = null;
        },
      }
    );
  };

  const handleRequest = () => {
    if (!canRequest) return;
    const targetName =
      otherFactions.find((f) => f.id === selectedTargetId)?.name ?? `勢力 #${selectedTargetId}`;
    void runAction(
      () => api.requestFactionPoints(selectedTargetId, parsedTransferAmount, actor),
      `「${targetName}」へ ${parsedTransferAmount.toLocaleString()}${pointUnit} の支払いを要求しました`,
      {
        onSuccess: () => {
          if (mountedRef.current) setTransferAmountInput('');
        },
      }
    );
  };

  return (
    <div style={{ marginTop: '10px', fontSize: '12.5px' }}>
      <div
        style={{
          display: 'grid',
          gridTemplateColumns: 'repeat(auto-fit, minmax(140px, 1fr))',
          gap: '8px',
          padding: '10px 12px',
          borderRadius: '10px',
          background: 'rgba(15,23,42,0.65)',
          border: '1px solid var(--border-glass)',
          marginBottom: '12px',
        }}
      >
        <div>
          <div class="muted-note">保有ポイント</div>
          <div style={{ fontSize: '18px', fontWeight: 700 }}>
            {points.toLocaleString()}
            {pointUnit}
          </div>
        </div>
        <div>
          <div class="muted-note">毎Tick 産出</div>
          <div style={{ fontSize: '16px', fontWeight: 600, color: '#86efac' }}>
            +{income.toLocaleString()}
            {pointUnit}/T
          </div>
        </div>
        <div>
          <div class="muted-note">AP配布クールダウン</div>
          <div style={{ fontSize: '15px', fontWeight: 600, color: cooldown > 0 ? '#fcd34d' : 'var(--text-main)' }}>
            {cooldown > 0 ? `残り ${cooldown} Tick` : '実行可能'}
          </div>
        </div>
      </div>

      {!canManage && (
        <p class="muted-note" style={{ marginBottom: '10px' }}>
          ※ 全メンバーAP配布・ポイント送金・要求・要求への応答は勢力主および副主のみ実行できます。
        </p>
      )}

      <div class="section-title">全メンバーへ AP 配布</div>
      <form
        onSubmit={handleGrantAp}
        style={{
          padding: '10px 12px',
          borderRadius: '8px',
          background: 'rgba(15,23,42,0.45)',
          border: '1px solid var(--border-glass)',
          marginBottom: '12px',
        }}
      >
        <div class="muted-note" style={{ marginBottom: '6px' }}>
          レート: 1人あたり 1 AP = {pointApGrantCostPerMemberAp.toLocaleString()}
          {pointUnit} ／ 1回上限: {pointApGrantMaxAp.toLocaleString()} AP ／ クールダウン:{' '}
          {pointApGrantCooldownTicks} Tick
        </div>
        <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap', alignItems: 'center' }}>
          <label style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
            <span>配布 AP</span>
            <input
              type="number"
              class="input"
              aria-label="配布 AP"
              min={1}
              max={pointApGrantMaxAp}
              step={1}
              style={{ width: '90px', padding: '4px 8px', fontSize: '12.5px' }}
              disabled={!canManage || isPhaseLocked || busy}
              value={apAmountInput}
              onInput={(e) => setApAmountInput((e.target as HTMLInputElement).value)}
            />
          </label>
          <span class="muted-note">
            必要ポイント:{' '}
            <strong style={{ color: points < grantTotalCost ? '#fca5a5' : undefined }}>
              {apAmountValid ? `${grantTotalCost.toLocaleString()}${pointUnit}` : '-'}
            </strong>
            （{memberCount}人分）
          </span>
          <button type="submit" class="btn btn-sm btn-primary" disabled={!canGrant}>
            全員に配布
          </button>
        </div>
        {cooldown > 0 && (
          <div class="muted-note" style={{ marginTop: '4px', color: '#fcd34d' }}>
            クールダウン中のため、あと {cooldown} Tick 実行できません。
          </div>
        )}
        {cooldown <= 0 && apAmountValid && points < grantTotalCost && (
          <div class="muted-note" style={{ marginTop: '4px', color: '#fca5a5' }}>
            ポイントが {(grantTotalCost - points).toLocaleString()}
            {pointUnit} 不足しています。
          </div>
        )}
      </form>

      <div class="section-title">他勢力への送金・要求</div>
      {otherFactions.length === 0 ? (
        <p class="muted-note" style={{ marginBottom: '12px' }}>
          対象の他勢力がありません。
        </p>
      ) : (
        <div
          style={{
            padding: '10px 12px',
            borderRadius: '8px',
            background: 'rgba(15,23,42,0.45)',
            border: '1px solid var(--border-glass)',
            marginBottom: '12px',
          }}
        >
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap', alignItems: 'center' }}>
            <select
              class="input"
              aria-label="対象勢力"
              style={{ minWidth: '140px', padding: '4px 8px', fontSize: '12.5px' }}
              disabled={!canManage || isPhaseLocked || busy}
              value={selectedTargetId > 0 ? String(selectedTargetId) : ''}
              onChange={(e) => setTargetFactionId((e.target as HTMLSelectElement).value)}
            >
              <option value="">勢力を選択...</option>
              {otherFactions.map((f) => (
                <option key={f.id} value={f.id}>
                  {f.name}
                </option>
              ))}
            </select>
            <input
              type="number"
              class="input"
              aria-label="ポイント量"
              min={1}
              step={1}
              placeholder={`量 (${pointUnit})`}
              style={{ width: '120px', padding: '4px 8px', fontSize: '12.5px' }}
              disabled={!canManage || isPhaseLocked || busy}
              value={transferAmountInput}
              onInput={(e) => setTransferAmountInput((e.target as HTMLInputElement).value)}
            />
            <button
              type="button"
              class="btn btn-sm btn-primary"
              disabled={!canSend}
              onClick={handleSend}
            >
              送金する
            </button>
            <button
              type="button"
              class="btn btn-sm"
              disabled={!canRequest}
              onClick={handleRequest}
            >
              要求する
            </button>
          </div>
          {transferAmountValid && points < parsedTransferAmount && (
            <div class="muted-note" style={{ marginTop: '4px', color: '#fca5a5' }}>
              保有ポイントが不足しているため送金できません（要求は可能です）。
            </div>
          )}
        </div>
      )}

      <div class="section-title">受信中のポイント要求 ({incomingProposals.length})</div>
      {incomingProposals.length === 0 ? (
        <p class="muted-note" style={{ marginBottom: '10px' }}>
          届いているポイント要求はありません。
        </p>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px', marginBottom: '10px' }}>
          {incomingProposals.map((p) => {
            const requester = factions.find((f) => f.id === p.to_faction_id);
            const shortage = points < p.amount;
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
                  borderRadius: '8px',
                  background: 'rgba(245,158,11,0.12)',
                  border: '1px solid rgba(245,158,11,0.3)',
                }}
              >
                <div>
                  {requester && (
                    <span
                      class="color-dot"
                      style={{ background: PALETTE_HEX[requester.color_id & 0xff] }}
                    />
                  )}
                  <strong>{p.to_faction_name}</strong> から{' '}
                  <strong>
                    {p.amount.toLocaleString()}
                    {pointUnit}
                  </strong>{' '}
                  の支払い要求
                  {shortage && (
                    <span class="muted-note" style={{ marginLeft: '6px', color: '#fca5a5' }}>
                      （残高不足）
                    </span>
                  )}
                </div>
                {canManage && (
                  <div style={{ display: 'flex', gap: '6px' }}>
                    <button
                      type="button"
                      class="btn btn-sm btn-primary"
                      disabled={busy || isPhaseLocked || shortage}
                      onClick={() =>
                        void runAction(
                          () => api.respondPointProposal(p.id, true, actor),
                          `「${p.to_faction_name}」へ ${p.amount.toLocaleString()}${pointUnit} を支払いました`
                        )
                      }
                    >
                      承認（支払）
                    </button>
                    <button
                      type="button"
                      class="btn btn-sm btn-danger"
                      disabled={busy || isPhaseLocked}
                      onClick={() =>
                        void runAction(
                          () => api.respondPointProposal(p.id, false, actor),
                          `「${p.to_faction_name}」からの要求を却下しました`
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
      )}

      <div class="section-title">送信中のポイント要求 ({outgoingProposals.length})</div>
      {outgoingProposals.length === 0 ? (
        <p class="muted-note">送信中のポイント要求はありません。</p>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
          {outgoingProposals.map((p) => {
            const payer = factions.find((f) => f.id === p.from_faction_id);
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
                  borderRadius: '8px',
                  background: 'rgba(15,23,42,0.55)',
                  border: '1px solid var(--border-glass)',
                }}
              >
                <div>
                  {payer && (
                    <span
                      class="color-dot"
                      style={{ background: PALETTE_HEX[payer.color_id & 0xff] }}
                    />
                  )}
                  <strong>{p.from_faction_name}</strong> へ{' '}
                  <strong>
                    {p.amount.toLocaleString()}
                    {pointUnit}
                  </strong>{' '}
                  を要求中
                </div>
                {canManage && (
                  <button
                    type="button"
                    class="btn btn-sm btn-danger"
                    disabled={busy || isPhaseLocked}
                    onClick={() =>
                      void runAction(
                        () => api.cancelPointProposal(p.id, actor),
                        `「${p.from_faction_name}」へのポイント要求を取り下げました`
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
      )}
    </div>
  );
}
