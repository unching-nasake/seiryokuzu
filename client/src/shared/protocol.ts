// デフォルト盤面サイズ (250×250)
export const DEFAULT_BOARD_SIZE = 250;
export const CELL_BYTES = 8;
// シーズン設定の取得前に使う標準値（server/src/board/rules.rs と同期）
export const MAX_LAYERS = 100;
export const DEFAULT_INITIAL_CORE_QUOTA = 100;
export const DEFAULT_ASSIMILATION_MAX_DISTANCE = 1;
/** ルール設定で許可される重ね塗り最大層数の上限値 */
/** 開発度上限のデフォルト値（サーバー側 rules.rs と同期） */
export const DEFAULT_MAX_DEVELOPMENT = 5;
/** 開発度上限の最大値 */
export const MAX_DEVELOPMENT_LIMIT = 5;
/** 勢力ポイント単位のデフォルト値 */
export const DEFAULT_POINT_UNIT = '💰️';
/** 勢力ポイント単位の最大文字数 */
export const MAX_POINT_UNIT_LEN = 2;
/** 開発度1の中核マス1マスあたりの決算産出デフォルト値 */
export const DEFAULT_DEV1_CORE_POINT_INCOME = 10;
/** 占領地1マスあたりの基本維持費デフォルト値 */
export const DEFAULT_OCCUPIED_BASE_UPKEEP = 1;
/** 勢力ポイント決算間隔（Tick）のデフォルト値 */
export const DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS = 10;
/** 旧・全メンバーAP満杯の消費ポイントデフォルト値（互換用） */
export const DEFAULT_POINT_AP_REFILL_ALL_COST = 100_000;
/** AP均等配布の消費ポイントデフォルト値 */
export const DEFAULT_POINT_AP_DISTRIBUTION_COST = 300_000;
/** AP均等配布の配布Tick数デフォルト値 */
export const DEFAULT_POINT_AP_DISTRIBUTION_TICKS = 100;
/** 開発 AP コスト（base * current_dev.max(1)）のデフォルト値 */
export const DEFAULT_DEV_AP_BASE_COST = 50;
/** AP均等配布クールダウン（Tick）のデフォルト値 */
export const DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS = 10;
/** 保護国純利益の宗主国移転率（%）デフォルト値 */
export const DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT = 50;
/** 補給切れ消滅までの猶予 Tick 数デフォルト値（0 で無効） */
export const DEFAULT_SUPPLY_CUT_ABANDON_TICKS = 10;
/** 非 SAB 開発度差分転送用パッチの 1 セルあたりバイト長 (x:u16 LE, y:u16 LE, dev:u8) */
export const FALLBACK_DEV_PATCH_STRIDE = 5;
export const MAX_LAYERS_LIMIT = 100;
/** 自然中核化に必要な Tick 数の上限（サーバー Cell の 7bit 格納に合わせる） */
export const MAX_ASSIMILATION_REQUIRED_TICKS = 100;
/** 包囲陥落までの必要 Tick 数のデフォルト（0 で無効） */
export const DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS = 10;
/** 包囲中の敵クラスタへの攻撃ボーナス割引率デフォルト（%、0 で無効） */
export const DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT = 45;
/** 包囲攻撃ボーナス割引率の上限（%） */
export const MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT = 90;
/** 通常塗り・色変更レート制限のデフォルト値（サーバー側 rules.rs と同期） */
export const DEFAULT_PAINT_MAX_PER_SEC = 20;
export const DEFAULT_PAINT_BURST = 20;
export const DEFAULT_RECOLOR_MAX_PER_SEC = 20;
export const DEFAULT_RECOLOR_BURST = 20;
/** 非 SAB 差分転送用パッチの 1 セルあたりバイト長 (x:u16 LE, y:u16 LE, raw:8B, tex:4B) */
export const FALLBACK_PATCH_STRIDE = 16;

// WebSocket バイナリオペコード
export const OP_CLIENT_ACTION = 0x01;
export const OP_CLIENT_PING = 0x02;
export const OP_CLIENT_BATCH_ACTION = 0x03;
export const OP_CLIENT_BATCH_END = 0x04;

export const OP_SERVER_CELL_DIFF = 0x81;
export const OP_SERVER_ACTION_RESULT = 0x82;
export const OP_SERVER_TICK_SYNC = 0x86;
export const OP_SERVER_EVENT_JSON = 0x84;
export const OP_SERVER_PONG = 0x85;
export const OP_SERVER_DEV_DIFF = 0x87;

/** OP_SERVER_CELL_DIFF ヘッダ長: [op:1B, board_version:u64 LE (8B), count:u32 LE (4B)] */
export const CELL_DIFF_HEADER_BYTES = 13;
/** OP_SERVER_DEV_DIFF ヘッダ長: [op:1B, dev_version:u64 LE (8B), count:u32 LE (4B)] */
export const DEV_DIFF_HEADER_BYTES = 13;
/** OP_SERVER_ACTION_RESULT ヘッダ長: [op:1B, status:u8, ap:u32 LE, target_faction:u16 LE, cost_ap:u16 LE, msg_len:u16 LE] */
export const ACTION_RESULT_HEADER_BYTES = 12;

export const STATUS_OK = 0;
export const STATUS_WAR_CONFIRM = 1;
export const STATUS_ERROR = 2;
/** AP 値が未変更・未確定であることを示すセンチネル値 (u32::MAX) */
export const AP_UNCHANGED = 0xffffffff;

// サーバー側と完全一致する 256 色固定パレット
export const PALETTE_HEX: readonly string[] = [
  '#E63946', '#B91C1C', '#FF6B6B', '#F97316', '#EA580C', '#FB923C', '#F43F5E', '#EC4899', '#F9A8D4', '#881337',
  '#FACC15', '#EAB308', '#FEF08A', '#D97706', '#92400E', '#78350F', '#B45309', '#D6A87C', '#F5DEB3', '#A16207', '#6D4C41', '#BC8F8F',
  '#22C55E', '#16A34A', '#15803D', '#4ADE80', '#86EFAC', '#84CC16', '#BEF264', '#65A30D', '#4D7C0F', '#3F6212', '#10B981', '#059669', '#14B8A6', '#0D9488',
  '#06B6D4', '#22D3EE', '#67E8F9', '#0EA5E9', '#38BDF8', '#3B82F6', '#2563EB', '#60A5FA', '#93C5FD', '#4F46E5',
  '#6366F1', '#818CF8', '#7C3AED', '#8B5CF6', '#A78BFA', '#A855F7', '#C084FC', '#D946EF', '#C026D3', '#6B21A8',
  '#FFFFFF', '#F1F5F9', '#CBD5E1', '#94A3B8', '#64748B', '#A8A29E', '#57534E', '#09090B',
  // 追加色 (64..255): 色相18段階×8バリエーション(64..207) + 無彩・低彩度階調(208..255)
  '#6B2A24', '#A13E36', '#DA1D0B', '#A97470', '#C9675E', '#F54D3D', '#C9A9A6', '#F99D94', '#912A08', '#A15036', '#DA3F0B', '#C9795E',
  '#F56B3D', '#DEAC9C', '#F9AE94', '#6B4124', '#A16236', '#DA620B', '#A98770', '#C98B5E', '#F9BE94', '#705D43', '#A17436', '#C99D5E',
  '#F5A83D', '#C9BBA6', '#DEC29C', '#F9CF94', '#6B5924', '#916F08', '#A18636', '#A99B70', '#C9AF5E', '#F5C73D', '#F9E094', '#918608',
  '#A19836', '#DAC90B', '#C9C15E', '#F5E53D', '#DED89C', '#656B24', '#869108', '#6C7043', '#C9DA0B', '#E6F53D', '#6F9108', '#86A136',
  '#A6DA0B', '#AFC95E', '#C7F53D', '#CDDE9C', '#E0F994', '#91A970', '#A8F53D', '#BBC9A6', '#419108', '#567043', '#8AF53D', '#BEF994',
  '#50A136', '#3FDA0B', '#79C95E', '#2A6B24', '#139108', '#74A970', '#A1DE9C', '#3DF54D', '#94F99D', '#246B36', '#08912A', '#43704E',
  '#0BDA3F', '#5EC979', '#3DF56B', '#36A162', '#0BDA62', '#70A987', '#5EC98B', '#3DF58A', '#5EC99D', '#3DF5A8', '#A6C9BB', '#9CDEC2',
  '#94F9CF', '#437064', '#36A186', '#0BDAA6', '#5EC9AF', '#3DF5C7', '#0BDAC9', '#70A9A4', '#5EC9C1', '#3DF5E5', '#94F9F1', '#24656B',
  '#3698A1', '#5EC1C9', '#9CD8DE', '#94F1F9', '#24596B', '#086F91', '#3686A1', '#0BA6DA', '#709BA9', '#5EAFC9', '#A6C1C9', '#94E0F9',
  '#244D6B', '#3674A1', '#0B84DA', '#5E9DC9', '#9CC2DE', '#3662A1', '#0B62DA', '#5E8BC9', '#24366B', '#082A91', '#3650A1', '#707EA9',
  '#5E79C9', '#9CACDE', '#94AEF9', '#242A6B', '#434770', '#363EA1', '#949DF9', '#130891', '#1D0BDA', '#7470A9', '#675EC9', '#4C3DF5',
  '#A9A6C9', '#A19CDE', '#41246B', '#6236A1', '#620BDA', '#5D4370', '#840BDA', '#9D5EC9', '#A83DF5', '#CF94F9', '#A60BDA', '#9B70A9',
  '#C73DF5', '#65246B', '#860891', '#9836A1', '#C15EC9', '#C6A6C9', '#D89CDE', '#910886', '#DA0BC9', '#F53DE6', '#F994F1', '#91086F',
  '#A13686', '#DA0BA6', '#A9709B', '#C95EAF', '#F53DC7', '#6B244D', '#910858', '#A13674', '#DA0B84', '#C95E9D', '#F53DA8', '#F994CF',
  '#704356', '#A13662', '#DA0B62', '#A97087', '#C95E8B', '#F53D8A', '#C9A6B5', '#6B2436', '#91082A', '#A13650', '#C95E79', '#DE9CAC',
  '#F994AE', '#910813', '#704347', '#C95E67', '#3D3D3D', '#6B6B6B', '#878787', '#BBBBBB', '#2E2924', '#827467', '#DAD5D0', '#485260',
];

