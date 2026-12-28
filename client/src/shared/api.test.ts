import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError, api, isResolvedJoinRequestError, setActiveAdminSessionId } from './api';

describe('api client', () => {
  it('空の勢力一覧にも盤面世代を引き継ぐ', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => Response.json([], { headers: { 'x-board-generation': '9:4' } })));
    const rows = await api.listFactions();
    expect(rows).toHaveLength(0);
    expect(rows.boardGeneration).toBe('9:4');
  });

  it('管理者ログアウトは画面で確認したセッションを指定する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => Response.json({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);
    await api.adminLogout('original');
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe('/api/admin/logout');
    expect(new Headers(init?.headers).get('X-Logout-Id')).toBe('original');
  });

  it('ログアウトと配信先を同じ照合付きリクエストで送る', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => Response.json({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);
    await api.logout('original', ['endpoint']);
    expect(fetchMock).toHaveBeenCalledOnce();
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe('/api/auth/logout');
    expect(init?.method).toBe('POST');
    expect(new Headers(init?.headers).get('X-Logout-Id')).toBe('original');
    expect(JSON.parse(String(init?.body))).toEqual({ push_endpoints: ['endpoint'] });
  });

  it('getPlayerLogs はゲスト指定時に認証情報を付けず、通常時は same-origin で取得する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) =>
      Response.json({ logs: [], has_more: false, next_before_id: null, viewer_user_id: null, viewer_faction_id: 0 })
    );
    vi.stubGlobal('fetch', fetchMock);
    await api.getPlayerLogs('all', 50, { omitCredentials: true });
    await api.getPlayerLogs('all', 50);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[0][1]?.credentials).toBe('omit');
    expect(fetchMock.mock.calls[1][1]?.credentials).toBe('same-origin');
  });

  it('勢力・外交操作は画面の本人・セッション・所属をまとめて照合する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => Response.json({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);
    const visitor = { id: 8, faction_id: 0, logout_id: 'displayed' };
    const actor = { ...visitor, faction_id: 3 };
    await api.joinFaction(3, visitor);
    await api.requestJoinFaction(3, visitor);
    await api.acceptJoinRequest(3, 6, actor);
    await api.rejectJoinRequest(3, 6, actor);
    await api.transferLeader(3, 4, actor, 7);
    await api.dissolveFaction(3, actor);
    await api.updatePermissions(3, 4, { is_vice_leader: true }, actor, 7);
    await api.updateFactionSettings(3, { join_policy: 1, expected_join_policy: 0 }, actor);
    expect(JSON.parse(String(fetchMock.mock.calls[7][1]?.body))).toEqual({ join_policy: 1, expected_join_policy: 0 });
    await api.renameFaction(3, '新勢力名', actor, '旧勢力名');
    await api.respondCeasefire(7, true, actor);
    await api.cancelCeasefire(7, actor);
    await api.updateAutoPaint({ expected_faction_id: 3, enabled: false }, { actor, clientId: 'client' });
    expect(fetchMock).toHaveBeenCalledTimes(12);
    for (const [i, [, init]] of fetchMock.mock.calls.entries()) {
      const h = new Headers(init?.headers);
      expect(h.get('X-Expected-User-Id')).toBe(String(actor.id));
      expect(h.get('X-Logout-Id')).toBe(actor.logout_id);
      expect(h.get('X-Expected-Faction-Id')).toBe(i < 2 ? '0' : '3');
    }
    expect(new Headers(fetchMock.mock.calls[11][1]?.headers).get('X-Seiryokuzu-Client-Id')).toBe('client');
    expect(() => api.dissolveFaction(3, { ...actor, logout_id: undefined })).toThrow(ApiError);
    expect(fetchMock).toHaveBeenCalledTimes(12);
  });

  it('講和会議の採用・同意・正式提案で同盟条件の表示対応版を送信する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => Response.json({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);
    const actor = { id: 8, faction_id: 3, logout_id: 'displayed' };
    for (const decision of ['adopt', 'agree'] as const) {
      await api.changeCampaign(5, { action: 'decide', demand_id: 1, decision }, actor);
    }
    await api.changeCampaign(5, { action: 'convene', recipient: 4, demands: [1] }, actor);
    expect(fetchMock.mock.calls.map(([, init]) => JSON.parse(String(init?.body)).terms_display_version))
      .toEqual([3, 3, 3]);
  });

  it('条件付き停戦提案・逆提案は専用経路を使い、無条件提案と分離する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => Response.json({ ok: true, id: 10 }));
    vi.stubGlobal('fetch', fetchMock);
    const actor = { id: 8, faction_id: 3, logout_id: 'displayed' };

    await api.proposeCeasefire(4, actor);
    await api.proposeCeasefire(4, actor, {
      terms: [{ kind: 'protectorate', suzerain_faction_id: 3, protectorate_faction_id: 4 }],
    });
    await api.proposeCeasefire(4, actor, { counter_proposal_id: 77 });
    await api.respondCeasefire(10, true, actor, { proposalId: 10, termsVersion: 'v1:0123456789abcdef' });
    await api.respondCeasefire(10, false, actor, { proposalId: 10, termsVersion: 'v1:0123456789abcdef' });

    expect(fetchMock.mock.calls[0][0]).toBe('/api/diplomacy/ceasefire/propose');
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({ target_faction_id: 4 });
    expect(fetchMock.mock.calls[1][0]).toBe('/api/diplomacy/ceasefire/propose-conditional');
    expect(fetchMock.mock.calls[2][0]).toBe('/api/diplomacy/ceasefire/propose-conditional');
    expect(JSON.parse(String(fetchMock.mock.calls[2][1]?.body))).toMatchObject({ counter_proposal_id: 77, terms_display_version: 3 });
    expect(fetchMock.mock.calls[3][0]).toBe('/api/diplomacy/ceasefire/10/respond');
    expect(JSON.parse(String(fetchMock.mock.calls[3][1]?.body))).toEqual({
      accept: true,
      expected_proposal_id: 10,
      expected_terms_version: 'v1:0123456789abcdef',
      terms_display_version: 3,
    });
    expect(JSON.parse(String(fetchMock.mock.calls[4][1]?.body))).toEqual({
      accept: false,
      expected_proposal_id: 10,
      expected_terms_version: 'v1:0123456789abcdef',
    });
  });

  it('申請の失効だけを解消扱いにし、満員の409は保留する', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(
      JSON.stringify({ error: '失効', code: 'join_request_invalidated' }), { status: 409 }
    )));
    expect(await api.acceptJoinRequest(1, 2, { id: 8, faction_id: 1, logout_id: 'displayed' }).catch(isResolvedJoinRequestError)).toBe(true);
    expect(isResolvedJoinRequestError(new ApiError(409, '満員'))).toBe(false);
    expect(isResolvedJoinRequestError(new ApiError(404, '削除済み'))).toBe(true);
  });

  it('通知の取得・既読・削除は画面のセッション識別子を送る', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => Response.json({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);
    await api.listNotifications('displayed');
    await api.markNotificationsRead('displayed', { all: true });
    await api.clearNotifications('displayed');
    expect(fetchMock).toHaveBeenCalledTimes(3);
    for (const [, init] of fetchMock.mock.calls) {
      expect(new Headers(init?.headers).get('X-Logout-Id')).toBe('displayed');
    }
  });

  it('勢力設定の更新は指定された変更項目だけを送信する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => Response.json({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);
    await api.updateFactionSettings(3, { color_id: 9 }, { id: 8, faction_id: 3, logout_id: 'displayed' });
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({ color_id: 9 });
  });

  it('独立リクエストは確認済みの消費APと確認トークンを送信する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => Response.json({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);
    await expect(api.secedeFromFaction(2, '新勢力', 8, 345, 'confirm-tok')).rejects.toMatchObject({ status: 0 });
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({
      name: '新勢力',
      color_id: 8,
      expected_ap_cost: 345,
      confirmation_token: 'confirm-tok',
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it('正常 JSON レスポンスを返し、招待コード指定時のみ invite_code を送信する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => {
      return new Response(JSON.stringify({ ok: true, user: { id: 1, username: 'alice' } }), {
        status: 201,
        headers: { 'content-type': 'application/json; charset=utf-8' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const resWithInvite = await api.register('alice', 'password123', 'INV-01');
    expect(resWithInvite.ok).toBe(true);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url1, init1] = fetchMock.mock.calls[0];
    expect(url1).toBe('/api/auth/register');
    expect(init1?.credentials).toBe('same-origin');
    expect(new Headers(init1?.headers).get('Content-Type')).toBe('application/json');
    expect(JSON.parse(String(init1?.body))).toEqual({
      username: 'alice',
      password: 'password123',
      invite_code: 'INV-01',
    });

    await api.register('bob', 'password123');
    const [, init2] = fetchMock.mock.calls[1];
    expect(JSON.parse(String(init2?.body))).toEqual({
      username: 'bob',
      password: 'password123',
    });

    await api.register('carol', 'password123', undefined, 'cf-tok-123');
    const [, init3] = fetchMock.mock.calls[2];
    expect(JSON.parse(String(init3?.body))).toEqual({
      username: 'carol',
      password: 'password123',
      turnstile_token: 'cf-tok-123',
    });
  });

  it('HTTP エラー時の JSON error / HTML フォールバックを ApiError として送出する', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ error: '招待コードが正しくありません' }), {
          status: 403,
          headers: { 'content-type': 'application/json' },
        })
      )
      .mockResolvedValueOnce(
        new Response('<html><body>Bad Gateway</body></html>', {
          status: 502,
          headers: { 'content-type': 'text/html' },
        })
      )
      .mockResolvedValueOnce(
        new Response('<html>not json</html>', {
          status: 200,
          headers: { 'content-type': 'text/html' },
        })
      );
    vi.stubGlobal('fetch', fetchMock);

    await expect(api.login('alice', 'bad')).rejects.toMatchObject({
      name: 'ApiError',
      status: 403,
      message: '招待コードが正しくありません',
    });

    await expect(api.getSeasonStatus()).rejects.toMatchObject({
      name: 'ApiError',
      status: 502,
      message: 'HTTP 502',
    });

    await expect(api.getMe()).rejects.toBeInstanceOf(ApiError);
  });

  it('204 No Content を許容し、getPlayerLogs のクエリパラメータとタイムアウトを処理する', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(new Response(null, { status: 204 }))
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ logs: [], has_more: false, next_before_id: null }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        })
      )
      .mockImplementationOnce((_url: string, init?: RequestInit) => {
        return new Promise((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            reject(new DOMException('Aborted', 'AbortError'));
          });
        });
      });
    vi.stubGlobal('fetch', fetchMock);

    await expect(api.logout('original', [])).resolves.toEqual({});
    expect(new Headers(fetchMock.mock.calls[0][1]?.headers).get('X-Logout-Id')).toBe('original');

    await api.getPlayerLogs('war' as never, 50, {
      before_id: 120,
      scope: 'faction',
      faction_id: 7,
      q: '占領',
    });
    const logUrl = String(fetchMock.mock.calls[1][0]);
    expect(logUrl).toContain('/api/logs?');
    expect(logUrl).toContain('category=war');
    expect(logUrl).toContain('limit=50');
    expect(logUrl).toContain('before_id=120');
    expect(logUrl).toContain('scope=faction');
    expect(logUrl).toContain('faction_id=7');

    vi.useFakeTimers();
    const timeoutPromise = api.getOnlineUsers({ timeoutMs: 50 });
    const assertion = expect(timeoutPromise).rejects.toMatchObject({
      name: 'ApiError',
      status: 0,
      message: '通信がタイムアウトしました',
    });
    await vi.advanceTimersByTimeAsync(60);
    await assertion;
  });

  it('updateAutoPaint は個別マスをタプル配列形式でシリアライズし2000件でも64KB未満に収める', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => {
      return new Response(
        JSON.stringify({
          ok: true,
          auto_paint_enabled: true,
          auto_paint_reserve_ap: 0,
          auto_paint_mode: 'targeted',
          auto_paint_target_layers: 1,
          auto_paint_targets: { rects: [], cells: [] },
          auto_paint_strategy: 'default',
          auto_paint_strategy_faction_id: 0,
        }),
        {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }
      );
    });
    vi.stubGlobal('fetch', fetchMock);

    const cells = Array.from({ length: 2000 }, (_, i) => ({
      x: 500 + (i % 500),
      y: 500 + Math.floor(i / 500),
      ...(i % 2 === 0 ? { color_id: 12 } : {}),
    }));

    await api.updateAutoPaint({
      enabled: true,
      reserve_ap: 100,
      mode: 'targeted',
      target_layers: 1,
      targets: { rects: [], cells, alliance_support: false },
      expected_faction_id: 7,
    }, { actor: { id: 8, faction_id: 7, logout_id: 'displayed' } });

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const bodyStr = String(fetchMock.mock.calls[0]?.[1]?.body ?? '');
    expect(new TextEncoder().encode(bodyStr).byteLength).toBeLessThan(64 * 1024);
    const parsed = JSON.parse(bodyStr);
    expect(parsed.expected_faction_id).toBe(7);
    expect(parsed.targets.alliance_support).toBe(false);
    expect(parsed.targets.cells[0]).toEqual([500, 500, 12]);
    expect(parsed.targets.cells[1]).toEqual([501, 500]);
    expect(parsed.targets.cells).toHaveLength(2000);
  });

  it('adminUpdateRulesConfig が保持上限保護・期待値ヘッダをセクション種別に応じて送信する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => {
      return new Response(JSON.stringify({ ok: true, game_rules: {} }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const dummyRules = { timelapse_retention: 3 } as Parameters<typeof api.adminUpdateRulesConfig>[0];
    await api.adminUpdateRulesConfig(dummyRules, [], false, { preserveTimelapseRetention: true });
    await api.adminUpdateRulesConfig(dummyRules, [], false, { expectedTimelapseRetention: 3 });

    const headers1 = new Headers(fetchMock.mock.calls[0]?.[1]?.headers);
    expect(headers1.get('X-Preserve-Timelapse-Retention')).toBe('1');
    expect(headers1.get('X-Expected-Timelapse-Retention')).toBeNull();

    const headers2 = new Headers(fetchMock.mock.calls[1]?.[1]?.headers);
    expect(headers2.get('X-Preserve-Timelapse-Retention')).toBeNull();
    expect(headers2.get('X-Expected-Timelapse-Retention')).toBe('3');
  });

  it('adminCreateDbBackup の部分成功レスポンスと adminRotateDbBackups の整理専用エンドポイントを扱える', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            ok: true,
            partial: true,
            backup: {
              filename: 'seiryokuzu_backup_aabbccddeeff_20261216_030000_000.db',
              size_bytes: 2048,
              modified_unix: 1797390000,
            },
            warning: '古い世代の削除に失敗しました',
          }),
          { status: 200, headers: { 'content-type': 'application/json' } }
        )
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ ok: true, deleted: 2 }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        })
      );
    vi.stubGlobal('fetch', fetchMock);

    const created = await api.adminCreateDbBackup();
    expect(created.ok).toBe(true);
    expect(created.partial).toBe(true);
    expect(created.warning).toBe('古い世代の削除に失敗しました');
    expect(fetchMock.mock.calls[0]?.[0]).toBe('/api/admin/db/backup');

    const rotated = await api.adminRotateDbBackups();
    expect(rotated).toEqual({ ok: true, deleted: 2 });
    expect(fetchMock.mock.calls[1]?.[0]).toBe('/api/admin/db/backup/rotate');
    expect(fetchMock.mock.calls[1]?.[1]?.method).toBe('POST');
  });

  it('勢力設立・脱退・同盟脱退でセッションと期待所属ヘッダを送信し、欠落時は拒否する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) =>
      new Response(JSON.stringify({ ok: true, id: 1, name: 'A', color_id: 1, x: 1, y: 1 }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })
    );
    vi.stubGlobal('fetch', fetchMock);

    await api.createFaction('A', 1, 2, 3, { logout_id: 'lid-a', faction_id: 0 }, 15);
    await api.leaveFaction(5, { id: 2, logout_id: 'lid-b', faction_id: 5 }, '本人', '勢力', 7);
    await api.changeAlliance({ action: 'leave', alliance_id: 9 }, { logout_id: 'lid-c', faction_id: 5 });

    const hCreate = new Headers(fetchMock.mock.calls[0]?.[1]?.headers);
    expect(hCreate.get('X-Logout-Id')).toBe('lid-a');
    expect(hCreate.get('X-Expected-Faction-Id')).toBe('0');
    expect(JSON.parse(String(fetchMock.mock.calls[0]?.[1]?.body ?? '{}')).expected_ap_cost).toBe(15);

    const hLeave = new Headers(fetchMock.mock.calls[1]?.[1]?.headers);
    expect(hLeave.get('X-Expected-Joined-Gen')).toBe('7');
    expect(hLeave.get('X-Logout-Id')).toBe('lid-b');
    expect(hLeave.get('X-Expected-Faction-Id')).toBe('5');

    const hAlly = new Headers(fetchMock.mock.calls[2]?.[1]?.headers);
    expect(hAlly.get('X-Logout-Id')).toBe('lid-c');
    expect(hAlly.get('X-Expected-Faction-Id')).toBe('5');

    expect(() => api.createFaction('A', 1, 2, 3, { logout_id: undefined, faction_id: 0 })).toThrow(
      /セッションまたは所属勢力/
    );
    expect(() => api.leaveFaction(5, { id: 2, logout_id: 'lid-b', faction_id: 0 }, '本人', '勢力', 7)).toThrow(
      /セッションまたは所属勢力/
    );
  });

  it('管理者削除・引き継ぎ API は一覧世代と対象名を JSON ボディに含めて送信する', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) =>
      new Response(JSON.stringify({ ok: true, cleared_cells: 0 }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })
    );
    vi.stubGlobal('fetch', fetchMock);

    await api.adminDeleteFaction(3, {
      entity_generation: 's1-b01-m0-e1',
      expected_name: '青勢力',
    });
    await api.adminDeleteUser(7, {
      entity_generation: 's1-b01-m0-e1',
      expected_username: 'alice',
      expected_faction_id: 3,
      expected_outcome: 'transfer_leader',
    });
    await api.adminMergeUser(7, 8, {
      entity_generation: 's1-b01-m0-e1',
      expected_target_username: 'alice',
      expected_source_username: 'alice_new',
    });
    await api.adminTriggerTick('mtick-1', {
      expected_season_id: 1,
      entity_generation: 's1-b01-m0-e1',
    });
    await api.adminRenameFaction(3, '新青勢力', {
      expected_season_id: 1,
      entity_generation: 's1-b01-m0-e1',
      expected_name: '青勢力',
    });
    await api.adminRegenerateMap({
      width: 250, height: 250, land_ratio_pct: 40, continent_ratio_pct: 80,
      entity_generation: 's1-b01-m0-e1', require_empty_users: false,
    });
    await api.adminSetPhase('frozen', 's1-b01-m0-e1');
    await api.adminCaptureTimelapse('s1-b01-m0-e1');

    expect(JSON.parse(String(fetchMock.mock.calls[0]?.[1]?.body))).toEqual({
      entity_generation: 's1-b01-m0-e1',
      expected_name: '青勢力',
    });
    expect(JSON.parse(String(fetchMock.mock.calls[1]?.[1]?.body))).toEqual({
      entity_generation: 's1-b01-m0-e1',
      expected_username: 'alice',
      expected_faction_id: 3,
      expected_outcome: 'transfer_leader',
    });
    expect(JSON.parse(String(fetchMock.mock.calls[2]?.[1]?.body))).toEqual({
      target_user_id: 7,
      source_user_id: 8,
      entity_generation: 's1-b01-m0-e1',
      expected_target_username: 'alice',
      expected_source_username: 'alice_new',
    });
    expect(new Headers(fetchMock.mock.calls[3]?.[1]?.headers).get('X-Idempotency-Key')).toBe(
      'mtick-1'
    );
    expect(JSON.parse(String(fetchMock.mock.calls[3]?.[1]?.body))).toEqual({
      expected_season_id: 1,
      entity_generation: 's1-b01-m0-e1',
    });
    expect(JSON.parse(String(fetchMock.mock.calls[4]?.[1]?.body))).toEqual({
      name: '新青勢力',
      expected_season_id: 1,
      entity_generation: 's1-b01-m0-e1',
      expected_name: '青勢力',
    });
    expect(JSON.parse(String(fetchMock.mock.calls[5]?.[1]?.body))).toMatchObject({
      entity_generation: 's1-b01-m0-e1', require_empty_users: false,
    });
    expect(JSON.parse(String(fetchMock.mock.calls[6]?.[1]?.body))).toEqual({
      phase: 'frozen', entity_generation: 's1-b01-m0-e1',
    });
    expect(new Headers(fetchMock.mock.calls[7]?.[1]?.headers).get('X-Expected-Entity-Generation')).toBe('s1-b01-m0-e1');
  });

  it('確認済み管理セッションIDを管理情報の取得と更新に付与し、認証再確認や公開APIには付けない', async () => {
    const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) =>
      new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })
    );
    vi.stubGlobal('fetch', fetchMock);
    setActiveAdminSessionId('sess-xyz');
    try {
      await api.adminSetPhase('active', 's1-b01-m0-e1');
      await api.adminMe();
      await api.adminLogout('sess-xyz');
      await api.adminDebugListAccounts();
      await api.adminGetLogs();
      await api.listFactions();
    } finally {
      setActiveAdminSessionId(null);
    }

    expect(new Headers(fetchMock.mock.calls[0]?.[1]?.headers).get('X-Admin-Session-Id')).toBe('sess-xyz');
    expect(new Headers(fetchMock.mock.calls[1]?.[1]?.headers).get('X-Admin-Session-Id')).toBeNull();
    expect(new Headers(fetchMock.mock.calls[2]?.[1]?.headers).get('X-Admin-Session-Id')).toBeNull();
    expect(new Headers(fetchMock.mock.calls[3]?.[1]?.headers).get('X-Admin-Session-Id')).toBe('sess-xyz');
    expect(new Headers(fetchMock.mock.calls[4]?.[1]?.headers).get('X-Admin-Session-Id')).toBe('sess-xyz');
    expect(new Headers(fetchMock.mock.calls[5]?.[1]?.headers).get('X-Admin-Session-Id')).toBeNull();
  });
});

