import { api, ApiError, ConfirmedActor, isActorChangedError } from '../../shared/api';
import { CeasefireProposal } from '../../shared/protocol';

export interface RespondCeasefireParams {
  actor: ConfirmedActor;
  proposalId: number;
  accept: boolean;
  incomingProposals: readonly CeasefireProposal[];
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
  onCeasefireResponded?: (fromFactionId: number, accept: boolean) => void;
}

/** 停戦提案への承諾／却下処理・重複トースト抑制・404/409 リカバリを共通実行する */
export async function executeRespondCeasefire({
  actor,
  proposalId,
  accept,
  incomingProposals,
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
  onCeasefireResponded,
}: RespondCeasefireParams): Promise<void> {
  if (busyRef.current || isPhaseLocked) return;
  const target = incomingProposals.find((p) => p.id === proposalId);
  // HTTP レスポンスより先に WS の ceasefire_scheduled が到着するレースに備え送信前に登録する
  const acceptToken =
    accept && target ? (onCeasefireAcceptStart?.(target.from_faction_id) ?? null) : null;
  busyRef.current = true;
  setBusy(true);
  try {
    const result = await api.respondCeasefire(proposalId, accept, actor);
    if (target) {
      onCeasefireResponded?.(target.from_faction_id, accept);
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
    await onRefresh();
  } catch (err) {
    if (acceptToken !== null) {
      onCeasefireAcceptCancel?.(acceptToken);
    }
    onToast((err as Error).message, 'error');
    if (isActorChangedError(err)) {
      void onRefresh().catch(() => {});
    } else if (err instanceof ApiError && (err.status === 404 || err.status === 409)) {
      if (target) {
        onCeasefireResponded?.(target.from_faction_id, false);
      }
      void onRefresh().catch(() => {});
    }
  } finally {
    busyRef.current = false;
    if (mountedRef.current) {
      setBusy(false);
    }
  }
}