export const PALETTE_SIZE = 256;
/** セルの色 ID は 8bit (0..=255) */
const COLOR_ID_MASK = 0xff;
/** GPU 盤面テクスチャ上で海マスを表す factionId センチネル値（実勢力 ID は 1..=MAX_FACTION_ID） */
export const GPU_SEA_FACTION_ID = 0xffff;
/** 勢力 ID の上限（0xFFFF は GPU の海センチネルとして予約） */
export const MAX_FACTION_ID = 0xfffe;

export const PALETTE_RGB_FLOAT: Float32Array = (() => {
  const arr = new Float32Array(PALETTE_SIZE * 3);
  for (let i = 0; i < PALETTE_SIZE; i++) {
    const hex = PALETTE_HEX[i];
    arr[i * 3 + 0] = parseInt(hex.slice(1, 3), 16) / 255;
    arr[i * 3 + 1] = parseInt(hex.slice(3, 5), 16) / 255;
    arr[i * 3 + 2] = parseInt(hex.slice(5, 7), 16) / 255;
  }
  return arr;
})();

/** WebGL2 RGBA8 パレットテクスチャ (256×1) 転送用バイト列 */
export const PALETTE_RGBA_U8: Uint8Array = (() => {
  const arr = new Uint8Array(PALETTE_SIZE * 4);
  for (let i = 0; i < PALETTE_SIZE; i++) {
    const hex = PALETTE_HEX[i];
    arr[i * 4 + 0] = parseInt(hex.slice(1, 3), 16);
    arr[i * 4 + 1] = parseInt(hex.slice(3, 5), 16);
    arr[i * 4 + 2] = parseInt(hex.slice(5, 7), 16);
    arr[i * 4 + 3] = 255;
  }
  return arr;
})();

export interface PaletteCategory {
  key: string;
  label: string;
  colorIds: readonly number[];
}

/** パレット UI 用カテゴリ（全256 / 色相グループ。色相→明度順） */
export const PALETTE_CATEGORIES: readonly PaletteCategory[] = (() => {
  const hueGroups: Array<{ key: string; label: string }> = [
    { key: 'red', label: '赤・桃' },
    { key: 'orange', label: '橙・茶' },
    { key: 'yellow', label: '黄・黄緑' },
    { key: 'green', label: '緑' },
    { key: 'blue', label: '水・青' },
    { key: 'purple', label: '紫' },
    { key: 'gray', label: '無彩' },
  ];
  const buckets = new Map<string, Array<{ id: number; h: number; l: number }>>();
  for (const g of hueGroups) buckets.set(g.key, []);
  for (let id = 0; id < PALETTE_SIZE; id++) {
    const r = PALETTE_RGB_FLOAT[id * 3];
    const gg = PALETTE_RGB_FLOAT[id * 3 + 1];
    const b = PALETTE_RGB_FLOAT[id * 3 + 2];
    const max = Math.max(r, gg, b);
    const min = Math.min(r, gg, b);
    const l = (max + min) / 2;
    const d = max - min;
    const sat = d === 0 ? 0 : d / (1 - Math.abs(2 * l - 1));
    let h = 0;
    if (d !== 0) {
      if (max === r) h = 60 * (((gg - b) / d + 6) % 6);
      else if (max === gg) h = 60 * ((b - r) / d + 2);
      else h = 60 * ((r - gg) / d + 4);
    }
    let key: string;
    if (sat < 0.12) key = 'gray';
    else if (h >= 330 || h < 15) key = 'red';
    else if (h < 45) key = 'orange';
    else if (h < 90) key = 'yellow';
    else if (h < 170) key = 'green';
    else if (h < 255) key = 'blue';
    else key = 'purple';
    buckets.get(key)!.push({ id, h: key === 'red' && h >= 330 ? h - 360 : h, l });
  }
  const cats: PaletteCategory[] = [
    { key: 'all', label: '全256', colorIds: Array.from({ length: PALETTE_SIZE }, (_, i) => i) },
  ];
  for (const g of hueGroups) {
    const items = buckets.get(g.key)!;
    items.sort((a, b) => (g.key === 'gray' ? a.l - b.l : a.h - b.h || a.l - b.l));
    cats.push({ key: g.key, label: g.label, colorIds: items.map((x) => x.id) });
  }
  return cats;
})();

/** 使用済みカラー集合から RGB 最小距離が最大となる未使用カラー ID を選ぶ（maximin 選択） */
export function pickDistinctColorId(usedColors: ReadonlySet<number>): number {
  const usedList: number[] = [];
  for (let i = 0; i < PALETTE_SIZE; i++) {
    if (usedColors.has(i)) usedList.push(i);
  }
  if (usedList.length === 0) return 0;

  let bestId = 0;
  let bestMinDistSq = -1;
  for (let cand = 0; cand < PALETTE_SIZE; cand++) {
    if (usedColors.has(cand)) continue;
    const cr = PALETTE_RGB_FLOAT[cand * 3];
    const cg = PALETTE_RGB_FLOAT[cand * 3 + 1];
    const cb = PALETTE_RGB_FLOAT[cand * 3 + 2];
    let minDistSq = Number.POSITIVE_INFINITY;
    for (const u of usedList) {
      const dr = cr - PALETTE_RGB_FLOAT[u * 3];
      const dg = cg - PALETTE_RGB_FLOAT[u * 3 + 1];
      const db = cb - PALETTE_RGB_FLOAT[u * 3 + 2];
      const d2 = dr * dr + dg * dg + db * db;
      if (d2 < minDistSq) minDistSq = d2;
    }
    if (minDistSq > bestMinDistSq) {
      bestMinDistSq = minDistSq;
      bestId = cand;
    }
  }
  return bestId;
}

export type SeasonPhase = 'preparation' | 'active' | 'frozen';
export type ActionMode = 0 | 1 | 2; // 0: 塗る/重ね塗り/奪う, 1: マス色変更, 2: 開発
/** WebSocket 送信用アクションモード (0: 塗る[勢力色], 1: マス色変更, 2: 塗る[指定色], 3: 開発) */
export type WireActionMode = 0 | 1 | 2 | 3;
export type OverlayMode = 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7; // 0:通常, 1:勢力色, 2:層数, 3:中核/同化, 4:同盟, 5:外交, 6:保護国, 7:開発度

export interface MapGenParams {
  width: number;
  height: number;
  land_ratio_pct: number;
  continent_ratio_pct: number;
  max_island_count?: number | null;
  max_lake_count?: number | null;
  max_lake_area_pct?: number;
  seed: number;
}

export interface MapSizeLimits {
  width: number;
  height: number;
  min_land_ratio_pct: number;
  max_land_ratio_pct: number;
  min_continent_ratio_pct: number;
  max_continent_ratio_pct: number;
  min_island_count_limit: number;
  max_island_count_limit: number;
  max_lake_count_limit: number;
}

