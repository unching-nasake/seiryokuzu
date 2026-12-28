import { api } from '../shared/api';
import type { FactionSummary } from '../shared/protocol';

export async function loadFinalLeader(board: string, current: () => boolean, show: (first: FactionSummary) => void) {
  const rows = await api.listFactions().catch(() => null);
  const first = rows?.[0];
  if (!rows || !first?.territory_count || !current()) return;
  const rowBoard = first.season_id != null && first.map_generation != null
    ? `${first.season_id}:${first.map_generation}` : undefined;
  if ((rows.boardGeneration ?? rowBoard) !== board || (rowBoard && rowBoard !== board)) return;
  show(first);
}
