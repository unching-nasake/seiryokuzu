import {
  AdminDebugAccount,
  AdminLogEntry,
  AdminLogVisibility,
  AdminMergeUserResult,
  AdminReverseDnsResult,
  AdminSeedFactionsResult,
  AdminStatus,
  ApConfig,
  AutoPaintTargets,
  CellMetaResponse,
  CEASEFIRE_TERMS_DISPLAY_VERSION,
  CeasefireProposalDetail,
  CeasefireTermInput,
  CessionDirection,
  CessionMode,
  CessionProposalDetail,
  CessionSpan,
  CostConfig,
  DiplomacyState,
  FactionDetail,
  FactionDisplay,
  FactionSummary,
  GameRulesConfig,
  MAX_NOTIF_PER_CATEGORY,
  MapGenParams,
  NotificationItem,
  OnlineUsersResponse,
  PlayerLogCategory,
  PlayerLogEntry,
  PlayerLogScope,
  PlayerRankingEntry,
  SeasonPhase,
  SeasonStatus,
  SecessionPreview,
  SecessionResult,
  TimelapseAllianceHistoryEntry,
  TimelapseDiplomacySnapshotEntry,
  TimelapseEvent,
  TimelapseFactionMeta,
  TimelapseFrameMeta,
  TimelapseSeason,
  UserProfile,
} from './protocol';

export interface DbBackupInfo {
  filename: string;
  size_bytes: number;
  modified_unix: number;
}

export interface DbBackupsResponse {
  ok: boolean;
  backup_dir: string;
  interval_hours: number;
  keep_count: number;
  auto_prune_enabled?: boolean;
  auto_prune_disabled_reason?: string | null;
  manual_prune_required?: boolean;
  backups: DbBackupInfo[];
  unverified_legacy_backups?: DbBackupInfo[];
  legacy_warning?: string | null;
}

export interface DbBackupCreateResponse {
  partial?: boolean;
  partial_reason?: 'rotation_failed' | 'protection_commit_failed';
  can_retry_rotation?: boolean;
  warning?: string;
  ok: boolean;
  backup: DbBackupInfo;
  auto_prune_applied?: boolean;
  auto_prune_removed_count?: number;
  auto_prune_skipped_reason?: string | null;
  manual_prune_required?: boolean;
}

export interface ServerNotificationItem {
  id: number;
  kind: NotificationItem['kind'] | string;
  title: string;
  message: string;
  action_kind: 'join_request' | 'ceasefire_offer' | 'cession_offer' | 'point_request' | null;
  action_target_id: number | null;
  proposal_id?: number | null;
  highlight_cells?: Array<[number, number]>;
  read: boolean;
  created_at: string;
}

export interface NotificationsListResponse {
  season_id: number;
  unread_count: number;
  items: ServerNotificationItem[];
}

export interface AutoPaintConfigResponse {
  ok: boolean;
  auto_paint_enabled: boolean;
  auto_paint_reserve_ap: number;
  auto_paint_mode: 'all' | 'targeted';
  auto_paint_target_layers: number;
  auto_paint_targets: AutoPaintTargets;
  auto_paint_strategy: 'default' | 'invade' | 'defend';
  auto_paint_strategy_faction_id: number;
  auto_paint_version?: number;
}

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
    public code?: string,
    public data?: unknown
  ) {
    super(message);
    this.name = 'ApiError';
  }
}

export function isActorChangedError(err: unknown): boolean {
  return err instanceof ApiError && (err.status === 401 || err.code === 'actor_changed');
}

/** 通信断・タイムアウト・ゲートウェイ障害等でサーバー側の成否が確定できないエラーか */
export function isUnknownOutcomeError(err: unknown): boolean {
  if (err instanceof ApiError) {
    return err.status === 0 || err.status === 502 || err.status === 503 || err.status === 504;
  }
  if (err instanceof TypeError) return true;
  if (typeof DOMException !== 'undefined' && err instanceof DOMException && err.name === 'AbortError') {
    return true;
  }
  return err instanceof Error && err.name === 'AbortError';
}

export function isResolvedJoinRequestError(err: unknown): boolean {
  return err instanceof ApiError &&
    (err.status === 404 || (err.status === 409 && err.code === 'join_request_invalidated'));
}

const DEFAULT_API_TIMEOUT_MS = 15_000;

let activeAdminSessionId: string | null = null;

export function setActiveAdminSessionId(sessionId: string | null): void {
  activeAdminSessionId = sessionId;
}

export function getActiveAdminSessionId(): string | null {
  return activeAdminSessionId;
}

export type RequestOptions = RequestInit & {
  timeoutMs?: number;
};

type AdminConfigUpdate<T> = T & { patch?: { changes: Partial<T>; base: Partial<T> } };

async function request<T>(
  path: string,
  opts: RequestOptions = {},
  onHeaders?: (headers: Headers) => void,
  onResponse?: (response: Response) => void
): Promise<T> {
  const { timeoutMs = DEFAULT_API_TIMEOUT_MS, signal: externalSignal, ...fetchOpts } = opts;
  const headers = new Headers(fetchOpts.headers);
  if (fetchOpts.body && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }
  if (
    activeAdminSessionId &&
    path.startsWith('/api/admin/') &&
    path !== '/api/admin/me' &&
    path !== '/api/admin/login' &&
    path !== '/api/admin/logout' &&
    !headers.has('X-Admin-Session-Id')
  ) {
    headers.set('X-Admin-Session-Id', activeAdminSessionId);
  }

  const controller = new AbortController();
  let timedOut = false;
  let onExternalAbort: (() => void) | undefined;
  if (externalSignal) {
    if (externalSignal.aborted) {
      controller.abort(externalSignal.reason);
    } else {
      onExternalAbort = () => controller.abort(externalSignal.reason);
      externalSignal.addEventListener('abort', onExternalAbort, { once: true });
    }
  }
  const timeoutId =
    timeoutMs > 0
      ? globalThis.setTimeout(() => {
          timedOut = true;
          controller.abort();
        }, timeoutMs)
      : null;

  let res: Response;
  let text: string;
  try {
    // HttpOnly Cookie 認証のため既定は同一オリジンの資格情報を送信し、ゲスト取得など明示指定時はそれを優先する
    res = await fetch(path, {
      ...fetchOpts,
      credentials: fetchOpts.credentials ?? 'same-origin',
      headers,
      signal: controller.signal,
    });
    onResponse?.(res);
    text = await res.text();
  } catch (err) {
    if (timedOut) {
      throw new ApiError(0, '通信がタイムアウトしました');
    }
    throw err;
  } finally {
    if (timeoutId !== null) {
      globalThis.clearTimeout(timeoutId);
    }
    if (externalSignal && onExternalAbort) {
      externalSignal.removeEventListener('abort', onExternalAbort);
    }
  }
  const trimmed = text.trim();

  if (res.ok && res.status === 204 && !trimmed) {
    return {} as T;
  }

  let data: unknown = {};
  let parseFailed = false;
  if (!trimmed) {
    parseFailed = true;
    data = { error: `HTTP ${res.status}` };
  } else {
    try {
      data = JSON.parse(text);
    } catch {
      parseFailed = true;
      // 502 HTML 等の長文・タグ付きレスポンスはそのまま出さずステータス表記へフォールバック
      const isHtmlOrTooLong = trimmed.length > 200 || /<[a-z!/]/i.test(trimmed);
      data = { error: isHtmlOrTooLong ? `HTTP ${res.status}` : trimmed };
    }
  }

  if (!res.ok) {
    const msg =
      typeof data === 'object' && data && 'error' in data
        ? String((data as { error: unknown }).error)
        : `HTTP ${res.status}`;
    const code = data && typeof data === 'object' && 'code' in data && typeof data.code === 'string'
      ? data.code : undefined;
    throw new ApiError(res.status, msg, code, data);
  }

  const contentType = res.headers.get('content-type') ?? '';
  const isJsonContentType =
    !contentType || /\bapplication\/(?:[\w.+-]+\+)?json\b/i.test(contentType);
  if (parseFailed || !isJsonContentType) {
    throw new ApiError(res.status, 'サーバーから不正なレスポンスを受信しました');
  }
  onHeaders?.(res.headers);
  return data as T;
}

