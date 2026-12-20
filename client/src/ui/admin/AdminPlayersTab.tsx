import { clearIfUnauthorized } from './adminSession';
import { MERGE_SESSION_EFFECTS } from './confirmations';
import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { api } from '../../shared/api';
import { AdminDebugAccount, FactionSummary, PALETTE_HEX } from '../../shared/protocol';
import { formatDisconnectDateTime, formatRelativeDisconnectTime } from '../appHelpers';

export type AdminPlayerOnlineFilter = 'all' | 'online' | 'offline';
export type AdminPlayerFactionFilter = 'all' | 'unaffiliated' | number;
export type AdminPlayerSortKey =
  | 'default'
  | 'online'
  | 'created_desc'
  | 'created_asc'
  | 'ap_desc'
  | 'ap_asc'
  | 'username_asc'
  | 'same_ip_desc';

export interface AdminPlayerFilterOptions {
  onlineFilter?: AdminPlayerOnlineFilter;
  factionFilter?: AdminPlayerFactionFilter;
  sameIpOnly?: boolean;
  ipCounts?: Record<string, number>;
}

const MAX_MERGE_SOURCE_CANDIDATES = 50;

/** User-Agent 文字列を一覧表示用の簡潔な「ブラウザ / OS」表記へ要約する */
export function summarizeUserAgent(ua: string | null): string {
  if (!ua || !ua.trim()) return 'UA未記録';
  const s = ua.trim();

  let browser = '';
  const edg = s.match(/Edg(?:A|iOS)?\/(\d+)/);
  const opr = s.match(/(?:OPR|Opera)\/(\d+)/);
  const ff = s.match(/(?:Firefox|FxiOS)\/(\d+)/);
  const crios = s.match(/CriOS\/(\d+)/);
  const chrome = s.match(/Chrome\/(\d+)/);
  const safari = s.match(/Version\/(\d+(?:\.\d+)?).*Safari\//);
  if (edg) browser = `Edge ${edg[1]}`;
  else if (opr) browser = `Opera ${opr[1]}`;
  else if (ff) browser = `Firefox ${ff[1]}`;
  else if (crios) browser = `Chrome ${crios[1]}`;
  else if (chrome && !s.includes('Chromium/')) browser = `Chrome ${chrome[1]}`;
  else if (safari) browser = `Safari ${safari[1]}`;

  let os = '';
  const chAndroid = s.match(/\[CH:\s*Android(?:\s+(\d+(?:\.\d+)*))?(?:;\s*([^\]]+))?\]/);
  if (chAndroid) {
    const ver = chAndroid[1]?.trim() ?? '';
    const model = chAndroid[2]?.trim() ?? '';
    os = ver ? `Android ${ver}` : 'Android';
    if (model) os += ` (${model})`;
  } else if (/iPhone|iPad|iPod/.test(s)) {
    os = 'iOS';
  } else if (/Android/.test(s)) {
    const isReducedAndroid = /Android\s+10;\s*K\b/.test(s);
    const androidVer = !isReducedAndroid ? s.match(/Android\s+(\d+(?:\.\d+)*)/) : null;
    os = androidVer ? `Android ${androidVer[1]}` : 'Android';
  } else if (/Windows NT/.test(s)) {
    os = 'Windows';
  } else if (/CrOS/.test(s)) {
    os = 'ChromeOS';
  } else if (/Macintosh|Mac OS X/.test(s)) {
    os = 'macOS';
  } else if (/Linux/.test(s)) {
    os = 'Linux';
  }

  if (browser && os) return `${browser} / ${os}`;
  if (browser) return browser;
  if (os) return os;
  return s.length > 48 ? `${s.slice(0, 48)}…` : s;
}

