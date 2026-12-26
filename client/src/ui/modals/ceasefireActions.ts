import { api, ApiError, ConfirmedActor, isActorChangedError } from '../../shared/api';
import { CeasefireProposal, CeasefireProposalDetail } from '../../shared/protocol';

export interface RespondCeasefireParams {
  actor: ConfirmedActor;
  proposalId: number;
  accept: boolean;
  incomingProposals: readonly CeasefireProposal[];
  expectedTermsVersion?: string;
  expectedHasTerms?: boolean;
  isPhaseLocked: boolean;
  wsConnected?: boolean;
  acceptedMessage: string;
  busyRef: { current: boolean };
  mountedRef: { current: boolean };
  setBusy: (busy: boolean) => void;
  onRefresh: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
  onCeasefireAcceptStart?: (fromFactionId: number) => number | null;
  onCeasefireAcceptConfirmed?: (
    token: number | null,
    fallbackMessage?: string,
    immediate?: boolean
  ) => void;
  onCeasefireAcceptCancel?: (token: number | null) => void;
  onPendingDetail?: (detail: CeasefireProposalDetail) => void;
  onCeasefireResponded?: (fromFactionId: number, accept: boolean, proposalId: number) => void;
}

/** 停戦提案への承諾／却下処理・重複トースト抑制・404/409 リカバリを共通実行する */
export async function executeRespondCeasefire({
  actor,
  proposalId,
  accept,
  incomingProposals,
  expectedTermsVersion,
  expectedHasTerms,
  isPhaseLocked,
  wsConnected,
  acceptedMessage,
  busyRef,
  mountedRef,
  setBusy,
  onRefresh,
  onToast,
  onCeasefireAcceptStart,
  onCeasefireAcceptConfirmed,
  onCeasefireAcceptCancel,
  onPendingDetail,
  onCeasefireResponded,
}: RespondCeasefireParams): Promise<void> {
  if (busyRef.current || isPhaseLocked) return;
  const target = incomingProposals.find((p) => p.id === proposalId);
  const hasTerms = expectedHasTerms ?? Boolean(target?.terms?.length);
  const termsVersion = expectedTermsVersion ?? target?.terms_version;
  if (accept && hasTerms && !termsVersion) {
    onToast('停戦条件の版情報を確認できませんでした。画面を更新して最新の条件を再確認してください', 'error');
    void onRefresh().catch(() => {});
    return;
  }
  // HTTP レスポンスより先に WS の ceasefire_scheduled が到着するレースに備え送信前に登録する
  const acceptToken =
    accept && target ? (onCeasefireAcceptStart?.(target.from_faction_id) ?? null) : null;
  busyRef.current = true;
  setBusy(true);
  try {
    const result = await api.respondCeasefire(
      proposalId,
      accept,
      actor,
      accept && termsVersion ? { proposalId, termsVersion } : undefined
    );
    if (target) {
      onCeasefireResponded?.(target.from_faction_id, accept, proposalId);
    }
    // 承認時は WS の ceasefire_scheduled ブロードキャストでも通知されるため二重トーストを防ぐ（未接続・遅延時はフォールバック）
    if (!accept) {
      onToast('停戦提案を却下しました', 'info');
    } else if (wsConnected === false) {
      if (acceptToken !== null) {
        onCeasefireAcceptConfirmed?.(acceptToken, result.notification_message, true);
      } else {
        onToast(result.notification_message ?? acceptedMessage, 'success');
      }
    } else {
      onCeasefireAcceptConfirmed?.(acceptToken, result.notification_message);
    }
    await onRefresh().catch(() => {});
  } catch (err) {
    if (acceptToken !== null) {
      onCeasefireAcceptCancel?.(acceptToken);
    }
    onToast((err as Error).message, 'error');
    if (isActorChangedError(err)) {
      void onRefresh().catch(() => {});
    } else if (err instanceof ApiError && (err.status === 404 || err.status === 409)) {
      // 条件不成立・版違いは未回答のまま残る。対象IDの消滅だけを解決とみなす。
      let gone = err.status === 404;
      if (!gone) {
        try {
          const detail = await api.getCeasefireProposal(proposalId);
          if (detail.id === proposalId && !detail.is_scheduled &&
              detail.from_faction_id === target?.from_faction_id && detail.to_faction_id === actor.faction_id) {
            onPendingDetail?.(detail);
          }
        } catch (refreshError) {
          gone = refreshError instanceof ApiError && refreshError.status === 404;
        }
      }
      if (gone && target) onCeasefireResponded?.(target.from_faction_id, false, proposalId);
      await onRefresh().catch(() => {});
    }
  } finally {
    busyRef.current = false;
    if (mountedRef.current) {
      setBusy(false);
    }
  }
}
