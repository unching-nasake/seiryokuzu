import type { FactionSummary, UserProfile } from './protocol';

export interface SecessionConfirmedEvent {
  boardId?: string;
  generation?: string;
  factionId: number;
  leaderUserId: number;
  originFactionId: number;
  name: string;
  colorId: number;
  secededCells?: number;
  coreCount?: number;
  originExtinct?: boolean;
}

export interface PendingSecessionAttempt {
  boardId?: string;
  generation?: string;
  userId?: number;
  originFactionId: number;
  name: string;
  colorId: number;
  /** 同一試行の成立トーストを1回だけに制限する */
  announced: boolean;
  /** WS の faction_seceded イベントで対応が確定した内容 */
  confirmedByEvent?: SecessionConfirmedEvent;
}

let activeAttempt: PendingSecessionAttempt | null = null;

/** 分離独立 POST の送信前に、照合用の進行中エントリを登録する */
export function beginPendingSecession(params: {
  boardId?: string;
  generation?: string;
  userId?: number;
  originFactionId: number;
  name: string;
  colorId: number;
}): PendingSecessionAttempt {
  const attempt: PendingSecessionAttempt = {
    boardId: params.boardId,
    generation: params.generation,
    userId: params.userId,
    originFactionId: params.originFactionId,
    name: params.name,
    colorId: params.colorId,
    announced: false,
  };
  activeAttempt = attempt;
  return attempt;
}

/** 照合が完了した進行中エントリを解除する（後発の別試行は消さない） */
export function clearPendingSecession(attempt: PendingSecessionAttempt): void {
  if (activeAttempt === attempt) {
    activeAttempt = null;
  }
}

/** 本人の faction_seceded イベントが進行中の独立試行と一致する場合に確定情報を紐付ける */
export function confirmPendingSecessionByEvent(
  ev: SecessionConfirmedEvent
): PendingSecessionAttempt | null {
  const cur = activeAttempt;
  if (!cur || (cur.boardId ? cur.boardId !== ev.boardId : cur.generation && cur.generation !== ev.generation)) return null;
  if (cur.userId !== undefined && cur.userId !== ev.leaderUserId) return null;
  if (cur.originFactionId !== ev.originFactionId) return null;
  if (cur.name !== ev.name || cur.colorId !== ev.colorId) return null;
  cur.confirmedByEvent = ev;
  return cur;
}

/** 成立通知をまだ出していない場合だけ true を返し、重複表示を防ぐ */
export function tryMarkSecessionAnnounced(attempt: PendingSecessionAttempt): boolean {
  if (attempt.announced) return false;
  attempt.announced = true;
  return true;
}

/** /me と勢力一覧から、他勢力への移籍と誤認せず本人の独立成立だけを特定する */
export function findMatchingSecededFaction(
  attempt: PendingSecessionAttempt,
  me: UserProfile | null | undefined,
  factions: readonly FactionSummary[] & { boardGeneration?: string }
): FactionSummary | null {
  if (attempt.boardId && attempt.boardId !== me?.board_id) return null;
  if (!attempt.boardId && attempt.generation && (attempt.generation !== factions.boardGeneration ||
      attempt.generation !== `${me?.season_id}:${me?.map_generation}`)) return null;
  if (!me || me.faction_id <= 0 || me.faction_id === attempt.originFactionId) {
    return null;
  }
  if (attempt.userId !== undefined && me.id !== attempt.userId) {
    return null;
  }
  return (
    factions.find(
      (f) =>
        (!attempt.boardId || f.board_id === attempt.boardId) &&
        f.id === me.faction_id &&
        f.leader_user_id === me.id &&
        f.name === attempt.name &&
        f.color_id === attempt.colorId
    ) ?? null
  );
}

/** 分離独立の成立通知メッセージを組み立てる */
export function formatSecessionSuccessMessage(params: {
  name: string;
  secededCells?: number;
  coreCount?: number;
  originExtinct?: boolean;
}): string {
  const detail =
    typeof params.secededCells === 'number' && typeof params.coreCount === 'number'
      ? `（${params.secededCells}マス / 中核${params.coreCount}マス）`
      : '';
  return params.originExtinct
    ? `「${params.name}」として分離独立しました${detail}`
    : `「${params.name}」として分離独立し、元勢力と開戦しました${detail}`;
}