export type ActorContext = Pick<UserProfile, 'logout_id' | 'faction_id'>;

function actorHeaders(owner: ActorContext, options?: { allowUnaffiliated?: boolean }) {
  const allowUnaffiliated = options?.allowUnaffiliated ?? false;
  const validFaction = allowUnaffiliated ? owner.faction_id >= 0 : owner.faction_id > 0;
  if (!owner.logout_id || !validFaction) {
    throw new Error(
      'セッションまたは所属勢力が確認できません。本人情報と所属を再取得してから再確認してください'
    );
  }
  return { 'X-Logout-Id': owner.logout_id, 'X-Expected-Faction-Id': String(owner.faction_id) };
}

export type ConfirmedActor = ActorContext & Pick<UserProfile, 'id'>;

function confirmedHeaders(actor: ConfirmedActor, allowUnaffiliated = false) {
  if (!actor.logout_id || !actor.id) throw new ApiError(409, '本人情報を再取得してから再確認してください', 'actor_changed');
  return { ...actorHeaders(actor, { allowUnaffiliated }), 'X-Expected-User-Id': String(actor.id) };
}

function removalHeaders(actor: ConfirmedActor, username: string, faction: string) {
  const encode = (name: string) => btoa(String.fromCharCode(...new TextEncoder().encode(name)));
  return {
    ...confirmedHeaders(actor),
    'X-Confirmed-Names': encode(username) + '.' + encode(faction),
  };
}

function cessionHeaders(owner: ActorContext) {
  if (!owner.logout_id || owner.faction_id <= 0) throw new Error('セッションと所属勢力を再確認してください');
  return { 'X-Logout-Id': owner.logout_id, 'X-Expected-Faction-Id': String(owner.faction_id) };
}