/** プレイヤー一覧を接続状態・勢力・同IP重複およびテキスト検索で絞り込む */
export function filterAdminAccounts(
  accounts: AdminDebugAccount[],
  searchQuery: string,
  resolvedHosts: Record<string, string | null> = {},
  options: AdminPlayerFilterOptions = {}
): AdminDebugAccount[] {
  const query = searchQuery.trim().toLowerCase();
  const onlineFilter = options.onlineFilter ?? 'all';
  const factionFilter = options.factionFilter ?? 'all';
  const sameIpOnly = Boolean(options.sameIpOnly);
  const ipCounts = options.ipCounts ?? {};

  if (!query && onlineFilter === 'all' && factionFilter === 'all' && !sameIpOnly) {
    return accounts;
  }

  return accounts.filter((acc) => {
    if (onlineFilter === 'online' && !acc.is_online) return false;
    if (onlineFilter === 'offline' && acc.is_online) return false;

    if (factionFilter === 'unaffiliated' && acc.faction_id !== 0) return false;
    if (typeof factionFilter === 'number' && acc.faction_id !== factionFilter) return false;

    if (sameIpOnly && (!acc.last_ip || (ipCounts[acc.last_ip] ?? 0) < 2)) {
      return false;
    }

    if (!query) return true;
    const fname = (acc.faction_id > 0 ? acc.faction_name : '無所属').toLowerCase();
    if (acc.username.toLowerCase().includes(query) || fname.includes(query)) {
      return true;
    }
    if (acc.last_ip?.toLowerCase().includes(query)) return true;
    if (acc.registered_ip?.toLowerCase().includes(query)) return true;
    if (acc.last_user_agent?.toLowerCase().includes(query)) return true;
    const lastHost =
      (acc.last_ip && resolvedHosts[acc.last_ip]) || acc.last_remote_host || null;
    if (lastHost?.toLowerCase().includes(query)) return true;
    const regHost =
      (acc.registered_ip && resolvedHosts[acc.registered_ip]) || acc.registered_remote_host || null;
    if (regHost?.toLowerCase().includes(query)) return true;
    return false;
  });
}

/** プレイヤー一覧を指定ソートキーで安定ソートする（タイブレークは ID 順） */
export function sortAdminAccounts(
  accounts: AdminDebugAccount[],
  sortKey: AdminPlayerSortKey,
  ipCounts: Record<string, number> = {}
): AdminDebugAccount[] {
  if (sortKey === 'default') return accounts;
  const copy = [...accounts];
  copy.sort((a, b) => {
    switch (sortKey) {
      case 'online': {
        if (a.is_online !== b.is_online) return a.is_online ? -1 : 1;
        if (!a.is_online && !b.is_online) {
          const da = a.last_disconnected_at ?? -1;
          const db = b.last_disconnected_at ?? -1;
          if (da !== db) return db - da;
        }
        return a.id - b.id;
      }
      case 'created_desc': {
        const cmp = b.created_at.localeCompare(a.created_at);
        return cmp !== 0 ? cmp : b.id - a.id;
      }
      case 'created_asc': {
        const cmp = a.created_at.localeCompare(b.created_at);
        return cmp !== 0 ? cmp : a.id - b.id;
      }
      case 'ap_desc':
        return b.ap !== a.ap ? b.ap - a.ap : a.id - b.id;
      case 'ap_asc':
        return a.ap !== b.ap ? a.ap - b.ap : a.id - b.id;
      case 'username_asc': {
        const cmp = a.username.localeCompare(b.username, 'ja');
        return cmp !== 0 ? cmp : a.id - b.id;
      }
      case 'same_ip_desc': {
        const ca = a.last_ip ? (ipCounts[a.last_ip] ?? 0) : 0;
        const cb = b.last_ip ? (ipCounts[b.last_ip] ?? 0) : 0;
        if (ca !== cb) return cb - ca;
        const ipCmp = (a.last_ip ?? '\uffff').localeCompare(b.last_ip ?? '\uffff');
        return ipCmp !== 0 ? ipCmp : a.id - b.id;
      }
    }
  });
  return copy;
}

/** 最終接続 IP ごとのアカウント数を集計する */
export function countAccountsByIp(accounts: AdminDebugAccount[]): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const acc of accounts) {
    if (!acc.last_ip) continue;
    counts[acc.last_ip] = (counts[acc.last_ip] ?? 0) + 1;
  }
  return counts;
}