export interface MemberPermissions {
  is_leader: boolean;
  is_vice_leader: boolean;
  can_declare_war: boolean;
  can_ceasefire: boolean;
  can_manage_members: boolean;
  can_recolor: boolean;
}

export interface JoinRequestInfo {
  id: number;
  faction_id: number;
  user_id: number;
  username: string;
  created_at: string;
}

/** 1カテゴリあたりの通知保持・取得上限件数（サーバー側 MAX_NOTIF_PER_CATEGORY と同期） */
export const MAX_NOTIF_PER_CATEGORY = 30;

export interface NotificationItem {
  id: string;
  serverId?: number;
  /** サーバーDBに永続化されないローカル専用通知（フェーズ遷移・終盤ブースト・ブラウザ通知エラー等） */
  localOnly?: boolean;
  kind: 'war' | 'ceasefire' | 'cession' | 'diplomacy' | 'join_request' | 'faction' | 'info';
  title: string;
  message: string;
  createdAt: string;
  read: boolean;
  actionKind?: 'join_request' | 'ceasefire_offer' | 'cession_offer' | 'point_request';
  /** join_request は申請者 user_id、ceasefire_offer は提案元 faction_id、cession_offer は proposal_id */
  actionTargetId?: number;
  ceasefireProposalId?: number;
  pointProposalId?: number;
  highlightCells?: Array<[number, number]>;
}

export type AutoPaintMode = 'all' | 'targeted';
export type AutoPaintStrategy = 'default' | 'invade' | 'defend';

export interface AutoPaintRect {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  color_id?: number | null;
}

export interface AutoPaintCell {
  x: number;
  y: number;
  color_id?: number | null;
}

export interface AutoPaintTargets {
  alliance_support?: boolean;
  rects: AutoPaintRect[];
  cells: AutoPaintCell[];
}

export function normalizeAutoPaintTargets(raw?: AutoPaintTargets | null): AutoPaintTargets {
  return {
    ...(raw?.alliance_support === false ? { alliance_support: false } : {}),
    rects: (raw?.rects ?? []).map((r) => ({
      x1: r.x1,
      y1: r.y1,
      x2: r.x2,
      y2: r.y2,
      ...(typeof r.color_id === 'number' ? { color_id: r.color_id } : {}),
    })),
    cells: (raw?.cells ?? []).map((c) => ({
      x: c.x,
      y: c.y,
      ...(typeof c.color_id === 'number' ? { color_id: c.color_id } : {}),
    })),
  };
}

export interface AutoPaintDraft extends AutoPaintDraftValues {
  // モーダルと範囲編集の往復でも、編集した項目の比較元を差し替えない。
  editBase?: AutoPaintDraftValues;
  baseVersion?: number;
  conflictVersion?: number;
  fieldVersions?: Partial<Record<keyof AutoPaintDraftValues, number>>;
}

export interface AutoPaintDraftValues {
  enabled: boolean;
  reserve_ap: number;
  mode: AutoPaintMode;
  target_layers: number;
  targets: AutoPaintTargets;
  strategy: AutoPaintStrategy;
  strategy_faction_id: number;
}

export interface UserProfile {
  board_id?: string;
  logout_id?: string;
  id: number;
  username: string;
  ap: number;
  max_ap: number;
  faction_id: number;
  /** 所属勢力の自動塗り許可設定（未所属時は false 相当） */
  faction_allow_auto_paint?: boolean;
  /** 所属勢力のメンバー開戦許可設定（未所属時は false 相当） */
  faction_allow_member_declare_war?: boolean;
  /** 所属勢力のメンバー色変更許可設定（未所属時は false 相当） */
  faction_allow_member_recolor?: boolean;
  auto_paint_enabled: boolean;
  auto_paint_reserve_ap?: number;
  auto_paint_mode?: AutoPaintMode;
  auto_paint_target_layers?: number;
  auto_paint_targets?: AutoPaintTargets;
  auto_paint_strategy?: AutoPaintStrategy;
  auto_paint_strategy_faction_id?: number;
  auto_paint_version?: number;
  permissions: MemberPermissions;
  incoming_join_requests: JoinRequestInfo[];
  outgoing_join_request_ids?: Record<string, number>;
  outgoing_join_request_faction_ids: number[];
  faction_create_cooldown_ticks?: number;
  /** 同一勢力への参加申請再送禁止期限（キー: faction_id、値: Unix タイムスタンプ秒） */
  join_request_cooldowns?: Record<string, number>;
  /** 包囲割引の連続バッチ端数繰り越し残高（x100単位） */
  batch_discount_debt_x100?: number;
  /** 包囲割引の端数繰り越し残高の残り有効期限（ms） */
  batch_discount_debt_ttl_ms?: number;
  /** 包囲割引残高が属するシーズンID */
  batch_discount_debt_season_id?: number;
  /** 包囲割引残高が属する盤面世代 */
  batch_discount_debt_map_generation?: number;
  /** 残高・期限の更新順序を識別するサーバー側単調増加版 */
  batch_discount_debt_version?: number;
  /** サーバー上の WS 接続でまだ終了処理が完了していない `[conn_id, batch_id]` 一覧 */
  batch_discount_active_batches?: Array<[number, number]>;
  /** 取得時点のシーズンID（Tick減算の重複・世代ズレ防止用） */
  season_id?: number;
  /** 取得時点の盤面世代（Tick減算の重複・世代ズレ防止用） */
  map_generation?: number;
  /** 取得時点の確定Tickカウンタ（同一Tickの二重減算防止用） */
  clock_ticks?: number;
}

export interface ApConfig {
  initial_ap: number;
  max_ap: number;
  refill_min: number;
  refill_max: number;
  endgame_threshold_pct: number;
  endgame_ap_multiplier: number;
}

export interface CostConfig {
  claim_cost: number;
  reinforce_cost: number;
  enemy_normal_multiplier: number;
  enemy_core_multiplier: number;
  core_distance_threshold: number;
  core_distance_step: number;
  core_distance_rate: number;
  encirclement_attack_discount_pct: number;
  dev_ap_base_cost?: number;
}

/** 線形方式（base * current_dev.max(1)）の 1 段階あたりの開発 AP コストを算出する（サーバー側 CostConfig::develop_ap_cost と同期） */
export function computeDevelopApCost(
  currentDev: number,
  costCfg?: Partial<CostConfig> | null
): number {
  const base = Math.max(1, Math.trunc(costCfg?.dev_ap_base_cost ?? DEFAULT_DEV_AP_BASE_COST));
  const dev = Math.max(1, Math.min(MAX_DEVELOPMENT_LIMIT, Math.trunc(currentDev)));
  return base * dev;
}

/** 1 マスあたりの決算勢力ポイント産出量を算出する（中核のみ。サーバー側 cell_settlement_income と同期） */
export function computeCellTickIncome(
  isCore: boolean,
  dev: number,
  dev1Income = DEFAULT_DEV1_CORE_POINT_INCOME
): number {
  if (!isCore) return 0;
  const safeDev = Math.max(1, Math.min(MAX_DEVELOPMENT_LIMIT, Math.trunc(dev)));
  const base = Math.max(0, Math.trunc(dev1Income));
  if (safeDev === 1) return base;
  if (safeDev === 2) return Math.floor((base * 5) / 2);
  return Math.floor((base * 5) / 2) * (1 << (safeDev - 2));
}

export interface GameRulesConfig {
  max_layers: number;
  max_development?: number;
  dev1_core_point_income?: number;
  occupied_base_upkeep?: number;
  point_settlement_interval_ticks?: number;
  point_ap_refill_all_cost?: number;
  point_ap_distribution_cost?: number;
  point_ap_distribution_ticks?: number;
  point_ap_grant_cooldown_ticks?: number;
  supply_cut_abandon_ticks?: number;
  initial_core_quota: number;
  assimilation_required_ticks: number;
  assimilation_max_distance: number;
  overseas_assimilation_max_distance: number;
  old_core_ttl_ticks: number;
  encirclement_capture_ticks: number;
  tick_interval_minutes: number;
  max_ticks: number;
  max_ticks_auto?: boolean;
  season_origin_month: number;
  season_months: number;
  timelapse_retention: number;
  season_start_day: number;
  season_start_hour: number;
  season_start_minute: number;
  faction_max_members: number;
  alliance_max_members: number;
  ceasefire_alliance_ban_ticks?: number;
  alliance_rejoin_cooldown_ticks: number;
  protectorate_point_tribute_pct?: number;
  protectorate_max_subjects?: number;
  protectorate_suzerain_rank_limit?: number;
  protectorate_rejoin_cooldown_ticks?: number;
  ceasefire_proposal_ticks: number;
  ceasefire_grace_ticks: number;
  ceasefire_expiry_cooldown_ticks: number;
  ceasefire_duration_ticks: number;
  faction_protection_ticks: number;
  faction_create_cooldown_ticks: number;
  secession_min_cluster: number;
  secession_ap_cost: number;
  secession_min_ticks: number;
  secession_territory_min_pct: number;
  secession_territory_max_pct: number;
  paint_max_per_sec: number;
  paint_burst: number;
  recolor_max_per_sec: number;
  recolor_burst: number;
  recolor_penalty_threshold: number;
  recolor_penalty_window_minutes: number;
  recolor_global_max_per_sec: number;
}