export const api = {
  getSeasonStatus: () => request<SeasonStatus>('/api/season/status'),
  getOnlineUsers: (opts?: RequestOptions) => request<OnlineUsersResponse>('/api/online-users', opts),
  getMe: () => request<UserProfile>('/api/auth/me'),
  register: async (username: string, password: string, inviteCode?: string, turnstileToken?: string) => {
    const body: Record<string, string> = { username, password };
    if (inviteCode !== undefined) {
      body.invite_code = inviteCode;
    }
    if (turnstileToken !== undefined) {
      body.turnstile_token = turnstileToken;
    }
    let created = false;
    let receipt: string | null = null;
    try {
      const result = await request<{ ok: boolean; user: UserProfile }>('/api/auth/register', {
        method: 'POST',
        body: JSON.stringify(body),
      }, undefined, response => {
        created = response.status === 201;
        receipt = response.headers.get('x-registration-result');
      });
      if (result?.ok && result.user?.id) return result;
      throw new ApiError(0, '登録結果を確認できません');
    } catch (err) {
      if (!created) throw err;
      const user = await api.getMe().catch(() => null);
      if (user?.logout_id && user.username === username.trim() && receipt &&
          receipt === `${user.season_id}:${user.map_generation}:${user.id}:${user.logout_id}`) {
        return { ok: true, user };
      }
      throw new ApiError(0, '登録結果を確認できません。登録済みの場合はログイン画面からログインしてください');
    }
  },
  login: async (username: string, password: string) => {
    let accepted = false;
    let receipt: string | null = null;
    const matches = (user?: UserProfile | null): user is UserProfile => !!user &&
      Number.isSafeInteger(user.id) && user.id > 0 && user.username === username.trim() &&
      typeof user.logout_id === 'string' && !!user.logout_id &&
      Number.isSafeInteger(user.season_id) && Number.isSafeInteger(user.map_generation) &&
      Number.isSafeInteger(user.faction_id) && Number.isFinite(user.ap) && Number.isFinite(user.max_ap) &&
      typeof user.auto_paint_enabled === 'boolean' && !!user.permissions &&
      typeof user.permissions.is_leader === 'boolean' && typeof user.permissions.is_vice_leader === 'boolean' &&
      Array.isArray(user.incoming_join_requests) && Array.isArray(user.outgoing_join_request_faction_ids) &&
      (receipt === null || receipt === `${user.season_id}:${user.map_generation}:${user.id}:${user.logout_id}`);
    try {
      const result = await request<{ ok: boolean; user: UserProfile }>('/api/auth/login', {
        method: 'POST',
        body: JSON.stringify({ username, password }),
      }, undefined, response => {
        accepted = response.ok;
        receipt = response.headers.get('x-login-result');
      });
      if (result?.ok === true && matches(result.user)) return result;
    } catch (err) {
      if (!accepted) throw err;
    }
    // Cookie だけ更新された場合も、今回発行したセッションとの一致を必須にする。
    const user = await api.getMe().catch(() => null);
    if (receipt && matches(user)) return { ok: true, user };
    throw new ApiError(0, 'ログイン結果を確認できません。画面を再読み込みしてください');
  },
  logout: (logoutId: string, pushEndpoints: string[]) => request<{ ok: boolean; session_changed?: boolean }>('/api/auth/logout', {
    method: 'POST',
    headers: { 'X-Logout-Id': logoutId },
    body: JSON.stringify({ push_endpoints: pushEndpoints }),
  }),

  listFactionDisplay: async (signal?: AbortSignal) => {
    let generation = '';
    const rows = await request<FactionDisplay[]>('/api/factions/display',
      { cache: 'no-store', signal }, headers => { generation = headers.get('x-board-generation') ?? ''; });
    if (!generation) throw new Error('勢力表示一覧の盤面世代がありません');
    return { generation, rows };
  },
  listFactions: async (): Promise<FactionSummary[] & { boardGeneration?: string }> => {
    let boardGeneration: string | undefined;
    const rows = await request<FactionSummary[]>('/api/factions', {}, headers => {
      boardGeneration = headers.get('x-board-generation') ?? undefined;
    });
    return boardGeneration ? Object.assign(rows, { boardGeneration }) : rows;
  },
  getAllianceRankings: () => request<{
    season_id: number;
    map_generation: number;
    factions: Pick<FactionSummary, 'id' | 'name' | 'territory_count' | 'member_count' | 'ranking_alliance_id'>[];
    alliances: import('./protocol').Alliance[];
  }>('/api/rankings/alliances', { cache: 'no-store', credentials: 'omit' }),
  getPlayerRankings: async (): Promise<PlayerRankingEntry[] & { boardGeneration?: string }> => {
    let boardGeneration: string | undefined;
    const rows = await request<PlayerRankingEntry[]>('/api/rankings/players', {}, headers => {
      boardGeneration = headers.get('x-board-generation') ?? undefined;
    });
    return boardGeneration ? Object.assign(rows, { boardGeneration }) : rows;
  },
  getCellMeta: (x: number, y: number, signal?: AbortSignal) =>
    request<CellMetaResponse>(`/api/board/cell?x=${Math.trunc(x)}&y=${Math.trunc(y)}`, {
      signal,
    }),
  getPlayerLogs: (
    category: Exclude<PlayerLogCategory, 'ap'> = 'all',
    limit = 100,
    opts?: {
      before_id?: number | null;
      after_id?: number | null;
      scope?: PlayerLogScope;
      faction_id?: number | null;
      q?: string;
      omitCredentials?: boolean;
    }
  ) => {
    const params = new URLSearchParams();
    params.set('category', category);
    params.set('limit', String(limit));
    if (opts?.before_id && opts.before_id > 0) {
      params.set('before_id', String(opts.before_id));
    }
    if (opts?.after_id && opts.after_id > 0) {
      params.set('after_id', String(opts.after_id));
    }
    if (opts?.scope && opts.scope !== 'all') {
      params.set('scope', opts.scope);
    }
    if (opts?.faction_id && opts.faction_id > 0) {
      params.set('faction_id', String(opts.faction_id));
    }
    const q = opts?.q?.trim();
    if (q) {
      params.set('q', q);
    }
    return request<{
      logs: PlayerLogEntry[];
      has_more: boolean;
      next_before_id: number | null;
      viewer_user_id?: number | null;
      viewer_faction_id?: number;
      viewer_can_manage_members?: boolean;
    }>(
      `/api/logs?${params.toString()}`,
      opts?.omitCredentials ? { credentials: 'omit' } : undefined
    );
  },
  listTimelapseSeasons: (signal?: AbortSignal) =>
    request<{ seasons: TimelapseSeason[] }>('/api/timelapse/seasons', { signal }),
  listTimelapseFrames: (seasonId: number, signal?: AbortSignal) =>
    request<{
      season: TimelapseSeason;
      frames: TimelapseFrameMeta[];
      factions: TimelapseFactionMeta[];
      alliance_history?: TimelapseAllianceHistoryEntry[];
      diplomacy_snapshots?: TimelapseDiplomacySnapshotEntry[];
      events?: TimelapseEvent[];
    }>(
      `/api/timelapse/frames?season_id=${seasonId}`, { signal }
    ),
  adminCaptureTimelapse: (entityGeneration: string, operationId?: string) =>
    request<{ ok: boolean; tick_number: number; replayed?: boolean }>('/api/admin/timelapse/capture', {
      method: 'POST',
      headers: {
        'X-Expected-Entity-Generation': entityGeneration,
        ...(operationId ? { 'X-Idempotency-Key': operationId } : {}),
      },
    }),
  adminListDbBackups: () => request<DbBackupsResponse>('/api/admin/db/backups'),
  adminCreateDbBackup: () =>
    request<DbBackupCreateResponse>(
      '/api/admin/db/backup',
      {
        method: 'POST',
        timeoutMs: 180_000,
      }
    ),
  adminRotateDbBackups: () =>
    request<{ ok: boolean; deleted: number }>('/api/admin/db/backup/rotate', {
      method: 'POST',
    }),
  getFactionDetail: (id: number) => request<FactionDetail>(`/api/factions/${id}`),
  createFaction: (
    name: string,
    color_id: number,
    x: number,
    y: number,
    actor: ActorContext,
    expectedApCost?: number
  ) => {
    const body: Record<string, unknown> = { name, color_id, x, y };
    if (expectedApCost !== undefined) {
      body.expected_ap_cost = expectedApCost;
    }
    return request<{
      id: number;
      name: string;
      color_id: number;
      x: number;
      y: number;
      ap?: number;
      cost?: number;
      is_core?: boolean;
    }>('/api/factions', {
      method: 'POST',
      headers: actorHeaders(actor, { allowUnaffiliated: true }),
      body: JSON.stringify(body),
    });
  },
  joinFaction: (id: number, actor: ConfirmedActor) =>
    request<{ ok: boolean; faction_id: number }>(`/api/factions/${id}/join`, {
      method: 'POST',
      headers: confirmedHeaders(actor, true),
    }),
  requestJoinFaction: (id: number, actor: ConfirmedActor) =>
    request<{ ok: boolean }>(`/api/factions/${id}/join-request`, {
      method: 'POST',
      headers: confirmedHeaders(actor, true),
    }),
  cancelJoinRequest: (id: number, user: UserProfile) => {
    const requestId = user.outgoing_join_request_ids?.[id];
    if (!requestId) throw new ApiError(409, '参加申請を再取得してから再確認してください');
    return request<{ ok: boolean }>(`/api/factions/${id}/join-request`, {
      method: 'DELETE',
      headers: { ...confirmedHeaders(user, true), 'X-Expected-Request-Id': String(requestId) },
    });
  },
  acceptJoinRequest: (factionId: number, requestId: number, actor: ConfirmedActor) =>
    request<{ ok: boolean }>(`/api/factions/${factionId}/join-requests/${requestId}/accept`, {
      method: 'POST',
      headers: confirmedHeaders(actor),
    }),
  rejectJoinRequest: (factionId: number, requestId: number, actor: ConfirmedActor) =>
    request<{ ok: boolean }>(`/api/factions/${factionId}/join-requests/${requestId}/reject`, {
      method: 'POST',
      headers: confirmedHeaders(actor),
    }),
  leaveFaction: (id: number, actor: ConfirmedActor, username: string, faction: string, joinedGen: number) =>
    request<{ ok: boolean }>(`/api/factions/${id}/leave`, {
      method: 'POST',
      headers: { ...removalHeaders(actor, username, faction), 'X-Expected-Joined-Gen': String(joinedGen) },
    }),
  transferLeader: (factionId: number, target_user_id: number, actor: ConfirmedActor, joinedGen: number) =>
    request<{ ok: boolean; new_leader_user_id: number }>(
      `/api/factions/${factionId}/transfer-leader`,
      {
        method: 'POST',
        headers: { ...confirmedHeaders(actor), 'X-Expected-Joined-Gen': String(joinedGen) },
        body: JSON.stringify({ target_user_id }),
      }
    ),
  dissolveFaction: (factionId: number, actor: ConfirmedActor) =>
    request<{ ok: boolean; cleared_cells: number }>(`/api/factions/${factionId}/dissolve`, {
      method: 'POST',
      headers: confirmedHeaders(actor),
    }),
  getSecessionPreview: (factionId: number) =>
    request<SecessionPreview>(`/api/factions/${factionId}/secede/preview`),
  secedeFromFaction: async (
    factionId: number,
    name: string,
    color_id: number,
    expected_ap_cost: number,
    confirmation_token: string,
    generation?: string,
    boardId?: string
  ) => {
    try {
      const result = await request<SecessionResult>(`/api/factions/${factionId}/secede`, {
        method: 'POST',
        ...(boardId && { headers: { 'X-Secession-Board-Id': boardId } }),
        body: JSON.stringify({ name, color_id, expected_ap_cost, confirmation_token }),
      });
      const counts = [result?.seceded_cells, result?.core_count, result?.fixed_core_count, result?.random_core_count];
      if (!result || !Number.isSafeInteger(result.id) || result.id <= 0 || result.id === factionId ||
          result.name !== name || result.color_id !== color_id || result.origin_faction_id !== factionId ||
          (boardId ? result.board_id !== boardId : !generation || result.board_generation !== generation) ||
          counts.some(n => !Number.isSafeInteger(n) || n < 0) || !result.seceded_cells ||
          result.core_count !== result.fixed_core_count + result.random_core_count ||
          result.core_count > result.seceded_cells || typeof result.origin_extinct !== 'boolean' ||
          typeof result.war_declared !== 'boolean') {
        throw new ApiError(0, '独立結果を確認できません');
      }
      return result;
    } catch (err) {
      if (err instanceof ApiError && (err.status === 408 || err.status === 499 ||
          (err.status >= 200 && err.status < 300))) throw new ApiError(0, '独立結果を確認できません');
      throw err;
    }
  },
  kickMember: (
    factionId: number,
    user_id: number,
    actor: ConfirmedActor,
    username: string,
    faction: string,
    expected_joined_gen: number
  ) =>
    request<{ ok: boolean }>(`/api/factions/${factionId}/kick`, {
      method: 'POST',
      headers: removalHeaders(actor, username, faction),
      body: JSON.stringify({ user_id, expected_joined_gen }),
    }),
  updatePermissions: (
    factionId: number,
    userId: number,
    perms: {
      is_vice_leader: boolean;
    },
    actor: ConfirmedActor,
    joinedGen: number
  ) =>
    request<{ ok: boolean }>(`/api/factions/${factionId}/members/${userId}/permissions`, {
      method: 'PATCH',
      headers: { ...confirmedHeaders(actor), 'X-Expected-Joined-Gen': String(joinedGen) },
      body: JSON.stringify(perms),
    }),
  updateFactionSettings: (
    factionId: number,
    settings: {
      allow_auto_paint?: boolean;
      allow_member_declare_war?: boolean;
      allow_member_recolor?: boolean;
      join_policy?: number;
      expected_join_policy?: number;
      color_id?: number;
    },
    actor: ConfirmedActor
  ) =>
    request<{ ok: boolean }>(`/api/factions/${factionId}/settings`, {
      method: 'POST',
      headers: confirmedHeaders(actor),
      body: JSON.stringify(settings),
    }),
  renameFaction: (
    factionId: number,
    name: string,
    actor: ConfirmedActor,
    expectedName: string
  ) =>
    request<{ ok: boolean; name: string; changed: boolean }>(`/api/factions/${factionId}/rename`, {
      method: 'POST',
      headers: confirmedHeaders(actor),
      body: JSON.stringify({ name, expected_name: expectedName }),
    }),
  updateAutoPaint: (
    payload: {
      enabled?: boolean;
      reserve_ap?: number;
      mode?: 'all' | 'targeted';
      target_layers?: number;
      targets?: AutoPaintTargets;
      strategy?: 'default' | 'invade' | 'defend';
      strategy_faction_id?: number;
      expected_faction_id: number;
      base_version?: number;
      field_versions?: Record<string, number>;
    },
    opts: { actor: ConfirmedActor; clientId?: string }
  ) => {
    // 大量の個別マス指定（最大2000件）でリクエスト64KB上限を超えないようタプル形式でシリアライズする
    const wirePayload = payload.targets
      ? {
          ...payload,
          targets: {
            ...payload.targets,
            cells: payload.targets.cells.map((c) =>
              typeof c.color_id === 'number' ? [c.x, c.y, c.color_id] : [c.x, c.y]
            ),
          },
        }
      : payload;
    return request<AutoPaintConfigResponse>('/api/auth/auto_paint', {
      method: 'POST',
      headers: {
        ...confirmedHeaders(opts.actor, true),
        ...(opts.clientId && { 'X-Seiryokuzu-Client-Id': opts.clientId }),
      },
      body: JSON.stringify(wirePayload),
    });
  },

  changeCampaign: (id: number, action: import('./protocol').WarAction, actor: ConfirmedActor) =>
    request<{ ok: boolean; retry_after_ms?: number; demands?: import('./protocol').PeaceDemand[]; user_id?: number; faction_id?: number; season_id?: number; map_generation?: number; war_id?: number }>(`/api/diplomacy/wars/${id}`, {
      method: 'POST', headers: confirmedHeaders(actor),
      body: JSON.stringify(action.action === 'decide' || action.action === 'convene'
        ? { ...action, terms_display_version: CEASEFIRE_TERMS_DISPLAY_VERSION } : action),
    }),
  changeAlliance: (action: import('./protocol').AllianceAction, actor: ActorContext, generation?: string | null) =>
    request<{ ok: boolean }>('/api/diplomacy/alliances', {
      method: 'POST',
      headers: { ...actorHeaders(actor), ...(generation && { 'X-Alliance-Generation': generation }) },
      body: JSON.stringify(action),
    }),
  changeProtectorate: (action: import('./protocol').ProtectorateAction, actor: ActorContext) =>
    request<{ ok: boolean }>('/api/diplomacy/protectorates', {
      method: 'POST',
      headers: actorHeaders(actor),
      body: JSON.stringify(action),
    }),
  checkProtectorateConnectivity: (
    targetFactionId: number,
    cessions?: Array<{
      from_faction_id: number;
      to_faction_id: number;
      spans: Array<[number, number, number]>;
    }>,
    signal?: AbortSignal
  ) =>
    request<{ connected: boolean; reason: string | null; board_version?: string }>(
      '/api/diplomacy/protectorates/connectivity',
      {
        method: 'POST',
        body: JSON.stringify({
          target_faction_id: targetFactionId,
          cessions: cessions ?? [],
        }),
        signal,
      }
    ),
  getDiplomacy: (opts?: { omitCredentials?: boolean }) =>
    request<DiplomacyState>(
      '/api/diplomacy',
      opts?.omitCredentials ? { credentials: 'omit' } : undefined
    ),
  proposeCeasefire: (
    target_faction_id: number,
    actor: ConfirmedActor,
    options?: { terms?: CeasefireTermInput[]; counter_proposal_id?: number; expected_war?: [number | null, string] }
  ) => {
    const isConditional = Boolean(options && (options.terms?.length || options.counter_proposal_id != null));
    // 条件付き提案・逆提案は専用経路を使い、旧サーバーへ無条件送信として化けるのを防ぐ
    return request<{ ok: boolean; id?: number }>(
      isConditional ? '/api/diplomacy/ceasefire/propose-conditional' : '/api/diplomacy/ceasefire/propose',
      {
        method: 'POST',
        headers: confirmedHeaders(actor),
        body: JSON.stringify(
          isConditional
            ? {
                target_faction_id,
                expected_war: options?.expected_war,
                ...(options?.terms?.length ? { terms: options.terms } : {}),
                ...(options?.counter_proposal_id != null
                  ? { counter_proposal_id: options.counter_proposal_id, terms_display_version: CEASEFIRE_TERMS_DISPLAY_VERSION }
                  : {}),
              }
            : { target_faction_id, expected_war: options?.expected_war }
        ),
      }
    );
  },
  getJointCeasefire: async (jointWarId: number, partner: number, offerId?: number) => ({
    ...await request<CeasefireProposalDetail>(
      `/api/diplomacy/ceasefire/joint/${jointWarId}/${offerId == null ? 'scheduled' : 'offer'}/${offerId ?? partner}`
    ),
    jointWarId,
  }),
  getCeasefireProposal: (proposalId: number) =>
    request<CeasefireProposalDetail>(`/api/diplomacy/ceasefire/${proposalId}`),
  getScheduledCeasefire: (targetFactionId: number) =>
    request<CeasefireProposalDetail>(`/api/diplomacy/ceasefire/scheduled/${targetFactionId}`),
  respondCeasefire: (
    proposalId: number,
    accept: boolean,
    actor: ConfirmedActor,
    expected?: { proposalId: number; termsVersion: string }
  ) =>
    request<{ ok: boolean; accepted: boolean; notification_message?: string }>(`/api/diplomacy/ceasefire/${proposalId}/respond`, {
      method: 'POST',
      headers: confirmedHeaders(actor),
      body: JSON.stringify(
        expected
          ? {
              accept,
              expected_proposal_id: expected.proposalId,
              expected_terms_version: expected.termsVersion,
              ...(accept ? { terms_display_version: CEASEFIRE_TERMS_DISPLAY_VERSION } : {}),
            }
          : accept
            ? { accept, terms_display_version: CEASEFIRE_TERMS_DISPLAY_VERSION }
            : { accept }
      ),
    }),
  cancelCeasefire: (proposalId: number, actor: ConfirmedActor) =>
    request<{ ok: boolean }>(`/api/diplomacy/ceasefire/${proposalId}/cancel`, {
      method: 'POST',
      headers: confirmedHeaders(actor),
    }),
  getCessionProposal: (proposalId: number, signal?: AbortSignal) =>
    request<CessionProposalDetail>(`/api/diplomacy/cession/${proposalId}`, { signal }),
  proposeCession: (payload: {
    target_faction_id: number;
    mode: CessionMode;
    spans?: CessionSpan[];
    expected_core_count?: number;
  }, owner: Pick<UserProfile, 'logout_id' | 'faction_id'>) =>
    request<{
      ok: boolean;
      id: number;
      direction?: CessionDirection;
      mode: CessionMode;
      cell_count: number;
      core_count: number;
    }>('/api/diplomacy/cession/propose', {
      method: 'POST',
      headers: cessionHeaders(owner),
      body: JSON.stringify(payload),
    }),
  requestCession: (payload: {
    from_faction_id: number;
    mode: CessionMode;
    spans?: CessionSpan[];
    agreed_debt_floor?: number;
  }, owner: Pick<UserProfile, 'logout_id' | 'faction_id'>) =>
    request<{
      ok: boolean;
      id: number;
      direction?: CessionDirection;
      mode: CessionMode;
      cell_count: number;
      core_count: number;
    }>('/api/diplomacy/cession/request', {
      method: 'POST',
      headers: cessionHeaders(owner),
      body: JSON.stringify(payload),
    }),
  respondCession: (
    proposalId: number,
    payload:
      | { accept: true; confirmation_token: string; accepted_debt_floor?: number }
      | { accept: false; expire_if_empty?: boolean },
    owner: Pick<UserProfile, 'logout_id' | 'faction_id'>
  ) =>
    request<{
      ok: boolean;
      accepted: boolean;
      expired?: boolean;
      is_annexation?: boolean;
      ceded_cells?: number;
      ceded_cores?: number;
      transferred_members?: number;
    }>(`/api/diplomacy/cession/${proposalId}/respond`, {
      method: 'POST',
      headers: cessionHeaders(owner),
      body: JSON.stringify(payload),
    }),
  cancelCession: (proposalId: number, owner: Pick<UserProfile, 'logout_id' | 'faction_id'>) =>
    request<{ ok: boolean }>(`/api/diplomacy/cession/${proposalId}/cancel`, {
      method: 'POST',
      headers: cessionHeaders(owner),
    }),
  setAutoApCharge: (
    factionId: number,
    actor: ConfirmedActor,
    settings: {
      enabled: boolean;
      reserve: number;
      generation: string;
      expected_version: string;
      expected_enabled: boolean;
      expected_reserve: number;
    }
  ) => request<{ ok: boolean }>(`/api/factions/${factionId}/auto-ap-charge`, {
    method: 'POST',
    headers: confirmedHeaders(actor),
    body: JSON.stringify(settings),
  }),
  distributeFactionAp: (
    factionId: number,
    actor: ConfirmedActor,
    opts: {
      idempotencyKey: string;
      expectedCost?: number;
      expectedRefillMin?: number;
      expectedRefillMax?: number;
      expectedDistributionTicks?: number;
      expectedMemberCount?: number;
      expectedCooldownTicks?: number;
      checkOnly?: boolean;
    }
  ) =>
    request<{
      ok: boolean;
      distributed: boolean;
      reason?: 'no_members' | 'per_member_zero' | 'all_members_full';
      spent_points: number;
      remaining_points: number;
      drawn_total_ap: number;
      member_count: number;
      per_member_ap: number;
      actual_total_ap: number;
      effective_max_ap: number;
      cooldown_ticks: number;
      min_total_ap: number;
      max_total_ap: number;
      distribution_ticks: number;
    }>(`/api/factions/${factionId}/distribute-ap`, {
      method: 'POST',
      headers: {
        ...confirmedHeaders(actor),
        'x-idempotency-key': opts.idempotencyKey,
        ...(opts.checkOnly ? { 'x-point-op-check-only': '1' } : {}),
      },
      body: JSON.stringify({
        ...(opts.expectedCost !== undefined ? { expected_cost: opts.expectedCost } : {}),
        ...(opts.expectedRefillMin !== undefined ? { expected_refill_min: opts.expectedRefillMin } : {}),
        ...(opts.expectedRefillMax !== undefined ? { expected_refill_max: opts.expectedRefillMax } : {}),
        ...(opts.expectedDistributionTicks !== undefined
          ? { expected_distribution_ticks: opts.expectedDistributionTicks }
          : {}),
        ...(opts.expectedCooldownTicks !== undefined ? { expected_cooldown_ticks: opts.expectedCooldownTicks } : {}),
        ...(opts.expectedMemberCount !== undefined
          ? { expected_member_count: opts.expectedMemberCount }
          : {}),
      }),
    }).then(result => {
      const invalid = () => new ApiError(200, 'APチャージ結果を確認できませんでした');
      if (result?.ok !== true || typeof result.distributed !== 'boolean') throw invalid();
      const { spent_points: spent, remaining_points: balance, drawn_total_ap: drawn,
        member_count: count, per_member_ap: each, actual_total_ap: total,
        effective_max_ap: cap, cooldown_ticks: cooldown, min_total_ap: min,
        max_total_ap: max, distribution_ticks: ticks } = result;
      if (![spent, drawn, count, each, total, cap, cooldown, min, max, ticks]
            .every(n => Number.isSafeInteger(n) && n >= 0) ||
          !Number.isInteger(balance) || balance < 0 || balance > 2 ** 63 ||
          min > max || !ticks || (count ? drawn < min || drawn > max : drawn !== 0) ||
          each !== (count ? Math.floor(drawn / count) : 0) || total > count * Math.min(each, cap) ||
          (opts.expectedMemberCount !== undefined && count !== opts.expectedMemberCount) ||
          (opts.expectedDistributionTicks !== undefined && ticks !== opts.expectedDistributionTicks) ||
          (opts.expectedRefillMin !== undefined && min !== opts.expectedRefillMin * ticks) ||
          (opts.expectedRefillMax !== undefined && max !== opts.expectedRefillMax * ticks) ||
          (result.distributed
            ? !total || (opts.expectedCooldownTicks !== undefined && cooldown !== opts.expectedCooldownTicks) || result.reason !== undefined || (opts.expectedCost !== undefined && spent !== opts.expectedCost)
            : total !== 0 || spent !== 0 || cooldown !== 0 ||
              result.reason !== (!count ? 'no_members' : !each ? 'per_member_zero' : 'all_members_full'))) {
        throw invalid();
      }
      return result;
    }),
  previewAbandonTerritory: (
    factionId: number,
    spans: Array<[number, number, number]>,
    actor?: ConfirmedActor
  ) =>
    request<import('./protocol').AbandonPreviewSummary>(`/api/factions/${factionId}/abandon/preview`, {
      method: 'POST',
      headers: actor ? confirmedHeaders(actor) : undefined,
      body: JSON.stringify({ spans }),
    }),
  confirmAbandonTerritory: (
    factionId: number,
    spans: Array<[number, number, number]>,
    previewToken: string,
    actor?: ConfirmedActor
  ) =>
    request<import('./protocol').AbandonConfirmResponse>(`/api/factions/${factionId}/abandon`, {
      method: 'POST',
      headers: actor ? confirmedHeaders(actor) : undefined,
      body: JSON.stringify({ spans, preview_token: previewToken }),
    }),
  sendFactionPoints: (
    targetFactionId: number,
    amount: number,
    actor: ConfirmedActor,
    opts?: { idempotencyKey?: string; checkOnly?: boolean }
  ) =>
    request<{ ok: boolean; amount: number; remaining_points: number }>('/api/diplomacy/points/send', {
      method: 'POST',
      headers: {
        ...confirmedHeaders(actor),
        ...(opts?.idempotencyKey ? { 'x-idempotency-key': opts.idempotencyKey } : {}),
        ...(opts?.checkOnly ? { 'x-point-op-check-only': '1' } : {}),
      },
      body: JSON.stringify({ target_faction_id: targetFactionId, amount }),
    }).then((result) => {
      // 残高は成功確認にのみ使用する。i64::MAX は JSON 変換後に 2^63 に丸められる。
      const balance = result?.remaining_points;
      if (result?.ok !== true || result.amount !== amount ||
          !Number.isInteger(balance) || balance < 0 || balance > 2 ** 63) {
        throw new ApiError(200, 'ポイント操作の結果を確認できませんでした');
      }
      return result;
    }),
  requestFactionPoints: (
    targetFactionId: number,
    amount: number,
    actor: ConfirmedActor,
    opts?: { idempotencyKey?: string; checkOnly?: boolean }
  ) =>
    request<{ ok: boolean; id: number }>('/api/diplomacy/points/request', {
      method: 'POST',
      headers: {
        ...confirmedHeaders(actor),
        ...(opts?.idempotencyKey ? { 'x-idempotency-key': opts.idempotencyKey } : {}),
        ...(opts?.checkOnly ? { 'x-point-op-check-only': '1' } : {}),
      },
      body: JSON.stringify({ target_faction_id: targetFactionId, amount }),
    }).then((result) => {
      if (result?.ok !== true || !Number.isSafeInteger(result.id) || result.id <= 0) {
        throw new ApiError(200, 'ポイント操作の結果を確認できませんでした');
      }
      return result;
    }),
  respondPointProposal: (proposalId: number, accept: boolean, actor: ConfirmedActor) =>
    request<{ ok: boolean; accepted: boolean; amount?: number }>(
      `/api/diplomacy/points/proposals/${proposalId}/respond`,
      {
        method: 'POST',
        headers: confirmedHeaders(actor),
        body: JSON.stringify({ accept }),
      }
    ).then(result => {
      if (result?.ok !== true || result.accepted !== accept ||
          (accept && (!Number.isSafeInteger(result.amount) || result.amount! <= 0))) {
        throw new ApiError(200, '支払要求の応答を確認できませんでした');
      }
      return result;
    }),
  cancelPointProposal: (proposalId: number, actor: ConfirmedActor) =>
    request<{ ok: boolean }>(`/api/diplomacy/points/proposals/${proposalId}/cancel`, {
      method: 'POST',
      headers: confirmedHeaders(actor),
    }).then(result => {
      if (result?.ok !== true) throw new ApiError(200, '取下げの応答を確認できませんでした');
      return result;
    }),

  // 管理者ページ用 API
  adminLogin: (id: string, password: string) =>
    request<{ ok: boolean; admin_id: string }>('/api/admin/login', {
      method: 'POST',
      body: JSON.stringify({ id, password }),
    }),
  adminLogout: (logoutId: string) => request<{ ok: boolean }>('/api/admin/logout', {
    method: 'POST', headers: { 'X-Logout-Id': logoutId },
  }),
  adminMe: () => request<AdminStatus>('/api/admin/me'),
  adminAccessStats: () => request<{ start_unix: number; peaks: (number | null)[] }>('/api/admin/access-stats'),
  adminRegenerateMap: (payload: {
    entity_generation: string;
    width: number;
    height: number;
    land_ratio_pct: number;
    continent_ratio_pct: number;
    max_island_count?: number | null;
    max_lake_count?: number | null;
    max_lake_area_pct?: number;
    seed?: number | null;
    require_empty_users?: boolean;
  }) =>
    request<{
      ok: boolean;
      board_width: number;
      board_height: number;
      map_params: MapGenParams;
    }>(
      '/api/admin/map/regenerate',
      {
        method: 'POST',
        body: JSON.stringify(payload),
        timeoutMs: 60_000,
      }
    ),
  adminSetPhase: (phase: 'preparation' | 'active' | 'frozen' | 'auto', entityGeneration: string) =>
    request<{
      ok: boolean;
      phase: SeasonPhase;
      phase_override?: SeasonPhase | null;
      prep_auto_start_at?: number | null;
    }>('/api/admin/phase', {
      method: 'POST',
      body: JSON.stringify({ phase, entity_generation: entityGeneration }),
    }),
  adminTriggerTick: (
    idempotencyKey?: string,
    guard?: {
      expected_season_id: number;
      entity_generation: string;
      expected_tick_number?: number;
      expected_max_ticks?: number;
      lookup_only?: boolean;
    }
  ) =>
    request<{
      tick_number: number;
      replayed?: boolean;
      promoted_cores: number;
      expired_old_cores: number;
      changed_cell_count: number;
      newly_extinct_factions: number[];
    }>('/api/admin/tick', {
      method: 'POST',
      headers: idempotencyKey ? { 'X-Idempotency-Key': idempotencyKey } : undefined,
      body: guard ? JSON.stringify(guard) : undefined,
    }),

  adminUpdateApConfig: (payload: AdminConfigUpdate<ApConfig>) =>
    request<{
      ok: boolean;
      ap_config: ApConfig;
      effective_max_ap?: number;
      endgame_boost_active?: boolean;
    }>('/api/admin/ap_config', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),

  adminUpdateCostConfig: (payload: AdminConfigUpdate<CostConfig>) =>
    request<{ ok: boolean; cost_config: CostConfig }>('/api/admin/cost_config', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),

  adminUpdateRulesConfig: (
    payload:
      | GameRulesConfig
      | { changes: Partial<GameRulesConfig>; base: Partial<GameRulesConfig> },
    confirmedIds: number[] = [],
    explicitMaxTicks = false,
    options?: {
      preserveTimelapseRetention?: boolean;
      expectedTimelapseRetention?: number;
      resetMaxTicksAuto?: boolean;
    }
  ) =>
    request<{ ok: boolean; game_rules: GameRulesConfig }>('/api/admin/rules_config', {
      method: 'POST',
      headers: {
        ...(confirmedIds.length ? { 'X-Confirmed-Timelapse-Ids': confirmedIds.join(',') } : {}),
        ...(explicitMaxTicks ? { 'X-Explicit-Max-Ticks': '1' } : {}),
        ...(options?.resetMaxTicksAuto ? { 'X-Reset-Max-Ticks-Auto': '1' } : {}),
        ...(options?.preserveTimelapseRetention
          ? { 'X-Preserve-Timelapse-Retention': '1' }
          : options?.expectedTimelapseRetention !== undefined
            ? { 'X-Expected-Timelapse-Retention': String(options.expectedTimelapseRetention) }
            : {}),
      },
      body: JSON.stringify(payload),
    }),

  adminUpdateAllConfig: (
    payload: {
      ap_config: ApConfig;
      cost_config: CostConfig;
      game_rules: GameRulesConfig;
      ap_config_patch?: { changes: Partial<ApConfig>; base: Partial<ApConfig> };
      cost_config_patch?: { changes: Partial<CostConfig>; base: Partial<CostConfig> };
      game_rules_patch?: { changes: Partial<GameRulesConfig>; base: Partial<GameRulesConfig> };
      point_unit?: string;
      expected_point_unit?: string;
    },
    confirmedIds: number[] = [],
    explicitMaxTicks = false,
    options?: {
      preserveTimelapseRetention?: boolean;
      expectedTimelapseRetention?: number;
      resetMaxTicksAuto?: boolean;
    }
  ) =>
    request<{
      ok: boolean;
      ap_config: ApConfig;
      effective_max_ap?: number;
      endgame_boost_active?: boolean;
      cost_config: CostConfig;
      game_rules: GameRulesConfig;
      point_unit?: string;
    }>('/api/admin/all_config', {
      method: 'POST',
      headers: {
        ...(confirmedIds.length ? { 'X-Confirmed-Timelapse-Ids': confirmedIds.join(',') } : {}),
        ...(explicitMaxTicks ? { 'X-Explicit-Max-Ticks': '1' } : {}),
        ...(options?.resetMaxTicksAuto ? { 'X-Reset-Max-Ticks-Auto': '1' } : {}),
        ...(options?.preserveTimelapseRetention
          ? { 'X-Preserve-Timelapse-Retention': '1' }
          : options?.expectedTimelapseRetention !== undefined
            ? { 'X-Expected-Timelapse-Retention': String(options.expectedTimelapseRetention) }
            : {}),
      },
      body: JSON.stringify(payload),
    }),

  adminUpdateGameTitle: (game_title: string, expected_game_title?: string) =>
    request<{ ok: boolean; game_title: string }>('/api/admin/game_title', {
      method: 'POST',
      body: JSON.stringify({ game_title, expected_game_title }),
    }),

  adminUpdatePointUnit: (point_unit: string, expected_point_unit?: string) =>
    request<{ ok: boolean; point_unit: string }>('/api/admin/point_unit', {
      method: 'POST',
      body: JSON.stringify({ point_unit, expected_point_unit }),
    }),

  adminRenameFaction: (
    factionId: number,
    name: string,
    guard: { expected_season_id: number; entity_generation: string; expected_name: string }
  ) =>
    request<{ ok: boolean; name: string }>(`/api/admin/factions/${factionId}/rename`, {
      method: 'POST',
      body: JSON.stringify({ name, ...guard }),
    }),

  adminDeleteFaction: (
    factionId: number,
    guard: { entity_generation: string; expected_name: string }
  ) =>
    request<{ ok: boolean; cleared_cells: number }>(`/api/admin/factions/${factionId}`, {
      method: 'DELETE',
      body: JSON.stringify(guard),
    }),

  adminDeleteUser: (
    userId: number,
    guard: {
      entity_generation: string;
      expected_username: string;
      expected_faction_id: number;
      expected_outcome: 'user_only' | 'transfer_leader' | 'dissolve_faction';
    }
  ) =>
    request<{
      ok: boolean;
      new_leader_user_id?: number;
      new_leader_username?: string;
      dissolved_faction_id?: number;
      dissolved_faction_name?: string;
      cleared_cells?: number;
    }>(`/api/admin/users/${userId}`, {
      method: 'DELETE',
      body: JSON.stringify(guard),
    }),

  adminMergeUser: (
    targetUserId: number,
    sourceUserId: number,
    guard: {
      entity_generation: string;
      expected_target_username: string;
      expected_source_username: string;
    }
  ) =>
    request<AdminMergeUserResult>('/api/admin/users/merge', {
      method: 'POST',
      body: JSON.stringify({
        target_user_id: targetUserId,
        source_user_id: sourceUserId,
        ...guard,
      }),
    }),

  // 管理者デバッグ用 API
  adminDebugListAccounts: () =>
    request<{
      admin_id?: string;
      logout_id?: string;
      season_id?: number;
      entity_generation?: string;
      accounts: AdminDebugAccount[];
      factions?: FactionSummary[];
    }>('/api/admin/debug/accounts'),
  adminReverseDns: (ip: string) =>
    request<AdminReverseDnsResult>(`/api/admin/dns/reverse?ip=${encodeURIComponent(ip)}`),
  adminDebugSeedFactions: (payload: {
    entity_generation: string;
    expected_max_ap: number;
    faction_count: number;
    members_per_faction: number;
    initial_ap: number;
    place_initial_core: boolean;
    operation_id?: string;
    lookup_only?: boolean;
  }) =>
    request<AdminSeedFactionsResult>('/api/admin/debug/seed_factions', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  adminDebugImpersonate: (user_id: number, entity_generation: string) =>
    request<{ ok: boolean; user: UserProfile }>('/api/admin/debug/impersonate', {
      method: 'POST',
      body: JSON.stringify({ user_id, entity_generation }),
    }),
  adminDebugGrantAp: (payload: {
    entity_generation: string;
    expected_user_count?: number;
    expected_max_ap?: number;
    user_id?: number | null;
    amount: number;
    mode?: 'set' | 'add';
    operation_id?: string;
  }) =>
    request<{ ok: boolean; updated_count: number; ap?: number; delta?: number; applied_delta?: number; replayed?: boolean }>(
      '/api/admin/debug/grant_ap',
      {
        method: 'POST',
        body: JSON.stringify(payload),
      }
    ),
  adminGetLogs: (
    category: PlayerLogCategory = 'all',
    limit = 100,
    opts?: {
      before_id?: number | null;
      after_id?: number | null;
      faction_id?: number | null;
      visibility?: AdminLogVisibility;
      season_id?: number | null;
      q?: string;
    }
  ) => {
    const params = new URLSearchParams();
    params.set('category', category);
    params.set('limit', String(limit));
    if (opts?.before_id && opts.before_id > 0) {
      params.set('before_id', String(opts.before_id));
    }
    if (opts?.after_id && opts.after_id > 0) {
      params.set('after_id', String(opts.after_id));
    }
    if (opts?.faction_id && opts.faction_id > 0) {
      params.set('faction_id', String(opts.faction_id));
    }
    if (opts?.visibility && opts.visibility !== 'all') {
      params.set('visibility', opts.visibility);
    }
    if (opts?.season_id !== undefined && opts.season_id !== null) {
      params.set('season_id', String(opts.season_id));
    }
    const q = opts?.q?.trim();
    if (q) {
      params.set('q', q);
    }
    return request<{
      logs: AdminLogEntry[];
      has_more: boolean;
      next_before_id: number | null;
      season_id: number;
      available_seasons: number[];
      season_numbers: Record<number, number>;
    }>(`/api/admin/logs?${params.toString()}`);
  },

  getPushVapidPublicKey: () =>
    request<{ enabled: boolean; public_key: string | null }>('/api/push/vapid-public-key'),
  checkPushSubscription: (
    sub: { endpoint: string; p256dh: string; auth: string },
    applicationServerKey: string, logoutId: string, signal: AbortSignal
  ) => request<{ active: boolean }>('/api/push/status', {
    method: 'POST',
    headers: { 'X-Logout-Id': logoutId },
    body: JSON.stringify({ ...sub, application_server_key: applicationServerKey }),
    signal,
  }),
  subscribePush: (sub: { endpoint: string; p256dh: string; auth: string }, logoutId: string) =>
    request<{ ok: boolean }>('/api/push/subscribe', {
      method: 'POST',
      headers: { 'X-Logout-Id': logoutId },
      body: JSON.stringify(sub),
    }),
  unsubscribePush: (endpoint: string, logoutId: string) =>
    request<{ ok: boolean }>('/api/push/unsubscribe', {
      method: 'POST',
      headers: { 'X-Logout-Id': logoutId },
      body: JSON.stringify({ endpoint }),
    }),

  listNotifications: (logoutId: string, limit = MAX_NOTIF_PER_CATEGORY) => {
    const safeLimit = Math.max(1, Math.min(MAX_NOTIF_PER_CATEGORY, Math.floor(limit)));
    return request<NotificationsListResponse>(`/api/notifications?limit=${safeLimit}`, {
      headers: { 'X-Logout-Id': logoutId },
    });
  },
  markNotificationsRead: (logoutId: string, payload: { all: boolean; ids?: number[] }) =>
    request<{ ok: boolean; updated: number; up_to_id?: number }>('/api/notifications/read', {
      method: 'POST',
      headers: { 'X-Logout-Id': logoutId },
      body: JSON.stringify(payload),
    }),
  clearNotifications: (logoutId: string) =>
    request<{ ok: boolean; deleted: number; up_to_id?: number }>('/api/notifications/clear', {
      method: 'POST',
      headers: { 'X-Logout-Id': logoutId },
    }),
};
