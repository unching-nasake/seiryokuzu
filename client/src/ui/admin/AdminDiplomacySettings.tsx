import { SaveNotice, useFieldError } from './SaveNotice';
import { DEFAULT_GAME_RULES, SECESSION_FIELDS, fallbackNum, numVal, parseNumInput } from './adminConfig';
import type { AdminRulesTabProps } from './AdminRulesTab';

export function AdminDiplomacySettings({
  busy,
  gameRules,
  setGameRules,
  onSaveRulesConfig: handleSaveRulesConfig,
}: Pick<AdminRulesTabProps, 'busy' | 'gameRules' | 'setGameRules' | 'onSaveRulesConfig'>) {
  const fieldError = useFieldError();
  return (
    <section class="admin-card" style={{ marginTop: '18px' }}>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          flexWrap: 'wrap',
          gap: '10px',
          marginBottom: '12px',
        }}
      >
        <div>
          <h2>外交・勢力設定</h2>
        </div>
        <button
          type="button"
          class="btn btn-sm"
          onClick={() =>
            setGameRules((prev) => ({
              ...prev,
              faction_max_members: DEFAULT_GAME_RULES.faction_max_members,
              alliance_max_members: DEFAULT_GAME_RULES.alliance_max_members,
              alliance_rejoin_cooldown_ticks: 0,
              ceasefire_alliance_ban_ticks: DEFAULT_GAME_RULES.ceasefire_alliance_ban_ticks,
              protectorate_point_tribute_pct: DEFAULT_GAME_RULES.protectorate_point_tribute_pct,
              protectorate_max_subjects: DEFAULT_GAME_RULES.protectorate_max_subjects,
              protectorate_suzerain_rank_limit: DEFAULT_GAME_RULES.protectorate_suzerain_rank_limit,
              protectorate_rejoin_cooldown_ticks: DEFAULT_GAME_RULES.protectorate_rejoin_cooldown_ticks,
              ceasefire_proposal_ticks: DEFAULT_GAME_RULES.ceasefire_proposal_ticks,
              ceasefire_grace_ticks: DEFAULT_GAME_RULES.ceasefire_grace_ticks,
              ceasefire_expiry_cooldown_ticks: DEFAULT_GAME_RULES.ceasefire_expiry_cooldown_ticks,
              ceasefire_duration_ticks: DEFAULT_GAME_RULES.ceasefire_duration_ticks,
              faction_protection_ticks: DEFAULT_GAME_RULES.faction_protection_ticks,
              faction_create_cooldown_ticks: DEFAULT_GAME_RULES.faction_create_cooldown_ticks,
              secession_min_cluster: DEFAULT_GAME_RULES.secession_min_cluster,
              secession_ap_cost: DEFAULT_GAME_RULES.secession_ap_cost,
              secession_min_ticks: DEFAULT_GAME_RULES.secession_min_ticks,
              secession_territory_min_pct: DEFAULT_GAME_RULES.secession_territory_min_pct,
              secession_territory_max_pct: DEFAULT_GAME_RULES.secession_territory_max_pct,
            }))
          }
        >
          標準設定に戻す
        </button>
      </div>

      <form onSubmit={(e) => void handleSaveRulesConfig(e, 'diplomacy')}>
        <div class="admin-grid">
          {([
            ['faction_max_members', '勢力の人数上限（人）', 65535, '勢力主を含む人数。0で無制限。上限を下げても既存メンバーは残ります。'],
            ['alliance_max_members', '同盟の加盟上限（勢力数）', 65535, '盟主を含む勢力数。0で無制限。既存の加盟勢力は維持されます。'],
            ['ceasefire_alliance_ban_ticks', '停戦による同盟加入禁止期間（Tick / 標準100）', 1000, '0で新規提案を無効化。提案時の期間だけ発効後の設立・加入を禁止します。'],
            ['alliance_rejoin_cooldown_ticks', '自主脱退・盟主による解散後の待機期間（Tick）', 1000, '0で待機なし。解散時は盟主勢力だけが対象です。待機中は同盟の設立・加盟ができません。'],
            ['protectorate_point_tribute_pct', '保護国の純利益移転割合（% / 標準 50）', 90, '決算ごとに保護国の純利益（中核産出 − 占領地維持費）が正のとき指定割合（端数切捨）を宗主国へ移転します。0で移転なし。'],
            ['protectorate_max_subjects', '保護国の最大保有数（勢力数 / 0で制限なし）', 50, '1つの宗主国が同時に持てる保護国の上限数。0で無制限。上限を下げても既存の保護国は維持されます。'],
            ['protectorate_suzerain_rank_limit', '保護国を持てる順位上限（上位勢力数 / 標準 5 / 0で制限なし）', 1000, '新規に保護国関係を締結できる宗主国のランキング上限。0で制限なし。圏外に落ちても既存の保護国は維持されます。'],
            ['protectorate_rejoin_cooldown_ticks', '保護国解除後の再締結待機期間（Tick / 標準 100）', 1000, '0で待機なし。解除を行った勢力に適用されます。'],
            ['ceasefire_proposal_ticks', '停戦提案の有効期限（Tick / 標準 20）', 1000, '期限までに承認されなければ自動失効します。', 1],
            ['ceasefire_grace_ticks', '停戦発効猶予（Tick / 標準 10）', 1000, '受付期限から発効までの期間です。早く承認しても発効は早まりません。', 0],
            ['ceasefire_expiry_cooldown_ticks', '自動失効後の再提案制限（Tick / 標準 0）', 1000, '個別・一括とも失効時の設定を提案元だけに適用します。0で以後の失効分は制限なし。すでに始まった制限の期限は変わりません。', 0],
          ] as const).map(([key, label, max, hint, min = 0]) => <div class="form-field" key={key}>
            <label htmlFor={key}>{label}</label>
            <input {...fieldError(key)} id={key} type="number" class="input" min={min} max={max} value={numVal(gameRules[key] ?? DEFAULT_GAME_RULES[key] ?? 0)}
              onInput={e => {
                const value = parseNumInput(e.currentTarget.value);
                setGameRules(prev => ({ ...prev, [key]: value }));
              }} />
            <div class="field-hint">{hint}</div>
          </div>)}
          <div class="form-field">
            <label>停戦期間（0〜1000 Tick / 標準: 20 Tick / 0で停戦期間なし）</label>
            <input
              {...fieldError('ceasefire_duration_ticks')}
              type="number"
              class="input"
              min={0}
              max={1000}
              value={numVal(gameRules.ceasefire_duration_ticks)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  ceasefire_duration_ticks: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  ceasefire_duration_ticks: Math.max(
                    0,
                    fallbackNum(prev.ceasefire_duration_ticks, DEFAULT_GAME_RULES.ceasefire_duration_ticks)
                  ),
                }))
              }
            />
            <div class="field-hint">
              停戦発効後、指定 Tick 数の間は双方とも攻撃・再宣戦ができなくなります（変更後に発効する停戦から適用）。
            </div>
          </div>
          <div class="form-field">
            <label>勢力設立後の保護期間（0〜1000 Tick / 標準: 20 Tick / 0で保護期間なし）</label>
            <input
              {...fieldError('faction_protection_ticks')}
              type="number"
              class="input"
              min={0}
              max={1000}
              value={numVal(gameRules.faction_protection_ticks)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  faction_protection_ticks: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  faction_protection_ticks: Math.max(
                    0,
                    fallbackNum(prev.faction_protection_ticks, DEFAULT_GAME_RULES.faction_protection_ticks)
                  ),
                }))
              }
            />
            <div class="field-hint">
              勢力設立後、指定 Tick 数の間は他勢力から攻撃されなくなります。自勢力から開戦した場合や同盟戦に参戦した場合は、防衛側での参戦も含めて保護が即時終了します（変更後に設立される勢力から適用）。
            </div>
          </div>
          <div class="form-field">
            <label>勢力設立インターバル（0〜1000 Tick / 標準: 20 Tick / 0でなし）</label>
            <input
              {...fieldError('faction_create_cooldown_ticks')}
              type="number"
              class="input"
              min={0}
              max={1000}
              value={numVal(gameRules.faction_create_cooldown_ticks)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  faction_create_cooldown_ticks: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  faction_create_cooldown_ticks: Math.min(
                    1000,
                    Math.max(0, fallbackNum(prev.faction_create_cooldown_ticks, DEFAULT_GAME_RULES.faction_create_cooldown_ticks))
                  ),
                }))
              }
            />
            <div class="field-hint">
              勢力設立・分離独立の実行後、指定 Tick 数の間は次の勢力設立・分離独立ができなくなります（短縮または 0 に変更した場合は既存の残りインターバルにも即座に反映されます）。
            </div>
          </div>
          {SECESSION_FIELDS.map(({ key, label, max }) => (
            <div class="form-field" key={key}>
              <label htmlFor={key}>{label}（0〜{max} / 標準 {DEFAULT_GAME_RULES[key]}）</label>
              <input
                {...fieldError(key)}
                id={key}
                type="number"
                class="input"
                min={0}
                max={max}
                value={numVal(gameRules[key])}
                onInput={(e) => {
                  const value = parseNumInput(e.currentTarget.value);
                  setGameRules((prev) => ({ ...prev, [key]: value }));
                }}
                onBlur={() => setGameRules((prev) => ({
                  ...prev,
                  [key]: Math.min(max, Math.max(0, fallbackNum(prev[key], DEFAULT_GAME_RULES[key]))),
                }))}
              />
              <div class="field-hint">
                {key === 'secession_min_cluster' && '自分の塗り記録のうち、縦・横・斜めでつながる最大の塊で判定します。'}
                {key === 'secession_ap_cost' && '独立が成立したときに消費します。'}
                {key === 'secession_min_ticks' && '再加入すると0 Tickから数え直します。'}
                0でこの条件を無効にします。
              </div>
            </div>
          ))}
          <div class="form-field">
            <label>分離独立の持ち出し割合のランダム範囲（最小 〜 最大 % / 1〜100% / 標準: 25〜75%）</label>
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
              <input
                {...fieldError('secession_territory_min_pct')}
                type="number"
                class="input"
                min={1}
                max={100}
                aria-label="分離独立の持ち出し最小割合(%)"
                value={numVal(gameRules.secession_territory_min_pct)}
                onInput={(e) =>
                  setGameRules((prev) => ({
                    ...prev,
                    secession_territory_min_pct: parseNumInput(
                      (e.target as HTMLInputElement).value
                    ),
                  }))
                }
                onBlur={() =>
                  setGameRules((prev) => ({
                    ...prev,
                    secession_territory_min_pct: Math.min(
                      100,
                      Math.max(1, fallbackNum(prev.secession_territory_min_pct, DEFAULT_GAME_RULES.secession_territory_min_pct))
                    ),
                  }))
                }
              />
              <span>〜</span>
              <input
                {...fieldError('secession_territory_max_pct')}
                type="number"
                class="input"
                min={1}
                max={100}
                aria-label="分離独立の持ち出し最大割合(%)"
                value={numVal(gameRules.secession_territory_max_pct)}
                onInput={(e) =>
                  setGameRules((prev) => ({
                    ...prev,
                    secession_territory_max_pct: parseNumInput(
                      (e.target as HTMLInputElement).value
                    ),
                  }))
                }
                onBlur={() =>
                  setGameRules((prev) => ({
                    ...prev,
                    secession_territory_max_pct: Math.min(
                      100,
                      Math.max(1, fallbackNum(prev.secession_territory_max_pct, DEFAULT_GAME_RULES.secession_territory_max_pct))
                    ),
                  }))
                }
              />
              <span>%</span>
            </div>
            <div class="field-hint">
              分離独立時に元勢力からランダムに持ち出す記録マスの割合範囲です（最小 ≦ 最大、同値で固定割合）。100% に設定しても元勢力へ最低 1 領土・1 中核は必ず残ります。
            </div>
          </div>
        </div>
        <button
          type="submit"
          class="btn btn-primary"
          style={{ marginTop: '8px' }}
          disabled={busy}
        >
          {busy ? '保存中...' : '外交・勢力設定を保存して反映する'}
        </button>
        <SaveNotice target="diplomacy" />
      </form>
    </section>
  );
}