export const LOG_VISIBILITY_PUBLIC = 0;
export const LOG_VISIBILITY_FACTION = 1;
export const LOG_VISIBILITY_FACTION_MANAGER = 2;
export const LOG_VISIBILITY_FACTION_MANAGER_ONLY = 3;
export const LOG_VISIBILITY_DIPLOMACY_PARTIES = 4;
export const LOG_VISIBILITY_ADMIN_ONLY = 5;

export type PlayerLogCategory = 'all' | 'territory' | 'war' | 'diplomacy' | 'faction' | 'ap' | 'system';
export type PlayerLogScope = 'all' | 'mine' | 'faction';
export type AdminLogVisibility = 'all' | 'public' | 'faction' | 'admin';

export interface PlayerLogEntry {
  id: number;
  user_id: number;
  username: string;
  faction_id: number;
  faction_name?: string;
  faction_color_id?: number;
  target_faction_id?: number;
  category: Exclude<PlayerLogCategory, 'all'>;
  summary: string;
  visibility: number;
  highlight_cells?: Array<[number, number]>;
  highlight_spans?: CessionSpan[];
  created_at: string;
}

export interface AdminLogEntry extends PlayerLogEntry {
  season_number?: number;
  season_id: number;
}

export interface TimelapseSeason {
  season_id: number;
  season_number: number;
  start_unix: number;
  end_unix: number;
  max_layers: number;
  assimilation_required_ticks: number;
}

export interface TimelapseFrameMeta {
  id: number;
  tick_number: number;
  board_width: number;
  board_height: number;
  created_at: string;
  max_layers?: number;
  assimilation_required_ticks?: number;
  content_hash?: string;
  last_event_id?: number;
}

export interface TimelapseWarSnapshotEntry {
  a: number;
  b: number;
  attacker?: number;
  a_captures: number;
  b_captures: number;
  war_id?: number;
}

export interface TimelapseCampaignMemberEntry {
  name?: string;
  fid: number;
  attacking: boolean;
  joined: boolean;
  alive: boolean;
  captured: number;
  lost: number;
}

export interface TimelapseCampaignSnapshotEntry {
  parent_id?: number;
  parent_attack_name?: string;
  parent_defense_name?: string;
  archived?: boolean;
  id: number;
  origin?: number;
  target?: number;
  attack_name?: string;
  defense_name?: string;
  members: TimelapseCampaignMemberEntry[];
}

export interface TimelapseTruceSnapshotEntry {
  a: number;
  b: number;
  expires_tick: number;
}

export interface TimelapseAllianceSnapshotEntry {
  id: number;
  name: string;
  color_id: number;
  members: number[];
}

export interface TimelapseProtectorateSnapshotEntry {
  suzerain: number;
  protectorate: number;
}

export interface TimelapseDiplomacySnapshot {
  wars?: TimelapseWarSnapshotEntry[];
  campaigns?: TimelapseCampaignSnapshotEntry[];
  truces?: TimelapseTruceSnapshotEntry[];
  alliances?: TimelapseAllianceSnapshotEntry[];
  protectorates?: TimelapseProtectorateSnapshotEntry[];
}

export interface TimelapseDiplomacySnapshotEntry {
  from_frame_id: number;
  state: TimelapseDiplomacySnapshot;
}

export interface TimelapseEvent {
  id: number;
  tick_number: number;
  kind: string;
  faction_a?: number;
  faction_b?: number;
  payload: Record<string, unknown>;
  created_at: string;
}

export interface TimelapseFactionNameEntry {
  from_frame_id: number;
  name: string;
}

export interface TimelapseFactionColorEntry {
  from_frame_id: number;
  color_id: number;
}

export interface TimelapseFactionMeta {
  id: number;
  name: string;
  color_id: number;
  name_history?: TimelapseFactionNameEntry[];
  color_history?: TimelapseFactionColorEntry[];
}

export interface TimelapseAllianceHistoryEntry {
  from_frame_id: number;
  alliances: Alliance[];
}

export interface SeasonStatus {
  map_generation?: number;
  season_id: number;
  season_number?: number;
  season_start_unix?: number;
  phase: SeasonPhase;
  tick_number: number;
  max_ticks: number;
  next_tick_unix: number;
  season_end_unix?: number;
  next_season_start_unix?: number | null;
  online_count: number;
  online_user_count?: number;
  dev_mode: boolean;
  invite_required?: boolean;
  turnstile_site_key?: string | null;
  board_width: number;
  board_height: number;
  map_params: MapGenParams;
  size_limits: MapSizeLimits[];
  ap_config?: ApConfig;
  effective_max_ap?: number;
  endgame_boost_active?: boolean;
  cost_config?: CostConfig;
  game_rules?: GameRulesConfig;
  point_settlement_elapsed_ticks?: number;
  next_point_settlement_in_ticks?: number;
  game_title?: string;
  point_unit?: string;
  faction_name_max_len?: number;
}

export interface OnlineUserInfo {
  user_id: number;
  username: string;
  faction_id: number;
  faction_name: string | null;
  faction_color_id: number | null;
}

export interface OfflineUserInfo extends OnlineUserInfo {
  last_disconnected_at: number | null;
}

export interface OnlineUsersResponse {
  online_user_count: number;
  users: OnlineUserInfo[];
  offline_user_count?: number;
  offline_users?: OfflineUserInfo[];
}

export interface AdminStatus {
  logout_id: string;
  authenticated: boolean;
  admin_id: string;
  season_id: number;
  entity_generation?: string;
  season_number?: number;
  season_start_unix?: number;
  map_regenerated_unix?: number | null;
  manual_tick_offset?: number;
  server_now_unix?: number;
  phase: SeasonPhase;
  phase_override?: SeasonPhase | null;
  prep_auto_start_at?: number | null;
  tick_number: number;
  online_count: number;
  online_user_count?: number;
  user_count?: number;
  dev_mode?: boolean;
  board_width: number;
  board_height: number;
  map_params: MapGenParams;
  size_limits: MapSizeLimits[];
  ap_config?: ApConfig;
  effective_max_ap?: number;
  endgame_boost_active?: boolean;
  cost_config?: CostConfig;
  game_rules?: GameRulesConfig;
  point_settlement_elapsed_ticks?: number;
  next_point_settlement_in_ticks?: number;
  game_title?: string;
  point_unit?: string;
  faction_name_max_len?: number;
}

export const DEFAULT_GAME_TITLE = '勢力図';
export const MAX_GAME_TITLE_LEN = 32;
export const USERNAME_MIN_LEN = 1;
export const USERNAME_MAX_LEN = 16;

export interface FactionClusterAnchor {
  factionId: number;
  centerX: number;
  centerY: number;
  cellCount: number;
  spanW: number;
  spanH: number;
  /** 当該勢力の最大連結クラスタ（メイン領土）かどうか */
  isPrimary: boolean;
}

export interface AdminDebugAccount {
  id: number;
  username: string;
  ap: number;
  max_ap: number;
  faction_id: number;
  faction_name: string;
  faction_color_id: number;
  is_leader: boolean;
  is_vice_leader: boolean;
  is_online: boolean;
  last_disconnected_at: number | null;
  registered_ip: string | null;
  last_ip: string | null;
  last_user_agent: string | null;
  registered_remote_host: string | null;
  last_remote_host: string | null;
  created_at: string;
}

export interface AdminReverseDnsResult {
  ip: string;
  hostname: string | null;
  cached: boolean;
}

export interface AdminMergeUserResult {
  ok: boolean;
  target_user_id: number;
  target_username: string;
  source_user_id: number;
  source_username: string;
}

export interface AdminSeedFactionsResult {
  ok: boolean;
  replayed?: boolean;
  created_count: number;
  placed_cores: number;
  generated_password?: string;
  factions: Array<{
    id: number;
    name: string;
    color_id: number;
    members: string[];
  }>;
}