it.each([2 ** 53 - 1, 2 ** 53, 2 ** 63, undefined, -1, 1.5, '3', null, 2 ** 64])(
  '送金と保存済み結果照会で残高 %s の形式を検証する', async balance => {
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      Response.json({ ok: true, amount: 1, remaining_points: balance }));
    try {
      for (const checkOnly of [false, true]) {
        const result = api.sendFactionPoints(2, 1, { id: 1, faction_id: 1, logout_id: 'actor' },
          { idempotencyKey: 'same-operation', checkOnly });
        if (typeof balance === 'number' && balance >= 2 ** 53 - 1 && balance <= 2 ** 63) {
          await expect(result).resolves.toMatchObject({ ok: true });
        } else await expect(result).rejects.toMatchObject({ status: 200 });
      }
    } finally {
      fetchSpy.mockRestore();
    }
  }
);

it('再起動で一時世代が変わっても同一盤面の独立だけ確定する', async () => {
  const ok = { id: 3, origin_faction_id: 2, name: '新', color_id: 8, board_generation: '1:0', board_id: '1:7',
    seceded_cells: 5, core_count: 2, fixed_core_count: 1, random_core_count: 1, origin_extinct: false, war_declared: true };
  const send = vi.fn().mockImplementation(() => Promise.resolve(Response.json(ok, { status: 201 })));
  vi.stubGlobal('fetch', send);
  try {
    await expect(api.secedeFromFaction(2, '新', 8, 100, 'confirmed', '1:4', '1:7')).resolves.toEqual(ok);
    expect(new Headers(send.mock.calls[0][1].headers).get('x-secession-board-id')).toBe('1:7');
    await expect(api.secedeFromFaction(2, '新', 8, 100, 'confirmed', '1:0', '1:8')).rejects.toMatchObject({ status: 0 });
  } finally { vi.unstubAllGlobals(); }
});

