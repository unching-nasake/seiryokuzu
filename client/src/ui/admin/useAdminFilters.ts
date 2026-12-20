import { useCallback, useState } from 'preact/hooks';
import type { AdminLogVisibility, PlayerLogCategory } from '../../shared/protocol';
import type { AdminPlayerFactionFilter, AdminPlayerOnlineFilter, AdminPlayerSortKey } from './AdminPlayersTab';

export function usePlayerFilters() {
  // プレイヤータブの絞り込み・並び替え状態（タブ切替時も維持し、ログアウト・認証失効時に初期化する）
  const [playerSearchInput, setPlayerSearchInput] = useState('');
  const [playerOnlineFilter, setPlayerOnlineFilter] = useState<AdminPlayerOnlineFilter>('all');
  const [playerFactionFilter, setPlayerFactionFilter] = useState<AdminPlayerFactionFilter>('all');
  const [playerSameIpOnly, setPlayerSameIpOnly] = useState(false);
  const [playerSortKey, setPlayerSortKey] = useState<AdminPlayerSortKey>('default');

  const resetPlayerFilters = useCallback(() => {
    setPlayerSearchInput('');
    setPlayerOnlineFilter('all');
    setPlayerFactionFilter('all');
    setPlayerSameIpOnly(false);
    setPlayerSortKey('default');
  }, []);

  return {
    resetPlayerFilters,
    filters: {
      searchInput: playerSearchInput,
      onlineFilter: playerOnlineFilter,
      factionFilter: playerFactionFilter,
      sameIpOnly: playerSameIpOnly,
      sortKey: playerSortKey,
      onChangeSearchInput: setPlayerSearchInput,
      onChangeOnlineFilter: setPlayerOnlineFilter,
      onChangeFactionFilter: setPlayerFactionFilter,
      onChangeSameIpOnly: setPlayerSameIpOnly,
      onChangeSortKey: setPlayerSortKey,
      onResetFilters: resetPlayerFilters,
    },
  };
}

export function useAuditFilters() {
  // 監査ログタブの絞り込み状態（タブ切替時も維持し、ログアウト・認証失効時に初期化する）
  const [auditCategory, setAuditCategory] = useState<PlayerLogCategory>('all');
  const [auditVisibility, setAuditVisibility] = useState<AdminLogVisibility>('all');
  const [auditFactionId, setAuditFactionId] = useState<number>(0);
  const [auditSeasonId, setAuditSeasonId] = useState<number | null>(null);
  const [auditAvailableSeasons, setAuditAvailableSeasons] = useState<number[]>([]);
  const [auditSearchInput, setAuditSearchInput] = useState('');
  const [auditSearchQuery, setAuditSearchQuery] = useState('');

  const resetAuditFilters = useCallback(() => {
    setAuditCategory('all');
    setAuditVisibility('all');
    setAuditFactionId(0);
    setAuditSeasonId(null);
    setAuditAvailableSeasons([]);
    setAuditSearchInput('');
    setAuditSearchQuery('');
  }, []);

  return {
    resetAuditFilters,
    filters: {
      category: auditCategory,
      visibility: auditVisibility,
      factionId: auditFactionId,
      auditSeasonId,
      availableSeasons: auditAvailableSeasons,
      searchInput: auditSearchInput,
      searchQuery: auditSearchQuery,
      onChangeCategory: setAuditCategory,
      onChangeVisibility: setAuditVisibility,
      onChangeFactionId: setAuditFactionId,
      onChangeAuditSeasonId: setAuditSeasonId,
      onChangeAvailableSeasons: setAuditAvailableSeasons,
      onChangeSearchInput: setAuditSearchInput,
      onChangeSearchQuery: setAuditSearchQuery,
    },
  };
}