export type FactionDisplay = Pick<FactionSummary, 'id' | 'name' | 'color_id'>;

export interface FactionSummary {
  board_id?: string;
  /** 領土数と同一SQLで集計した所属。旧応答では未定義。 */
  ranking_alliance_id?: number | null;
  is_extinct?: boolean;
  id: number;
  name: string;
  color_id: number;
  leader_user_id: number;
  leader_name: string;
  initial_core_used: number;
  territory_count: number;
  core_count: number;
  member_count: number;
  join_policy?: number;
  protection_remaining_ticks?: number;
  points?: number;
  settlement_income?: number;
  settlement_upkeep?: number;
  settlement_tribute_delta?: number;
  settlement_net?: number;
  ap_refill_halved?: boolean;
  ap_grant_cooldown_ticks?: number;
  season_id?: number;
  map_generation?: number;
  clock_ticks?: number;
}

export type CellSupplyStatus = 'normal' | 'supply_cut' | 'encircled';

export interface AbandonPreviewSummary {
  abandonable_count: number;
  skipped_core_count: number;
  skipped_encircled_count: number;
  skipped_other_count: number;
  current_upkeep: number;
  after_upkeep: number;
  upkeep_delta: number;
  newly_isolated_count: number;
  warning_isolation: boolean;
  preview_token: string;
}

export interface AbandonConfirmResponse {
  ok: boolean;
  abandoned_count: number;
  skipped_core_count: number;
  skipped_encircled_count: number;
  skipped_other_count: number;
  current_upkeep: number;
  after_upkeep: number;
  upkeep_delta: number;
  newly_isolated_count: number;
  warning_isolation: boolean;
}

export interface CellEncirclementInfo {
  is_encircled: boolean;
  ticks: number;
  required_ticks: number;
  capturing_faction_id: number | null;
  cluster_size: number;
  has_sea_supply: boolean;
}

export interface CellMetaResponse {
  season_id?: number;
  map_generation?: number;
  x: number;
  y: number;
  faction_id: number;
  is_core?: boolean;
  painter_user_id: number | null;
  painter_username: string | null;
  development?: number;
  income_per_tick?: number;
  settlement_income?: number;
  settlement_upkeep?: number;
  upkeep_no_own_port?: boolean;
  upkeep_enemy_old_core?: boolean;
  supply_status?: CellSupplyStatus;
  supply_elapsed_ticks?: number;
  supply_limit_ticks?: number;
  next_dev_ap_cost?: number | null;
  encirclement?: CellEncirclementInfo | null;
  encirclement_pending?: boolean;
}

export interface PlayerRankingEntry {
  user_id: number;
  username: string;
  painted_count: number;
  faction_id: number;
  faction_name: string | null;
  faction_color_id: number | null;
}

export interface SecessionPreview {
  defenders?: { id: number; name: string; immediate: boolean }[];
  board_generation?: string;
  board_id?: string;
  confirmation_token: string;
  is_leader: boolean;
  largest_cluster: number;
  membership_ticks: number | null;
  ap: number;
  secession_min_cluster: number;
  secession_ap_cost: number;
  secession_min_ticks: number;
  secedable_cells: number;
  secession_min_pct?: number;
  secession_max_pct?: number;
  estimated_min_secede_cells?: number;
  estimated_max_secede_cells?: number;
  fixed_core_count: number;
  random_core_candidate_count: number;
  protected_third_party_core_count: number;
  max_cluster_random_candidates: number;
  origin_remaining_territory: number;
  origin_remaining_cores: number;
  origin_had_cores: boolean;
  origin_would_extinct: boolean;
  cooldown_remaining_ticks: number;
  can_secede: boolean;
  block_reason: string | null;
}

export interface SecessionResult {
  board_generation?: string;
  board_id?: string;
  id: number;
  name: string;
  color_id: number;
  origin_faction_id: number;
  seceded_cells: number;
  core_count: number;
  fixed_core_count: number;
  random_core_count: number;
  origin_extinct: boolean;
  war_declared: boolean;
}

export interface FactionMemberInfo {
  user_id: number;
  username: string;
  is_leader: boolean;
  is_vice_leader: boolean;
  joined_gen: number;
}

export interface FactionDetail {
  id: number;
  name: string;
  color_id: number;
  leader_user_id: number;
  initial_core_used: number;
  territory_count: number;
  core_count: number;
  allow_auto_paint: boolean;
  allow_member_declare_war?: boolean;
  allow_member_recolor?: boolean;
  join_policy?: number;
  protection_remaining_ticks?: number;
  points?: number;
  settlement_income?: number;
  settlement_upkeep?: number;
  settlement_tribute_delta?: number;
  settlement_net?: number;
  ap_refill_halved?: boolean;
  point_settlement_interval_ticks?: number;
  next_point_settlement_in_ticks?: number;
  point_ap_distribution_cost?: number;
  point_ap_distribution_ticks?: number;
  point_ap_grant_cooldown_ticks?: number;
  ap_grant_cooldown_ticks?: number;
  auto_ap_version?: string;
  auto_ap_charge?: boolean;
  auto_ap_reserve?: number;
  members: FactionMemberInfo[];
}

export interface WarEntry {
  effective_in?: number | null;
  war_id?: number | null;
  faction_a: number;
  faction_b: number;
  attacker_faction_id?: number | null;
  defender_faction_id?: number | null;
  faction_a_captures?: number;
  faction_b_captures?: number;
  started_at: string;
}

export interface CeasefireTiming {
  expires_in?: number;
  effective_in?: number;
}

export type AllianceTermInput =
  | { kind: 'disband_alliance'; faction_id: number; alliance_id: number }
  | { kind: 'alliance_ban'; faction_id: number; ticks: number };

type AllianceTerm =
  | { kind: 'disband_alliance'; faction_id: number; alliance_id: number; alliance_name: string }
  | { kind: 'alliance_ban'; faction_id: number; ticks: number };

export type CeasefireTermInput =
  | AllianceTermInput
  | {
      kind: 'cession';
      from_faction_id: number;
      to_faction_id: number;
      spans: CessionSpan[];
    }
  | {
      kind: 'protectorate';
      suzerain_faction_id: number;
      protectorate_faction_id: number;
    }
  | {
      kind: 'release_protectorate';
      suzerain_faction_id: number;
      protectorate_faction_id: number;
    }
  | {
      kind: 'point_transfer';
      from_faction_id: number;
      to_faction_id: number;
      amount: number;
    };

export type CeasefireTermSummary =
  | AllianceTerm
  | {
      kind: 'cession';
      from_faction_id: number;
      to_faction_id: number;
      cell_count: number;
      core_count: number;
      bbox: [number, number, number, number] | null;
    }
  | {
      kind: 'protectorate';
      suzerain_faction_id: number;
      protectorate_faction_id: number;
    }
  | {
      kind: 'release_protectorate';
      suzerain_faction_id: number;
      protectorate_faction_id: number;
      protectorate_name?: string;
    }
  | {
      kind: 'point_transfer';
      from_faction_id: number;
      to_faction_id: number;
      amount: number;
    };

export type CeasefireTermDetail =
  | AllianceTerm
  | {
      kind: 'cession';
      from_faction_id: number;
      to_faction_id: number;
      proposed_cell_count: number;
      proposed_core_count: number;
      spans: CessionSpan[];
      active_spans: CessionSpan[];
      lost_spans: CessionSpan[];
      active_cell_count: number;
      active_core_count: number;
      lost_cell_count: number;
      from_total_territory: number;
      from_total_cores: number;
      would_lose_all_on_partial: boolean;
      would_lose_all_cores_on_partial: boolean;
      not_adjacent_to_target: boolean;
      bbox: [number, number, number, number] | null;
      fulfillable: boolean;
      block_reason: string | null;
    }
  | {
      kind: 'protectorate';
      suzerain_faction_id: number;
      protectorate_faction_id: number;
      fulfillable: boolean;
      block_reason: string | null;
    }
  | {
      kind: 'release_protectorate';
      suzerain_faction_id: number;
      protectorate_faction_id: number;
      protectorate_name?: string;
      fulfillable: boolean;
      block_reason: string | null;
    }
  | {
      kind: 'point_transfer';
      from_faction_id: number;
      to_faction_id: number;
      amount: number;
      current_points: number;
      fulfillable: boolean;
      block_reason: string | null;
    };

/** 停戦条件の表示対応版（3: 同盟解散・加入禁止に対応） */
export const CEASEFIRE_TERMS_DISPLAY_VERSION = 3;