/** 逆引き状態の表示ラベルを返す（通信・認証失敗と PTR 未設定を区別する） */
export function formatReverseDnsStatus(
  ip: string,
  host: string | null,
  resolvedHosts: Record<string, string | null>,
  resolvingIps: Record<string, boolean>,
  failedIps: Record<string, boolean>
): string {
  if (resolvingIps[ip]) return '（逆引き中...）';
  if (failedIps[ip]) return ' / 取得失敗';
  if (host) return ` / ${host}`;
  if (ip in resolvedHosts) return ' / 逆引きなし';
  return '';
}

function formatCreatedAt(iso: string): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString('ja-JP', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  });
}

/** 引き継ぎ元（作り直した無所属アカウント）候補を新しい登録順（ID 降順）で絞り込む */
export function filterMergeSourceCandidates(
  accounts: AdminDebugAccount[],
  targetUserId: number,
  searchQuery: string
): AdminDebugAccount[] {
  const q = searchQuery.trim().toLowerCase();
  return accounts
    .filter((acc) => {
      if (acc.id === targetUserId || acc.faction_id > 0) {
        return false;
      }
      return q === '' || acc.username.toLowerCase().includes(q);
    })
    .sort((a, b) => b.id - a.id);
}

interface AdminMergePanelProps {
  mergeTarget: AdminDebugAccount;
  debugAccounts: AdminDebugAccount[];
  busy: boolean;
  onClose: () => void;
  onMergeUser: (target: AdminDebugAccount, source: AdminDebugAccount) => Promise<boolean>;
}

