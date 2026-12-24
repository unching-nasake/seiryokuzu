import { SaveNotice, useFieldError } from './SaveNotice';
import {
  computeEffectiveApBounds,
  DEFAULT_POINT_AP_DISTRIBUTION_COST,
  DEFAULT_POINT_AP_DISTRIBUTION_TICKS,
  DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
} from '../../shared/protocol';
import { formatPointsShort } from '../../shared/pointFormat';
import { DEFAULT_AP_CONFIG, DEFAULT_GAME_RULES, fallbackNum, numVal, parseNumInput } from './adminConfig';
import type { AdminRulesTabProps } from './AdminRulesTab';

export function AdminApSettings({
  busy,
  apConfig,
  setApConfig,
  gameRules,
  setGameRules,
  onSaveApConfig: handleSaveApConfig,
}: Pick<
  AdminRulesTabProps,
  'busy' | 'apConfig' | 'setApConfig' | 'gameRules' | 'setGameRules' | 'onSaveApConfig'
>) {
  const fieldError = useFieldError();
  return (
    <section class="admin-card">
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
            <h2>AP設定</h2>
          </div>
          <button
            type="button"
            class="btn btn-sm"
            onClick={() => {
              setApConfig({ ...DEFAULT_AP_CONFIG });
              setGameRules((prev) => ({
                ...prev,
                point_ap_distribution_cost: DEFAULT_GAME_RULES.point_ap_distribution_cost,
                point_ap_distribution_ticks: DEFAULT_GAME_RULES.point_ap_distribution_ticks,
                point_ap_grant_cooldown_ticks: DEFAULT_GAME_RULES.point_ap_grant_cooldown_ticks,
              }));
            }}
          >
            標準設定に戻す
          </button>
        </div>

        <form onSubmit={handleSaveApConfig}>
          <div class="admin-grid">
            <div>
              <div class="form-field">
                <label htmlFor="rule-initial_ap">初期AP（0〜AP上限 / 標準: 100 / 新規登録・リセット時）</label>
                <input
                  {...fieldError('initial_ap')}
                  id="rule-initial_ap"
                  type="number"
                  class="input"
                  min={0}
                  max={apConfig.max_ap}
                  value={numVal(apConfig.initial_ap)}
                  onInput={(e) =>
                    setApConfig((prev) => ({
                      ...prev,
                      initial_ap: parseNumInput((e.target as HTMLInputElement).value),
                    }))
                  }
                  onBlur={() =>
                    setApConfig((prev) => ({
                      ...prev,
                      initial_ap: Math.max(0, fallbackNum(prev.initial_ap, 0)),
                    }))
                  }
                />
              </div>
              <div class="form-field">
                <label htmlFor="rule-max_ap">AP上限（1〜10000）</label>
                <input
                  {...fieldError('max_ap')}
                  id="rule-max_ap"
                  type="number"
                  class="input"
                  min={1}
                  max={10000}
                  value={numVal(apConfig.max_ap)}
                  onInput={(e) =>
                    setApConfig((prev) => ({
                      ...prev,
                      max_ap: parseNumInput((e.target as HTMLInputElement).value),
                    }))
                  }
                  onBlur={() =>
                    setApConfig((prev) => ({
                      ...prev,
                      max_ap: Math.max(1, fallbackNum(prev.max_ap, 1)),
                    }))
                  }
                />
              </div>
              <div class="form-field">
                <div>毎Tick補充のランダム範囲</div>
                <div style={{ display: 'grid', gridTemplateColumns: 'repeat(2, minmax(0, 1fr))', gap: '8px' }}>
                  <div>
                    <label htmlFor="rule-refill_min">最小補充AP</label>
                    <input
                      {...fieldError('refill_min')}
                      id="rule-refill_min"
                      type="number"
                      class="input"
                      min={0}
                      max={apConfig.max_ap}
                      value={numVal(apConfig.refill_min)}
                      onInput={(e) =>
                        setApConfig((prev) => ({
                          ...prev,
                          refill_min: parseNumInput((e.target as HTMLInputElement).value),
                        }))
                      }
                      onBlur={() =>
                        setApConfig((prev) => ({
                          ...prev,
                          refill_min: Math.max(0, fallbackNum(prev.refill_min, 0)),
                        }))
                      }
                    />
                  </div>
                  <div>
                    <label htmlFor="rule-refill_max">最大補充AP</label>
                    <input
                      {...fieldError('refill_max')}
                      id="rule-refill_max"
                      type="number"
                      class="input"
                      min={0}
                      max={apConfig.max_ap}
                      value={numVal(apConfig.refill_max)}
                      onInput={(e) =>
                        setApConfig((prev) => ({
                          ...prev,
                          refill_max: parseNumInput((e.target as HTMLInputElement).value),
                        }))
                      }
                      onBlur={() =>
                        setApConfig((prev) => ({
                          ...prev,
                          refill_max: Math.max(0, fallbackNum(prev.refill_max, 0)),
                        }))
                      }
                    />
                  </div>
                </div>
                <div class="field-hint">
                  各Tick進行時に補充されます（Tick間隔はルール設定で変更）
                </div>
              </div>
            </div>

            <div>
              <div class="form-field">
                <label htmlFor="rule-endgame_threshold_pct">終盤APブースト発動ライン（残り%: 0〜100 / 0で無効 / 標準: 20%）</label>
                <input
                  {...fieldError('endgame_threshold_pct')}
                  id="rule-endgame_threshold_pct"
                  type="number"
                  class="input"
                  min={0}
                  max={100}
                  value={numVal(apConfig.endgame_threshold_pct)}
                  onInput={(e) =>
                    setApConfig((prev) => ({
                      ...prev,
                      endgame_threshold_pct: parseNumInput(
                        (e.target as HTMLInputElement).value
                      ),
                    }))
                  }
                  onBlur={() =>
                    setApConfig((prev) => ({
                      ...prev,
                      endgame_threshold_pct: Math.max(
                        0,
                        Math.min(100, Math.round(fallbackNum(prev.endgame_threshold_pct, 20)))
                      ),
                    }))
                  }
                />
              </div>
              <div class="form-field">
                <label htmlFor="rule-endgame_ap_multiplier">終盤APブースト倍率（補充量倍率: 1.0〜10.0倍 / 標準: 2.0倍）</label>
                <input
                  {...fieldError('endgame_ap_multiplier')}
                  id="rule-endgame_ap_multiplier"
                  type="number"
                  class="input"
                  min={1.0}
                  max={10.0}
                  step="any"
                  value={numVal(apConfig.endgame_ap_multiplier)}
                  onInput={(e) =>
                    setApConfig((prev) => ({
                      ...prev,
                      endgame_ap_multiplier: parseNumInput(
                        (e.target as HTMLInputElement).value
                      ),
                    }))
                  }
                  onBlur={() =>
                    setApConfig((prev) => ({
                      ...prev,
                      endgame_ap_multiplier: Math.max(
                        1.0,
                        Math.min(10.0, fallbackNum(prev.endgame_ap_multiplier, 2.0))
                      ),
                    }))
                  }
                />
                {(() => {
                  const maxAp = Math.max(1, Math.round(fallbackNum(apConfig.max_ap, DEFAULT_AP_CONFIG.max_ap)));
                  const refillMin = Math.min(
                    maxAp,
                    Math.max(0, Math.round(fallbackNum(apConfig.refill_min, DEFAULT_AP_CONFIG.refill_min)))
                  );
                  const refillMax = Math.min(
                    maxAp,
                    Math.max(refillMin, Math.round(fallbackNum(apConfig.refill_max, DEFAULT_AP_CONFIG.refill_max)))
                  );
                  const thresholdPct = Math.max(
                    0,
                    Math.min(100, Math.round(fallbackNum(apConfig.endgame_threshold_pct, 20)))
                  );
                  const mult = fallbackNum(apConfig.endgame_ap_multiplier, 2.0);
                  const bounds = computeEffectiveApBounds(
                    {
                      initial_ap: fallbackNum(apConfig.initial_ap, 30),
                      max_ap: maxAp,
                      refill_min: refillMin,
                      refill_max: refillMax,
                      endgame_threshold_pct: thresholdPct,
                      endgame_ap_multiplier: mult,
                    },
                    true
                  );
                  return (
                    <div class="field-hint">
                      {bounds.boostApplied ? (
                        <>
                          発動中: 補充{' '}
                          <strong>
                            {bounds.refillMin}〜{bounds.refillMax}
                          </strong>{' '}
                          AP（AP上限 {bounds.maxAp} AP は変更なし）
                        </>
                      ) : (
                        <>
                          ブースト無効: 補充{' '}
                          <strong>
                            {bounds.refillMin}〜{bounds.refillMax}
                          </strong>{' '}
                          AP（AP上限 {bounds.maxAp} AP）
                        </>
                      )}
                    </div>
                  );
                })()}
              </div>
              <div class="form-field">
                <label htmlFor="rule-point_ap_distribution_cost">
                  APチャージの費用（1〜1000000000 / 標準: {DEFAULT_POINT_AP_DISTRIBUTION_COST.toLocaleString()} ({formatPointsShort(DEFAULT_POINT_AP_DISTRIBUTION_COST)})）
                </label>
                <input
                  {...fieldError('point_ap_distribution_cost')}
                  id="rule-point_ap_distribution_cost"
                  type="number"
                  class="input"
                  min={1}
                  max={1000000000}
                  value={numVal(gameRules.point_ap_distribution_cost ?? DEFAULT_POINT_AP_DISTRIBUTION_COST)}
                  onInput={(e) =>
                    setGameRules((prev) => ({
                      ...prev,
                      point_ap_distribution_cost: parseNumInput((e.target as HTMLInputElement).value),
                    }))
                  }
                  onBlur={() =>
                    setGameRules((prev) => ({
                      ...prev,
                      point_ap_distribution_cost: Math.max(
                        1,
                        Math.min(
                          1000000000,
                          fallbackNum(
                            prev.point_ap_distribution_cost ?? DEFAULT_POINT_AP_DISTRIBUTION_COST,
                            DEFAULT_POINT_AP_DISTRIBUTION_COST
                          )
                        )
                      ),
                    }))
                  }
                />
              </div>
              <div class="form-field">
                <label htmlFor="rule-point_ap_distribution_ticks">
                  APチャージの配布Tick数（1〜1000 Tick / 標準: {DEFAULT_POINT_AP_DISTRIBUTION_TICKS}）
                </label>
                <input
                  {...fieldError('point_ap_distribution_ticks')}
                  id="rule-point_ap_distribution_ticks"
                  type="number"
                  class="input"
                  min={1}
                  max={1000}
                  value={numVal(gameRules.point_ap_distribution_ticks ?? DEFAULT_POINT_AP_DISTRIBUTION_TICKS)}
                  onInput={(e) =>
                    setGameRules((prev) => ({
                      ...prev,
                      point_ap_distribution_ticks: parseNumInput((e.target as HTMLInputElement).value),
                    }))
                  }
                  onBlur={() =>
                    setGameRules((prev) => ({
                      ...prev,
                      point_ap_distribution_ticks: Math.max(
                        1,
                        Math.min(
                          1000,
                          fallbackNum(
                            prev.point_ap_distribution_ticks ?? DEFAULT_POINT_AP_DISTRIBUTION_TICKS,
                            DEFAULT_POINT_AP_DISTRIBUTION_TICKS
                          )
                        )
                      ),
                    }))
                  }
                />
              </div>
              <div class="form-field">
                <label htmlFor="rule-point_ap_grant_cooldown_ticks">
                  APチャージクールダウン（0〜1000 Tick / 標準: {DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS}）
                </label>
                <input
                  {...fieldError('point_ap_grant_cooldown_ticks')}
                  id="rule-point_ap_grant_cooldown_ticks"
                  type="number"
                  class="input"
                  min={0}
                  max={1000}
                  value={numVal(gameRules.point_ap_grant_cooldown_ticks ?? DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS)}
                  onInput={(e) =>
                    setGameRules((prev) => ({
                      ...prev,
                      point_ap_grant_cooldown_ticks: parseNumInput((e.target as HTMLInputElement).value),
                    }))
                  }
                  onBlur={() =>
                    setGameRules((prev) => ({
                      ...prev,
                      point_ap_grant_cooldown_ticks: Math.max(
                        0,
                        Math.min(
                          1000,
                          fallbackNum(
                            prev.point_ap_grant_cooldown_ticks ?? DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
                            DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS
                          )
                        )
                      ),
                    }))
                  }
                />
              </div>
            </div>
          </div>

        <button
          type="submit"
          class="btn btn-primary"
          style={{ marginTop: '8px' }}
          disabled={busy}
        >
          {busy ? '保存中...' : 'AP設定を保存して反映する'}
        </button>
        <SaveNotice target="ap" />
      </form>
    </section>
  );
}