export interface CeasefireProposalDetail {
  jointWarId?: number;
  id: number | null;
  from_faction_id: number;
  to_faction_id: number;
  expires_in: number | null;
  effective_in: number;
  created_at: string | null;
  is_scheduled: boolean;
  terms: CeasefireTermDetail[];
  terms_version?: string;
  can_accept: boolean;
  accept_block_reasons: string[];
}

export interface CeasefireScheduleSummary {
  sender: number;
  recipient: number;
  effective_in: number;
  terms: CeasefireTermSummary[];
}

export interface CeasefireProposal extends CeasefireTiming {
  id: number;
  from_faction_id: number;
  to_faction_id: number;
  created_at: string;
  terms?: CeasefireTermSummary[];
  terms_version?: string;
}

export interface TruceEntry {
  faction_a: number;
  faction_b: number;
  remaining_ticks: number;
  started_at: string;
}

export type CessionMode = 'partial' | 'all';
export type CessionDirection = 'offer' | 'request';
/** 水平スパン圧縮表現 [y, x1, x2]（両端含む閉区間） */
export type CessionSpan = [number, number, number];

export interface CessionProposalSummary {
  id: number;
  from_faction_id: number;
  to_faction_id: number;
  direction?: CessionDirection;
  mode: CessionMode;
  cell_count: number;
  core_count: number;
  bbox: [number, number, number, number] | null;
  created_at: string;
}

export interface CessionProposalDetail {
  id: number;
  confirmation_token: string;
  from_faction_id: number;
  to_faction_id: number;
  direction?: CessionDirection;
  mode: CessionMode;
  proposed_cell_count: number;
  proposed_core_count: number;
  active_spans: CessionSpan[];
  lost_spans: CessionSpan[];
  active_cell_count: number;
  active_core_count: number;
  lost_cell_count: number;
  from_total_territory: number;
  from_total_cores?: number;
  member_count: number;
  to_member_count?: number | null;
  from_points?: number | null;
  agreed_debt_floor?: number | null;
  faction_max_members?: number;
  would_lose_all_on_partial: boolean;
  would_lose_all_cores_on_partial?: boolean;
  not_adjacent_to_target?: boolean;
  bbox: [number, number, number, number] | null;
  created_at: string;
}

export interface Alliance {
  id: number;
  name: string;
  color_id: number;
  members: number[]; // 先頭が盟主、以降は加盟順
  member_seats?: number[]; // members と同じ順の加盟席ID
}

export type AllianceAction =
  | { action: 'apply'; alliance_id: number }
  | { action: 'review'; request_id: number; approve: boolean }
  | { action: 'withdraw'; request_id: number }
  | { action: 'create'; name: string; color_id: number }
  | { action: 'update'; alliance_id: number; name?: string; expected_name?: string;
      color_id?: number; expected_color_id?: number }
  | { action: 'invite'; alliance_id: number; faction_id: number }
  | { action: 'remove' | 'transfer'; alliance_id: number; faction_id: number;
      expected_member_id?: number; expected_target_member_id?: number }
  | { action: 'respond'; invite_id: number; accept: boolean }
  | { action: 'cancel'; invite_id: number }
  | { action: 'leave'; alliance_id: number; expected_member_id?: number }
  | { action: 'disband'; alliance_id: number; expected_member_id: number };

export interface WarParticipant {
  id: number;
  name: string;
  current_name?: string;
  alliance_id: number | null;
  seat_expired?: number | boolean;
  protectorate_id?: number | null;
  protectorate_active?: number | boolean;
  defense_invite_active?: number | boolean;
  leader: number | null;
  attacking: number;
  joined: number;
  alive: number;
  captured: number;
  lost: number;
}
export interface CampaignEvent {
  at: string | null;
  entrant: number | null;
  entrants?: number[];
  attack_alliance: number;
  defense_alliance: number;
  round: number;
  peak: number;
  world: number;
}
export interface Campaign {
  parent_id?: number | null;
  group_info?: {
    attack_name: string | null;
    defense_name: string | null;
    history: CampaignEvent[];
    archived: Campaign[];
  } | null;
  history?: CampaignEvent[];
  id: number;
  attacker: number;
  defender: number;
  attack_name: string | null;
  defense_name: string | null;
  started_at: string;
  members: WarParticipant[];
  waiting: [number, number][];
  effective_in?: number | null;
  closed?: [number, number][];
  schedules?: {changed?: 0 | 1; conditional?: 0 | 1; from:number; to:number; effective_in:number; pairs?: [number, number][] | null}[];
  offers: (CeasefireTiming & { conditional?: 0 | 1; id: number; from: number; to: number })[];
}
export interface PeaceDemand {
  id: number;
  author: number;
  target: number;
  own_rep: number;
  enemy_rep: number;
  adopted: boolean;
  agreed: boolean;
  offer_id: number | null;
  terms: (CeasefireTermInput & {cell_count?: number; alliance_name?: string})[];
}
export type WarAction =
  | { action: 'conference' }
  | { action: 'conference_detail'; demand_id: number }
  | { action: 'demand'; recipient: number; terms: CeasefireTermInput[] }
  | { action: 'decide'; demand_id: number; decision: 'adopt' | 'drop' | 'agree' | 'revoke' | 'refuse' | 'withdraw' }
  | { action: 'convene'; recipient: number; demands: number[] }
  | { action: 'join'; expected_immediate?: number[]; expected_waiting?: number[] }
  | { action: 'propose' }
  | { action: 'request_join'; recipient: number }
  | { action: 'propose_to'; recipient: number }
  | { action: 'propose_with_terms'; recipient: number; terms: CeasefireTermInput[] }
  | { action: 'respond'; offer_id: number; accept: boolean; expected_terms_version?: string }
  | { action: 'cancel'; offer_id: number };
export interface ProtectorateRelation {
  id: number;
  suzerain_faction_id: number;
  protectorate_faction_id: number;
  created_at: string;
}

export interface ProtectorateProposal {
  id: number;
  suzerain_faction_id: number;
  protectorate_faction_id: number;
  initiated_by: 'suzerain' | 'protectorate';
  created_at: string;
}

export type ProtectorateAction =
  | { action: 'propose'; target_faction_id: number; role: 'suzerain' | 'protectorate' }
  | { action: 'respond'; proposal_id: number; accept: boolean }
  | { action: 'cancel'; proposal_id: number }
  | { action: 'release'; target_faction_id: number; protectorate_id: number; role: 'suzerain' | 'protectorate' };

export interface PointTransferProposal {
  id: number;
  from_faction_id: number;
  to_faction_id: number;
  from_faction_name: string;
  to_faction_name: string;
  amount: number;
  created_at: string;
}

export interface DiplomacyState {
  viewer_user_id?: number | null;
  viewer_faction_id?: number;
  season_id?: number;
  map_generation?: number;
  clock_ticks?: number;
  campaigns?: Campaign[];
  alliances?: Alliance[];
  alliance_max_members?: number;
  ceasefire_alliance_ban_ticks?: number;
  alliance_rejoin_cooldown_ticks?: number;
  alliance_rejoin_remaining_ticks?: number;
  points_generation?: string | null;
  alliance_generation?: string | null;
  alliance_requests?: { id: number; alliance_id: number; faction_id: number }[];
  alliance_invites?: { id: number; alliance_id: number; faction_id: number }[];
  protectorates?: ProtectorateRelation[];
  protectorate_proposals?: ProtectorateProposal[];
  protectorate_point_tribute_pct?: number;
  protectorate_max_subjects?: number;
  protectorate_suzerain_rank_limit?: number;
  protectorate_rejoin_cooldown_ticks?: number;
  protectorate_rejoin_remaining_ticks?: number;
  wars: WarEntry[];
  ceasefire_proposals: CeasefireProposal[];
  ceasefire_schedules?: CeasefireScheduleSummary[];
  truces: TruceEntry[];
  cession_proposals?: CessionProposalSummary[];
  point_proposals?: PointTransferProposal[];
}

// クライアント内のマス判定用。表示文や残りTickに依存せず解説を選ぶ。
export type ActionHelpTopic =
  | 'start' | 'season' | 'colors' | 'develop' | 'core' | 'layers'
  | 'supply' | 'alliance' | 'war' | 'ap';