/** 引き継ぎパネルを切り出し、候補検索時のメイン一覧（最大 2,000 行）再描画を防ぐ */
function AdminMergePanel({
  mergeTarget,
  debugAccounts,
  busy,
  onClose,
  onMergeUser,
}: AdminMergePanelProps) {
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [mergeSourceId, setMergeSourceId] = useState<number | null>(null);
  const [mergeSourceSearch, setMergeSourceSearch] = useState('');

  useEffect(() => {
    panelRef.current?.scrollIntoView?.({ behavior: 'smooth', block: 'nearest' });
  }, []);

  const mergeCandidates = filterMergeSourceCandidates(
    debugAccounts,
    mergeTarget.id,
    mergeSourceSearch
  );
  const mergeSource =
    mergeSourceId !== null
      ? (mergeCandidates.find((acc) => acc.id === mergeSourceId) ?? null)
      : null;

  useEffect(() => {
    if (mergeSourceId !== null && !mergeSource) {
      setMergeSourceId(null);
    }
  }, [mergeSourceId, mergeSource]);

  const executeMerge = async () => {
    if (!mergeSource) return;
    const ok = await onMergeUser(mergeTarget, mergeSource);
    if (ok) {
      onClose();
    }
  };

  return (
    <div class="admin-merge-panel" ref={panelRef}>
      <div class="admin-merge-header">
        <div class="section-title" style={{ marginBottom: 0 }}>
          アカウント引き継ぎ（パスワード移植・マージ）
        </div>
        <button type="button" class="btn btn-sm" disabled={busy} onClick={onClose}>
          閉じる
        </button>
      </div>
      <div class="field-hint" style={{ marginTop: 0, marginBottom: '10px' }}>
        ログイン情報を忘れたプレイヤーが作り直した無所属アカウントのパスワードを、元のアカウントへ引き継ぎます。
        <br />IPごとの登録制限は、アカウントを削除しても解除されません。時間をおいて再試行するよう案内してください。
        シーズンの登録人数が上限に達している場合は、空きができてから再登録できます。
      </div>

      <div class="admin-merge-box">
        <div class="admin-merge-label">残すアカウント（元のアカウント）</div>
        <div class="admin-merge-target-row">
          <span>
            <span
              class="color-dot"
              style={{
                background:
                  mergeTarget.faction_id > 0 ? PALETTE_HEX[mergeTarget.faction_color_id] : '#64748b',
              }}
            />
            <strong>{mergeTarget.username}</strong>
            {mergeTarget.is_leader ? ' [主]' : mergeTarget.is_vice_leader ? ' [副]' : ''}
          </span>
          <span style={{ color: 'var(--text-muted)', fontSize: '11px' }}>
            ID: {mergeTarget.id} / {mergeTarget.faction_id > 0 ? mergeTarget.faction_name : '無所属'} / AP{' '}
            {mergeTarget.ap}
          </span>
        </div>
      </div>

      <div class="admin-merge-box">
        <div class="admin-merge-label">
          取り込むアカウント（作り直した無所属アカウントを選択）
        </div>
        <div class="ranking-search-row" style={{ marginBottom: '6px' }}>
          <input
            class="input"
            type="search"
            placeholder="作り直した無所属アカウント名で検索..."
            value={mergeSourceSearch}
            onInput={(e) => setMergeSourceSearch((e.target as HTMLInputElement).value)}
          />
        </div>
        <div class="admin-merge-candidates">
          {mergeCandidates.length === 0 ? (
            <div class="field-hint" style={{ margin: '4px 2px' }}>
              引き継ぎ元にできる無所属アカウントがありません（勢力に所属中のアカウントは選択できません）。
            </div>
          ) : (
            mergeCandidates.slice(0, MAX_MERGE_SOURCE_CANDIDATES).map((cand) => {
              const selected = mergeSource?.id === cand.id;
              return (
                <button
                  key={cand.id}
                  type="button"
                  class={`admin-merge-candidate${selected ? ' selected' : ''}`}
                  disabled={busy}
                  onClick={() => setMergeSourceId(cand.id)}
                >
                  <span>
                    <strong>{cand.username}</strong>
                    <span style={{ color: 'var(--text-muted)', marginLeft: '6px' }}>
                      (ID: {cand.id})
                    </span>
                  </span>
                  <span style={{ color: 'var(--text-muted)', fontSize: '11px' }}>
                    無所属 / AP {cand.ap}
                    {cand.is_online ? ' / オンライン' : ''}
                  </span>
                </button>
              );
            })
          )}
        </div>
        {mergeCandidates.length > MAX_MERGE_SOURCE_CANDIDATES && (
          <div class="field-hint">
            一致 {mergeCandidates.length} 件中、先頭 {MAX_MERGE_SOURCE_CANDIDATES}{' '}
            件を表示しています。検索で絞り込んでください。
          </div>
        )}
      </div>

      {mergeSource && (
        <div class="admin-merge-summary">
          <div>
            <strong>残るデータ:</strong> {mergeTarget.username}（勢力・役職・AP・塗り記録・行動ログ・設定）
          </div>
          <div>
            <strong>移植する情報:</strong> {mergeSource.username} のパスワードのみ（AP は合算されません）
          </div>
          <div>
            <strong>削除されるアカウント:</strong> {mergeSource.username} (ID: {mergeSource.id})
          </div>
          <div>
            <strong>マージ後のログイン方法:</strong> ユーザー名「{mergeTarget.username}」＋「
              {mergeSource.username}」で設定したパスワード
          </div>
            <div>{MERGE_SESSION_EFFECTS}</div>
        </div>
      )}

      <div class="admin-merge-actions">
        <button type="button" class="btn btn-sm" disabled={busy} onClick={onClose}>
          キャンセル
        </button>
        <button
          type="button"
          class="btn btn-danger btn-sm"
          disabled={busy || !mergeSource}
          onClick={() => void executeMerge()}
        >
          引き継ぎを実行
        </button>
      </div>
    </div>
  );
}