it('正規の独立応答だけを採用し世代違いと409を区別する', async () => {
  const ok = { id: 3, origin_faction_id: 2, name: '新', color_id: 8, board_generation: '1:2',
    seceded_cells: 5, core_count: 2, fixed_core_count: 1, random_core_count: 1, origin_extinct: false, war_declared: true };
  vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(Response.json(ok, { status: 201 }))
    .mockResolvedValueOnce(Response.json(ok, { status: 201 })).mockResolvedValueOnce(Response.json({}, { status: 409 })));
  try {
    const post = (gen: string) => api.secedeFromFaction(2, '新', 8, 100, 'confirmed', gen);
    await expect(post('1:2')).resolves.toEqual(ok);
    await expect(post('1:3')).rejects.toMatchObject({ status: 0 });
    await expect(post('1:2')).rejects.toMatchObject({ status: 409 });
  } finally { vi.unstubAllGlobals(); }
});

it.each(['same', '401', 'other', 'generation', 'session'])('登録201本文切断後の本人照合 %s', async mode => {
  const response = new Response(null, { status: 201, headers: { 'x-registration-result': '1:2:3:session' } });
  vi.spyOn(response, 'text').mockRejectedValue(new TypeError('cut'));
  const user = { username: 'alice', season_id: 1, map_generation: mode === 'generation' ? 3 : 2,
    id: mode === 'other' ? 4 : 3, logout_id: mode === 'session' ? 'other' : 'session' };
  const fetchMock = vi.fn().mockResolvedValueOnce(response)
    .mockResolvedValueOnce(Response.json(user, { status: mode === '401' ? 401 : 200 }));
  vi.stubGlobal('fetch', fetchMock);
  try {
    const result = api.register('alice', 'password123');
    if (mode === 'same') await expect(result).resolves.toEqual({ ok: true, user });
    else await expect(result).rejects.toThrow('ログイン');
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/api/auth/register', '/api/auth/me']);
  } finally { vi.unstubAllGlobals(); }
});