export interface HoverInfo {
  x: number;
  y: number;
  terrain: number;
  colorId: number;
  layers: number;
  isCore: boolean;
  assimilationTicks: number;
  oldCoreFaction: number;
  oldCoreTtl: number;
  factionId: number;
  /** 同盟支援により取得予定国が操作者の自勢力と異なる場合の勢力ID */
  supportOwner?: number;
  isEnclave: boolean;
  adjacent?: boolean;
  adjacentCore?: boolean;
  coreDistance: number;
  coreDistanceAddedAp: number;
  encirclementBonusPct?: number;
  costBeforeDiscount?: number;
  canExecute: boolean;
  actionLabel: string;
  costAp: number;
  needsWarConfirm: boolean;
  blockedReason: string;
  blockedHelp?: ActionHelpTopic;
  development?: number;
  incomePerTick?: number;
  nextDevApCost?: number | null;
  /** この inspect 結果を算出した操作モード（モード切替直後の旧結果流用防止） */
  inspectMode?: ActionMode;
  /** この inspect 結果を算出した操作条件キー（モード・色・費用・上限変更時の照合用） */
  inspectConditionKey?: string;
  developmentGeneration?: number;
}

/** 生セル 8B バッファから 7bit の自然中核化カウント (0..=127) を読み取る */
export function readCellAssimilationTicks(
  rawBytes: Uint8Array<ArrayBufferLike>,
  cellByteOffset: number
): number {
  return (
    ((rawBytes[cellByteOffset + 3] >> 1) & 0x07) | (((rawBytes[cellByteOffset] >> 1) & 0x0f) << 3)
  );
}

/** 生セル 8B バッファから 7bit の旧中核履歴残り Tick (0..=127) を読み取る */
export function readCellOldCoreTtl(
  rawBytes: Uint8Array<ArrayBufferLike>,
  cellByteOffset: number
): number {
  return (
    ((rawBytes[cellByteOffset + 3] >> 4) & 0x0f) | (((rawBytes[cellByteOffset] >> 5) & 0x07) << 4)
  );
}

/**
 * サーバー 8B Cell データを WebGL2 RGBA8UI テクスチャの 4B テクセルへパッキングする（方式 3A）
 * - R: colorId (8bit)
 * - G: 下位4bit layers (16層以上設定時は 1層=1, 2層以上=2..15 へ線形量子化) / 上位4bit state4
 *   (0:通常, 1..6:同化進行, 7:旧中核, 8..13:旧中核+同化進行, 14:中核, 15:中核+旧中核)
 * - B,A: factionId (u16 LE)。海マスは GPU_SEA_FACTION_ID (0xFFFF)
 */
export function packCellToRgba8ui(
  rawBytes: Uint8Array,
  cellIdx: number,
  gpuTex: Uint8Array,
  assimilationRequiredTicks = 10,
  maxLayers = MAX_LAYERS
): void {
  const rOff = cellIdx * 8;
  const tOff = cellIdx * 4;
  if ((rawBytes[rOff] & 1) === 0) {
    gpuTex[tOff] = 0;
    gpuTex[tOff + 1] = 0;
    gpuTex[tOff + 2] = GPU_SEA_FACTION_ID & 0xff;
    gpuTex[tOff + 3] = GPU_SEA_FACTION_ID >> 8;
    return;
  }
  const colorId = rawBytes[rOff + 1];
  const rawLayers = rawBytes[rOff + 2];
  let layers = 0;
  if (rawLayers > 0) {
    // G 下位 4bit (1..15) に収まるよう、16層以上設定時は 1層を 1、2層以上を 2..15 へ線形量子化する
    const cap = Math.max(1, maxLayers);
    if (cap <= 15) {
      layers = Math.min(15, rawLayers);
    } else if (rawLayers === 1) {
      layers = 1;
    } else {
      layers = Math.min(15, Math.max(2, 2 + Math.round(((rawLayers - 2) * 13) / (cap - 2))));
    }
  }
  const isCore = (rawBytes[rOff + 3] & 1) !== 0;
  const assimilationRaw = readCellAssimilationTicks(rawBytes, rOff);
  let assimilation = 0;
  if (assimilationRaw > 0) {
    // state4 に収まる 6 段階 (1..6) へ進捗割合を量子化する
    const req = Math.max(1, assimilationRequiredTicks);
    if (req <= 6) {
      assimilation = Math.min(6, assimilationRaw);
    } else {
      assimilation = Math.min(6, Math.max(1, Math.round((assimilationRaw * 6) / req)));
    }
  }
  const hasOldCore = readCellOldCoreTtl(rawBytes, rOff) > 0;
  let state4: number;
  if (isCore) {
    state4 = hasOldCore ? 15 : 14;
  } else {
    state4 = hasOldCore ? 7 + assimilation : assimilation;
  }
  let facLo = rawBytes[rOff + 4];
  let facHi = rawBytes[rOff + 5];
  // 破損値が海センチネルと衝突しないよう無所属へ丸める
  if (facLo === 0xff && facHi === 0xff) {
    facLo = 0;
    facHi = 0;
  }

  gpuTex[tOff] = colorId;
  gpuTex[tOff + 1] = layers | (state4 << 4);
  gpuTex[tOff + 2] = facLo;
  gpuTex[tOff + 3] = facHi;
}

/** GPU 盤面テクスチャバッファを海センチネル (factionId = 0xFFFF) で初期化する */
export function fillGpuTexWithSea(gpuTex: Uint8Array): void {
  const lo = GPU_SEA_FACTION_ID & 0xff;
  const hi = (GPU_SEA_FACTION_ID >> 8) & 0xff;
  for (let i = 0; i < gpuTex.length; i += 4) {
    gpuTex[i] = 0;
    gpuTex[i + 1] = 0;
    gpuTex[i + 2] = lo;
    gpuTex[i + 3] = hi;
  }
}

/** パック済み RGBA8UI の 1 セルが旧中核の点滅対象かどうか判定する */
export function isPackedOldCoreCell(gpuTex: Uint8Array, byteOffset: number): boolean {
  const rawFid = gpuTex[byteOffset + 2] | (gpuTex[byteOffset + 3] << 8);
  if (rawFid === GPU_SEA_FACTION_ID) return false;
  const state4 = (gpuTex[byteOffset + 1] >> 4) & 15;
  return (state4 >= 7 && state4 <= 13) || state4 === 15;
}

/** 指定サイズの盤面全セルを一括パッキングし、旧中核セルを1つ以上含むかを返す */
export function packAllCellsToRgba8ui(
  rawBytes: Uint8Array,
  gpuTex: Uint8Array,
  boardWidth: number,
  assimilationRequiredTicks = 10,
  maxLayers = MAX_LAYERS,
  boardHeight = boardWidth
): boolean {
  const total = boardWidth * boardHeight;
  let hasOldCore = false;
  for (let i = 0; i < total; i++) {
    packCellToRgba8ui(rawBytes, i, gpuTex, assimilationRequiredTicks, maxLayers);
    if (!hasOldCore && isPackedOldCoreCell(gpuTex, i * 4)) {
      hasOldCore = true;
    }
  }
  return hasOldCore;
}

export interface PaintConditionWire {
  targetLayers?: number | null;
  reinforceOnly?: boolean;
  /** 目標層まで一括強化する場合の送信直前の層数 */
  reinforceFrom?: number;
  disableAllianceSupport?: boolean;
  expectedOwner?: number;
}

/** クライアント操作メッセージを生成（通常時は期待所属ID、開戦確認時は相手・自勢力ID・承認AP上限、必要時は条件制約・AP上限・対象集合の版を末尾に付与） */
export function encodeClientAction(
  x: number,
  y: number,
  mode: WireActionMode,
  colorId: number,
  confirmWar: boolean,
  target?: number,
  actorFaction?: number,
  maxCostAp?: number,
  condition?: PaintConditionWire,
  warScopeVersion?: bigint
): ArrayBuffer {
  const hasMaxCost = typeof maxCostAp === 'number' && Number.isFinite(maxCostAp);
  const hasWarScope = confirmWar && hasMaxCost && typeof warScopeVersion === 'bigint';
  const condTarget =
    typeof condition?.targetLayers === 'number' &&
    Number.isFinite(condition.targetLayers) &&
    condition.targetLayers > 0
      ? Math.min(255, Math.floor(condition.targetLayers))
      : 0;
  const condFlags = (condition?.reinforceOnly ? 1 : 0) | (condition?.disableAllianceSupport ? 0x80 : 0);
  const hasCondition = hasWarScope || (!confirmWar && hasMaxCost) || condTarget > 0 || condFlags !== 0;
  const hasExpectedActor =
    !confirmWar &&
    (hasCondition ||
      (typeof actorFaction === 'number' && Number.isFinite(actorFaction) && actorFaction > 0));
  const condBytes = hasCondition && (!confirmWar || hasMaxCost) ? 2 : 0;
  const baseLen = confirmWar ? (hasMaxCost ? 14 : 12) : hasExpectedActor ? 10 : 8;
  const extraNonWarCost = !confirmWar && hasMaxCost ? 2 : 0;
  const extraScopeBytes = hasWarScope ? 8 : 0;
  const buf = new ArrayBuffer(baseLen + condBytes + extraNonWarCost + extraScopeBytes);
  const view = new DataView(buf);
  if (confirmWar) {
    view.setUint16(8, target ?? 0, true);
    view.setUint16(10, actorFaction ?? 0, true);
    if (hasMaxCost) {
      view.setUint16(12, Math.max(0, Math.min(0xffff, Math.floor(maxCostAp))), true);
    }
  } else if (hasExpectedActor) {
    view.setUint16(8, Math.max(0, Math.min(0xffff, Math.floor(actorFaction ?? 0))), true);
  }
  if (condBytes === 2) {
    view.setUint8(baseLen, condTarget);
    view.setUint8(baseLen + 1, condFlags);
  }
  if (!confirmWar && hasMaxCost) {
    view.setUint16(baseLen + condBytes, Math.max(0, Math.min(0xffff, Math.floor(maxCostAp))), true);
  }
  if (hasWarScope) {
    view.setBigUint64(baseLen + condBytes, warScopeVersion, true);
  }
  view.setUint8(0, OP_CLIENT_ACTION);
  view.setUint16(1, x, true);
  view.setUint16(3, y, true);
  view.setUint8(5, mode);
  view.setUint8(6, colorId & COLOR_ID_MASK);
  view.setUint8(7, confirmWar ? 1 : 0);
  return buf;
}