export interface AdminPlayersTabProps {
  clearAdminSession: () => void;
  debugAccounts: AdminDebugAccount[];
  factions: FactionSummary[];
  nowUnix: number;
  busy: boolean;
  searchInput: string;
  onlineFilter: AdminPlayerOnlineFilter;
  factionFilter: AdminPlayerFactionFilter;
  sameIpOnly: boolean;
  sortKey: AdminPlayerSortKey;
  onChangeSearchInput: (value: string) => void;
  onChangeOnlineFilter: (value: AdminPlayerOnlineFilter) => void;
  onChangeFactionFilter: (value: AdminPlayerFactionFilter) => void;
  onChangeSameIpOnly: (value: boolean) => void;
  onChangeSortKey: (value: AdminPlayerSortKey) => void;
  onResetFilters: () => void;
  onRefresh: () => void | Promise<void>;
  onDeleteUser: (account: AdminDebugAccount) => void | Promise<void>;
  onMergeUser: (target: AdminDebugAccount, source: AdminDebugAccount) => Promise<boolean>;
}

export function AdminPlayersTab({
  clearAdminSession,
  debugAccounts,
  factions,
  nowUnix,
  busy,
  searchInput,
  onlineFilter,
  factionFilter,
  sameIpOnly,
  sortKey,
  onChangeSearchInput,
  onChangeOnlineFilter,
  onChangeFactionFilter,
  onChangeSameIpOnly,
  onChangeSortKey,
  onResetFilters,
  onRefresh,
  onDeleteUser,
  onMergeUser,
}: AdminPlayersTabProps) {
  const [debouncedSearch, setDebouncedSearch] = useState(searchInput);
  const [visibleCount, setVisibleCount] = useState(100);
  const [mergeTargetId, setMergeTargetId] = useState<number | null>(null);
  const [expandedIds, setExpandedIds] = useState<Record<number, boolean>>({});
  const [resolvedHosts, setResolvedHosts] = useState<Record<string, string | null>>({});
  const [resolvingIps, setResolvingIps] = useState<Record<string, boolean>>({});
  const [failedReverseIps, setFailedReverseIps] = useState<Record<string, boolean>>({});

  useEffect(() => {
    const timer = setTimeout(() => {
      setDebouncedSearch(searchInput);
      setVisibleCount(100);
    }, 200);
    return () => clearTimeout(timer);
  }, [searchInput]);

  useEffect(() => {
    setVisibleCount(100);
  }, [onlineFilter, factionFilter, sameIpOnly, sortKey]);

  useEffect(() => {
    if (mergeTargetId !== null && !debugAccounts.some((acc) => acc.id === mergeTargetId)) {
      setMergeTargetId(null);
    }
  }, [debugAccounts, mergeTargetId]);

  const mergeTarget =
    mergeTargetId !== null ? (debugAccounts.find((acc) => acc.id === mergeTargetId) ?? null) : null;

  const ipCounts = useMemo(() => countAccountsByIp(debugAccounts), [debugAccounts]);
  const filteredAccounts = useMemo(() => {
    const filtered = filterAdminAccounts(debugAccounts, debouncedSearch, resolvedHosts, {
      onlineFilter,
      factionFilter,
      sameIpOnly,
      ipCounts,
    });
    return sortAdminAccounts(filtered, sortKey, ipCounts);
  }, [
    debugAccounts,
    debouncedSearch,
    resolvedHosts,
    onlineFilter,
    factionFilter,
    sameIpOnly,
    ipCounts,
    sortKey,
  ]);
  const onlineAccountCount = debugAccounts.filter((a) => a.is_online).length;
  const hasActiveFilter =
    searchInput.trim() !== '' ||
    onlineFilter !== 'all' ||
    factionFilter !== 'all' ||
    sameIpOnly ||
    sortKey !== 'default';

  const pendingReverseIps = useRef(new Set<string>());
  useEffect(() => () => pendingReverseIps.current.clear(), []);
  const lookupReverseDns = async (ip: string) => {
    if (!ip || pendingReverseIps.current.has(ip)) return;
    pendingReverseIps.current.add(ip);
    setResolvingIps((prev) => ({ ...prev, [ip]: true }));
    setFailedReverseIps((prev) => {
      if (!prev[ip]) return prev;
      const next = { ...prev };
      delete next[ip];
      return next;
    });
    try {
      const res = await api.adminReverseDns(ip);
      setResolvedHosts((prev) => ({ ...prev, [ip]: res.hostname }));
    } catch (err) {
      if (!pendingReverseIps.current.has(ip) || clearIfUnauthorized(err, clearAdminSession)) return;
      setFailedReverseIps((prev) => ({ ...prev, [ip]: true }));
    } finally {
      pendingReverseIps.current.delete(ip);
      setResolvingIps((prev) => {
        const next = { ...prev };
        delete next[ip];
        return next;
      });
    }
  };

  const toggleExpand = (acc: AdminDebugAccount) => {
    const willExpand = !expandedIds[acc.id];
    setExpandedIds((prev) => ({ ...prev, [acc.id]: willExpand }));
    if (willExpand) {
      if (acc.last_ip && acc.last_remote_host === null && !(acc.last_ip in resolvedHosts)) {
        void lookupReverseDns(acc.last_ip);
      }
      if (
        acc.registered_ip &&
        acc.registered_ip !== acc.last_ip &&
        acc.registered_remote_host === null &&
        !(acc.registered_ip in resolvedHosts)
      ) {
        void lookupReverseDns(acc.registered_ip);
      }
    }
  };

  const getHostForIp = (ip: string | null, serverCached: string | null): string | null => {
    if (!ip) return null;
    if (ip in resolvedHosts) return resolvedHosts[ip];
    return serverCached;
  };
  return (
    <section class="admin-card">
      <h2>プレイヤー管理</h2>
      {mergeTarget && (
        <AdminMergePanel
          key={mergeTarget.id}
          mergeTarget={mergeTarget}
          debugAccounts={debugAccounts}
          busy={busy}
          onClose={() => setMergeTargetId(null)}
          onMergeUser={onMergeUser}
        />
      )}
      <div>
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            flexWrap: 'wrap',
            gap: '8px',
            marginBottom: '8px',
          }}
        >
          <div class="section-title" style={{ marginBottom: 0 }}>
            登録済みプレイヤー一覧（{debugAccounts.length} 人 / オンライン {onlineAccountCount} 人
            {filteredAccounts.length !== debugAccounts.length
              ? ` / 表示 ${filteredAccounts.length} 人`
              : ''}
            ）
          </div>
          <button
            type="button"
            class="btn btn-sm"
            disabled={busy}
            onClick={() => void onRefresh()}
          >
            更新
          </button>
        </div>
        <div class="logs-filter-bar">
          <select
            class="input logs-faction-select"
            aria-label="接続状態で絞り込み"
            value={onlineFilter}
            onChange={(e) =>
              onChangeOnlineFilter((e.target as HTMLSelectElement).value as AdminPlayerOnlineFilter)
            }
          >
            <option value="all">接続状態: すべて</option>
            <option value="online">オンラインのみ</option>
            <option value="offline">オフラインのみ</option>
          </select>

          <select
            class="input logs-faction-select"
            aria-label="勢力で絞り込み"
            value={String(factionFilter)}
            onChange={(e) => {
              const v = (e.target as HTMLSelectElement).value;
              if (v === 'all' || v === 'unaffiliated') {
                onChangeFactionFilter(v);
              } else {
                const id = Number(v);
                onChangeFactionFilter(Number.isFinite(id) && id > 0 ? id : 'all');
              }
            }}
          >
            <option value="all">すべての勢力</option>
            <option value="unaffiliated">無所属のみ</option>
            {factions.map((f) => (
              <option key={f.id} value={String(f.id)}>
                {f.name}
              </option>
            ))}
          </select>

          <select
            class="input logs-faction-select"
            aria-label="並び順"
            value={sortKey}
            onChange={(e) =>
              onChangeSortKey((e.target as HTMLSelectElement).value as AdminPlayerSortKey)
            }
          >
            <option value="default">並び順: 既定（勢力・役職順）</option>
            <option value="online">オンライン優先</option>
            <option value="created_desc">登録が新しい順</option>
            <option value="created_asc">登録が古い順</option>
            <option value="ap_desc">AP が多い順</option>
            <option value="ap_asc">AP が少ない順</option>
            <option value="username_asc">プレイヤー名順</option>
            <option value="same_ip_desc">同IP人数が多い順</option>
          </select>

          <label class="admin-players-checkbox">
            <input
              type="checkbox"
              checked={sameIpOnly}
              onChange={(e) => onChangeSameIpOnly((e.target as HTMLInputElement).checked)}
            />
            同IP重複のみ
          </label>

          <div class="logs-search-wrap">
            <input
              class="input logs-search-input"
              type="search"
              placeholder="プレイヤー名・勢力名・IP・ホスト・UAで検索..."
              value={searchInput}
              onInput={(e) => onChangeSearchInput((e.target as HTMLInputElement).value)}
            />
            {hasActiveFilter && (
              <button
                type="button"
                class="btn btn-sm"
                onClick={() => {
                  onResetFilters();
                  setDebouncedSearch('');
                }}
              >
                クリア
              </button>
            )}
          </div>
        </div>
        <div class="admin-account-preview" style={{ maxHeight: '480px' }}>
          {filteredAccounts.length === 0 ? (
            <div class="field-hint">
              {debugAccounts.length === 0
                ? 'まだプレイヤーが登録されていません。'
                : '一致するプレイヤーが見つかりません。'}
            </div>
          ) : (
            filteredAccounts.slice(0, visibleCount).map((acc) => {
              const isExpanded = !!expandedIds[acc.id];
              const lastHost = getHostForIp(acc.last_ip, acc.last_remote_host);
              const regHost = getHostForIp(acc.registered_ip, acc.registered_remote_host);
              const sameIpCount = acc.last_ip ? (ipCounts[acc.last_ip] ?? 0) : 0;
              const regDiffers = !!acc.registered_ip && acc.registered_ip !== acc.last_ip;
              return (
                <div key={acc.id} class="admin-player-item">
                  <div class="admin-account-row">
                    <span>
                      <span
                        class="color-dot"
                        style={{
                          background:
                            acc.faction_id > 0 ? PALETTE_HEX[acc.faction_color_id] : '#64748b',
                        }}
                      />
                      <strong>{acc.username}</strong>
                      {acc.is_leader ? ' [主]' : acc.is_vice_leader ? ' [副]' : ''}
                    </span>
                    <span
                      style={{
                        display: 'flex',
                        alignItems: 'center',
                        gap: '8px',
                        flexWrap: 'wrap',
                        color: 'var(--text-muted)',
                        fontSize: '11px',
                      }}
                    >
                      {acc.is_online ? (
                        <span class="admin-player-status online">
                          <span class="online-users-dot online" />
                          オンライン
                        </span>
                      ) : (
                        <span
                          class="admin-player-status offline"
                          title={formatDisconnectDateTime(acc.last_disconnected_at)}
                        >
                          <span class="online-users-dot offline-idle" />
                          {acc.last_disconnected_at !== null
                            ? `最終: ${formatRelativeDisconnectTime(acc.last_disconnected_at, nowUnix)}`
                            : '—'}
                        </span>
                      )}
                      <span>
                        {acc.faction_id > 0 ? acc.faction_name : '無所属'} / AP {acc.ap}
                      </span>
                      <button
                        type="button"
                        class="btn btn-sm"
                        onClick={() => toggleExpand(acc)}
                      >
                        {isExpanded ? '閉じる' : '詳細'}
                      </button>
                      <button
                        type="button"
                        class="btn btn-sm"
                        disabled={busy}
                        onClick={() => setMergeTargetId(acc.id)}
                      >
                        引き継ぎ
                      </button>
                      <button
                        type="button"
                        class="btn btn-danger btn-sm"
                        disabled={busy}
                        onClick={() => void onDeleteUser(acc)}
                      >
                        削除
                      </button>
                    </span>
                  </div>
                  <div class="admin-account-meta" onClick={() => toggleExpand(acc)}>
                    <span class="admin-mono">
                      {acc.last_ip ?? 'IP未記録'}
                      {lastHost ? ` (${lastHost})` : ''}
                    </span>
                    {regDiffers && (
                      <span class="admin-mono" title="登録時IP">
                        登録: {acc.registered_ip}
                      </span>
                    )}
                    {sameIpCount >= 2 && acc.last_ip && (
                      <button
                        type="button"
                        class="admin-ip-dup-badge"
                        title="このIPで絞り込み"
                        onClick={(e) => {
                          e.stopPropagation();
                          onChangeSearchInput(acc.last_ip ?? '');
                        }}
                      >
                        同IP {sameIpCount}人
                      </button>
                    )}
                    <span class="admin-ua-summary" title={acc.last_user_agent ?? 'UA未記録'}>
                      {summarizeUserAgent(acc.last_user_agent)}
                    </span>
                  </div>
                  {isExpanded && (
                    <div class="admin-account-detail">
                      <div class="admin-account-detail-row">
                        <span class="admin-account-detail-label">最終接続 IP</span>
                        <span class="admin-account-detail-value">
                          <span class="admin-mono">{acc.last_ip ?? '未記録'}</span>
                          {acc.last_ip && (
                            <>
                              <span class="admin-host-label">
                                {formatReverseDnsStatus(
                                  acc.last_ip,
                                  lastHost,
                                  resolvedHosts,
                                  resolvingIps,
                                  failedReverseIps
                                )}
                              </span>
                              <button
                                type="button"
                                class="btn btn-sm"
                                style={{ marginLeft: '6px', padding: '1px 6px', fontSize: '10px' }}
                                disabled={!!resolvingIps[acc.last_ip]}
                                onClick={() => void lookupReverseDns(acc.last_ip!)}
                              >
                                {failedReverseIps[acc.last_ip] ? '再試行' : '逆引き'}
                              </button>
                            </>
                          )}
                        </span>
                      </div>
                      <div class="admin-account-detail-row">
                        <span class="admin-account-detail-label">登録時 IP</span>
                        <span class="admin-account-detail-value">
                          <span class="admin-mono">{acc.registered_ip ?? '未記録'}</span>
                          {acc.registered_ip && (
                            <>
                              <span class="admin-host-label">
                                {formatReverseDnsStatus(
                                  acc.registered_ip,
                                  regHost,
                                  resolvedHosts,
                                  resolvingIps,
                                  failedReverseIps
                                )}
                              </span>
                              {regDiffers && (
                                <button
                                  type="button"
                                  class="btn btn-sm"
                                  style={{ marginLeft: '6px', padding: '1px 6px', fontSize: '10px' }}
                                  disabled={!!resolvingIps[acc.registered_ip]}
                                  onClick={() => void lookupReverseDns(acc.registered_ip!)}
                                >
                                  {failedReverseIps[acc.registered_ip] ? '再試行' : '逆引き'}
                                </button>
                              )}
                            </>
                          )}
                        </span>
                      </div>
                      <div class="admin-account-detail-row">
                        <span class="admin-account-detail-label">User-Agent</span>
                        <span class="admin-account-detail-value admin-mono">
                          {acc.last_user_agent ?? '未記録'}
                        </span>
                      </div>
                      <div class="admin-account-detail-row">
                        <span class="admin-account-detail-label">登録日時</span>
                        <span class="admin-account-detail-value">
                          {formatCreatedAt(acc.created_at)} (ID: {acc.id})
                        </span>
                      </div>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
        {filteredAccounts.length > visibleCount && (
          <div style={{ textAlign: 'center', marginTop: '8px' }}>
            <button
              type="button"
              class="btn btn-sm"
              onClick={() => setVisibleCount((n) => n + 100)}
            >
              さらに表示（残り {filteredAccounts.length - visibleCount} 人）
            </button>
          </div>
        )}
      </div>
    </section>
  );
}