it.each(['cut', 'empty', '204', 'invalid', 'ok', '401', 'other', 'generation', 'session'])(
  'ログイン成功ヘッダー後の照合 %s', async mode => {
    const user = { username: 'alice', id: 3, season_id: 1, map_generation: 2, logout_id: 'session',
      faction_id: 0, ap: 100, max_ap: 100, auto_paint_enabled: false,
      permissions: { is_leader: false, is_vice_leader: false },
      incoming_join_requests: [], outgoing_join_request_faction_ids: [] };
    const response = new Response(mode === '204' ? null : mode === 'ok' ? JSON.stringify({ ok: true, user })
      : mode === 'invalid' ? '{' : '{}', { status: mode === '204' ? 204 : 200,
        headers: { 'Content-Type': 'application/json', 'x-login-result': '1:2:3:session' } });
    if (mode === 'cut') vi.spyOn(response, 'text').mockRejectedValue(new TypeError('cut'));
    const fetchMock = vi.fn().mockResolvedValueOnce(response).mockResolvedValueOnce(Response.json({
      ...user, id: mode === 'other' ? 4 : 3, map_generation: mode === 'generation' ? 3 : 2,
      logout_id: mode === 'session' ? 'other' : 'session',
    }, { status: mode === '401' ? 401 : 200 }));
    vi.stubGlobal('fetch', fetchMock);
    try {
      const result = api.login('alice', 'password123');
      if (['401', 'other', 'generation', 'session'].includes(mode)) await expect(result).rejects.toThrow('ログイン');
      else await expect(result).resolves.toEqual({ ok: true, user });
      expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(mode === 'ok'
        ? ['/api/auth/login'] : ['/api/auth/login', '/api/auth/me']);
    } finally { vi.unstubAllGlobals(); }
  }
);