/** 複数選択バッチ操作メッセージを生成（通常時は期待所属ID、開戦確認時は相手・自勢力ID・承認AP上限、必要時は条件制約・対象集合の版を末尾に付与） */
export function encodeClientBatchAction(
  x: number,
  y: number,
  mode: WireActionMode,
  colorId: number,
  confirmWar: boolean,
  batchId: number,
  target?: number,
  actorFaction?: number,
  maxCostAp?: number,
  condition?: PaintConditionWire,
  warScopeVersion?: bigint
): ArrayBuffer {
  const hasMaxCost = typeof maxCostAp === 'number' && Number.isFinite(maxCostAp);
  const owner = condition?.expectedOwner;
  if (owner !== undefined && (!hasMaxCost || !Number.isInteger(owner) || owner <= 0 || owner > 65535)) {
    throw new Error('一括塗りの領有者またはAP上限が不正です');
  }
  const hasWarScope =
    confirmWar && hasMaxCost && owner !== undefined && typeof warScopeVersion === 'bigint';
  const condTarget =
    typeof condition?.targetLayers === 'number' &&
    Number.isFinite(condition.targetLayers) &&
    condition.targetLayers > 0
      ? Math.min(255, Math.floor(condition.targetLayers))
      : 0;
  const condFlags = (condition?.reinforceOnly ? 1 : 0) | (condition?.disableAllianceSupport ? 0x80 : 0);
  const hasCondition =
    owner !== undefined || (!confirmWar && hasMaxCost) || condTarget > 0 || condFlags !== 0;
  const hasExpectedActor =
    !confirmWar &&
    (hasCondition ||
      (typeof actorFaction === 'number' && Number.isFinite(actorFaction) && actorFaction > 0));
  const condBytes = hasCondition && (!confirmWar || hasMaxCost) ? 2 : 0;
  const baseLen = confirmWar ? (hasMaxCost ? 18 : 16) : hasExpectedActor ? 14 : 12;
  const from = condition?.reinforceFrom;
  if (from !== undefined && (
    confirmWar || (mode !== 0 && mode !== 2) || !condition?.reinforceOnly || !owner ||
    !actorFaction || !Number.isInteger(from) || from < 1 || from >= condTarget
  )) {
    throw new Error('一括重ね塗りの条件が不正です');
  }
  const scopeBytes = hasWarScope ? 8 : 0;
  const tailBytes = scopeBytes + (from !== undefined ? 1 : 0);
  // AP上限付き一括操作の末尾に見積もり時の領有者（および開戦対象集合の版）を追加する。
  const buf = new ArrayBuffer(
    baseLen + condBytes + (!confirmWar && hasMaxCost ? 2 : 0) + (owner ? 2 : 0) + tailBytes
  );
  const view = new DataView(buf);
  if (owner) view.setUint16(buf.byteLength - tailBytes - 2, owner, true);
  if (from !== undefined) view.setUint8(buf.byteLength - 1, from);
  if (hasWarScope) view.setBigUint64(buf.byteLength - 8, warScopeVersion, true);
  if (confirmWar) {
    view.setUint16(12, target ?? 0, true);
    view.setUint16(14, actorFaction ?? 0, true);
    if (hasMaxCost) {
      view.setUint16(16, Math.max(0, Math.min(0xffff, Math.floor(maxCostAp))), true);
    }
  } else if (hasExpectedActor) {
    view.setUint16(12, Math.max(0, Math.min(0xffff, Math.floor(actorFaction ?? 0))), true);
  }
  if (condBytes === 2) {
    view.setUint8(baseLen, condTarget);
    view.setUint8(baseLen + 1, condFlags);
  }
  // 開戦なしでも上限指定時は所属・条件を含め、末尾に上限を置く。
  if (!confirmWar && hasMaxCost) {
    view.setUint16(16, Math.max(0, Math.min(0xffff, Math.floor(maxCostAp))), true);
  }
  view.setUint8(0, OP_CLIENT_BATCH_ACTION);
  view.setUint16(1, x, true);
  view.setUint16(3, y, true);
  view.setUint8(5, mode);
  view.setUint8(6, colorId & COLOR_ID_MASK);
  view.setUint8(7, confirmWar ? 1 : 0);
  view.setUint32(8, batchId >>> 0, true);
  return buf;
}

/** 5バイトの複数選択バッチ終了メッセージを生成 */
export function encodeClientBatchEnd(batchId: number): ArrayBuffer {
  const buf = new ArrayBuffer(5);
  const view = new DataView(buf);
  view.setUint8(0, OP_CLIENT_BATCH_END);
  view.setUint32(1, batchId >>> 0, true);
  return buf;
}

export function phaseFromCode(code: number): SeasonPhase {
  if (code === 0) return 'preparation';
  if (code === 1) return 'active';
  return 'frozen';
}

/** サーバー側 ApConfig::effective_bounds と一致する実効 AP 上限・補充範囲を算出する（終盤ブーストは補充量のみ倍率適用し、AP上限は変更しない） */
export function computeEffectiveApBounds(
  apCfg: ApConfig,
  boostActive: boolean
): { maxAp: number; refillMin: number; refillMax: number; boostApplied: boolean } {
  if (!boostActive || apCfg.endgame_threshold_pct === 0 || apCfg.endgame_ap_multiplier <= 1.0) {
    return {
      maxAp: apCfg.max_ap,
      refillMin: apCfg.refill_min,
      refillMax: apCfg.refill_max,
      boostApplied: false,
    };
  }
  const effMax = apCfg.max_ap;
  const effMin = Math.min(
    effMax,
    Math.max(0, Math.round(apCfg.refill_min * apCfg.endgame_ap_multiplier))
  );
  const effRefillMax = Math.min(
    effMax,
    Math.max(effMin, Math.round(apCfg.refill_max * apCfg.endgame_ap_multiplier))
  );
  return {
    maxAp: effMax,
    refillMin: effMin,
    refillMax: effRefillMax,
    boostApplied: true,
  };
}

export const JOIN_POLICY_OPEN = 0 as const;
export const JOIN_POLICY_APPROVAL = 1 as const;
export const JOIN_POLICY_CLOSED = 2 as const;

/** 参加方針コードを表示用ラベルへ変換する */
export function getJoinPolicyLabel(policy?: number): string {
  if (policy === JOIN_POLICY_APPROVAL) return '参加許可制';
  if (policy === JOIN_POLICY_CLOSED) return '参加禁止';
  return '自由参加';
}

/** UNIX 秒をブラウザのローカル TZ に依存せず JST (+09:00) 表記へ整形する */
export function formatJstDateTime(unixSec: number, padDate = true): string {
  const d = new Date((unixSec + 9 * 3600) * 1000);
  const rawMonth = String(d.getUTCMonth() + 1);
  const rawDay = String(d.getUTCDate());
  const month = padDate ? rawMonth.padStart(2, '0') : rawMonth;
  const day = padDate ? rawDay.padStart(2, '0') : rawDay;
  const hh = String(d.getUTCHours()).padStart(2, '0');
  const mi = String(d.getUTCMinutes()).padStart(2, '0');
  return `${month}/${day} ${hh}:${mi} JST`;
}
