import { SaveNotice, useFieldError } from './SaveNotice';
import { useRef } from 'preact/hooks';
import { applyAttackDiscount } from '../../shared/encirclement';
import { DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT, MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT } from '../../shared/protocol';
import { DEFAULT_COST_CONFIG, DEFAULT_GAME_RULES, fallbackNum, numVal, parseNumInput } from './adminConfig';
import type { AdminRulesTabProps } from './AdminRulesTab';

export function AdminCostSettings({
  busy,
  costConfig,
  setCostConfig,
  gameRules,
  onSaveCostConfig: handleSaveCostConfig,
}: Pick<AdminRulesTabProps, 'busy' | 'costConfig' | 'setCostConfig' | 'gameRules' | 'onSaveCostConfig'>) {
  // 無効化→再有効化時に直前の入力値を復元するための保持参照
  const lastEncirclementDiscountPctRef = useRef<number>(
    costConfig.encirclement_attack_discount_pct > 0
      ? costConfig.encirclement_attack_discount_pct
      : DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT
  );
  const curEncirclementDiscountPct = fallbackNum(
    costConfig.encirclement_attack_discount_pct,
    DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT
  );
  if (curEncirclementDiscountPct > 0) {
    lastEncirclementDiscountPctRef.current = curEncirclementDiscountPct;
  }
  const encirclementBonusEnabled = curEncirclementDiscountPct > 0;

  const curEncirclementCaptureTicks = fallbackNum(gameRules.encirclement_capture_ticks, DEFAULT_GAME_RULES.encirclement_capture_ticks);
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
          <h2>コスト設定</h2>
          <div class="field-hint">
            基本消費APと、中核マスからの距離に応じたコスト増加を調整できます。
          </div>
        </div>
        <button
          type="button"
          class="btn btn-sm"
          onClick={() => setCostConfig({ ...DEFAULT_COST_CONFIG })}
        >
          標準設定に戻す
        </button>
      </div>

      <form onSubmit={handleSaveCostConfig}>
        <div class="admin-grid">
          <div>
            <div class="form-field">
              <label htmlFor="rule-claim_cost">塗り基本コスト（AP）</label>
              <input
                {...fieldError('claim_cost')}
                id="rule-claim_cost"
                type="number"
                class="input"
                min={1}
                max={50}
                value={numVal(costConfig.claim_cost)}
                onInput={(e) =>
                  setCostConfig((prev) => ({
                    ...prev,
                    claim_cost: parseNumInput((e.target as HTMLInputElement).value),
                  }))
                }
                onBlur={() =>
                  setCostConfig((prev) => ({
                    ...prev,
                    claim_cost: Math.max(1, fallbackNum(prev.claim_cost, 1)),
                  }))
                }
              />
            </div>
            <div class="form-field">
              <label htmlFor="rule-reinforce_cost">重ね塗り基本コスト（AP）</label>
              <input
                {...fieldError('reinforce_cost')}
                id="rule-reinforce_cost"
                type="number"
                class="input"
                min={1}
                max={50}
                value={numVal(costConfig.reinforce_cost)}
                onInput={(e) =>
                  setCostConfig((prev) => ({
                    ...prev,
                    reinforce_cost: parseNumInput((e.target as HTMLInputElement).value),
                  }))
                }
                onBlur={() =>
                  setCostConfig((prev) => ({
                    ...prev,
                    reinforce_cost: Math.max(1, fallbackNum(prev.reinforce_cost, 1)),
                  }))
                }
              />
            </div>
            <div class="form-field">
              <label htmlFor="rule-enemy_normal_multiplier">敵地（占領地）塗りコスト倍率（塗り基本コストに対する倍率 / 標準: 1.0倍）</label>
              <input
                {...fieldError('enemy_normal_multiplier')}
                id="rule-enemy_normal_multiplier"
                type="number"
                class="input"
                min={0.1}
                max={50}
                step="any"
                value={numVal(costConfig.enemy_normal_multiplier)}
                onInput={(e) =>
                  setCostConfig((prev) => ({
                    ...prev,
                    enemy_normal_multiplier: parseNumInput((e.target as HTMLInputElement).value),
                  }))
                }
                onBlur={() =>
                  setCostConfig((prev) => ({
                    ...prev,
                    enemy_normal_multiplier: Math.max(
                      0.1,
                      fallbackNum(prev.enemy_normal_multiplier, 1.0)
                    ),
                  }))
                }
              />
            </div>
            <div class="form-field">
              <label htmlFor="rule-enemy_core_multiplier">敵地中核塗りコスト倍率（塗り基本コストに対する倍率 / 標準: 1.5倍）</label>
              <input
                {...fieldError('enemy_core_multiplier')}
                id="rule-enemy_core_multiplier"
                type="number"
                class="input"
                min={0.1}
                max={50}
                step="any"
                value={numVal(costConfig.enemy_core_multiplier)}
                onInput={(e) =>
                  setCostConfig((prev) => ({
                    ...prev,
                    enemy_core_multiplier: parseNumInput((e.target as HTMLInputElement).value),
                  }))
                }
                onBlur={() =>
                  setCostConfig((prev) => ({
                    ...prev,
                    enemy_core_multiplier: Math.max(
                      0.1,
                      fallbackNum(prev.enemy_core_multiplier, DEFAULT_COST_CONFIG.enemy_core_multiplier)
                    ),
                  }))
                }
              />
            </div>
          </div>

          <div>
            <div class="form-field">
              <label htmlFor="rule-core_distance_threshold">中核距離 適用開始閾値（標準: 15マス / チェビシェフ距離）</label>
              <input
                {...fieldError('core_distance_threshold')}
                id="rule-core_distance_threshold"
                type="number"
                class="input"
                min={0}
                max={500}
                value={numVal(costConfig.core_distance_threshold)}
                onInput={(e) =>
                  setCostConfig((prev) => ({
                    ...prev,
                    core_distance_threshold: parseNumInput((e.target as HTMLInputElement).value),
                  }))
                }
                onBlur={() =>
                  setCostConfig((prev) => ({
                    ...prev,
                    core_distance_threshold: Math.max(
                      0,
                      fallbackNum(prev.core_distance_threshold, 15)
                    ),
                  }))
                }
              />
            </div>
            <div class="form-field">
              <label htmlFor="rule-core_distance_step">中核距離 ステップ（何マス超過ごとに増加するか / 標準: 10マス）</label>
              <input
                {...fieldError('core_distance_step')}
                id="rule-core_distance_step"
                type="number"
                class="input"
                min={1}
                max={500}
                value={numVal(costConfig.core_distance_step)}
                onInput={(e) =>
                  setCostConfig((prev) => ({
                    ...prev,
                    core_distance_step: parseNumInput((e.target as HTMLInputElement).value),
                  }))
                }
                onBlur={() =>
                  setCostConfig((prev) => ({
                    ...prev,
                    core_distance_step: Math.max(
                      1,
                      fallbackNum(prev.core_distance_step, 10)
                    ),
                  }))
                }
              />
            </div>
            <div class="form-field">
              <label htmlFor="rule-core_distance_rate">中核距離 コスト増加数（1ステップごとの加算AP / 標準: +1 AP、0で無効）</label>
              <input
                {...fieldError('core_distance_rate')}
                id="rule-core_distance_rate"
                type="number"
                class="input"
                min={0}
                max={10}
                step={1}
                value={numVal(costConfig.core_distance_rate)}
                onInput={(e) =>
                  setCostConfig((prev) => ({
                    ...prev,
                    core_distance_rate: parseNumInput((e.target as HTMLInputElement).value),
                  }))
                }
                onBlur={() =>
                  setCostConfig((prev) => ({
                    ...prev,
                    core_distance_rate: Math.min(
                      10,
                      Math.max(0, Math.round(fallbackNum(prev.core_distance_rate, 1)))
                    ),
                  }))
                }
              />
              <div class="field-hint">
                計算式: 対象コスト + ceil(max(0, 中核距離 -{' '}
                {fallbackNum(costConfig.core_distance_threshold, 15)}) ÷{' '}
                {Math.max(1, fallbackNum(costConfig.core_distance_step, 10))}) ×{' '}
                {Math.max(0, Math.round(fallbackNum(costConfig.core_distance_rate, 1)))} AP（空き地・敵地奪取のみ）
                <br />
                例: 中核距離25マス={''}
                <strong>
                  {Math.max(
                    1,
                    fallbackNum(costConfig.claim_cost, 1) +
                      Math.ceil(
                        Math.max(0, 25 - fallbackNum(costConfig.core_distance_threshold, 15)) /
                          Math.max(1, fallbackNum(costConfig.core_distance_step, 10))
                      ) *
                        Math.max(0, Math.round(fallbackNum(costConfig.core_distance_rate, 1)))
                  )}{' '}
                  AP
                </strong>
                {' ／ '}距離45マス={''}
                <strong>
                  {Math.max(
                    1,
                    fallbackNum(costConfig.claim_cost, 1) +
                      Math.ceil(
                        Math.max(0, 45 - fallbackNum(costConfig.core_distance_threshold, 15)) /
                          Math.max(1, fallbackNum(costConfig.core_distance_step, 10))
                      ) *
                        Math.max(0, Math.round(fallbackNum(costConfig.core_distance_rate, 1)))
                  )}{' '}
                  AP
                </strong>
              </div>
            </div>
          </div>
          <div class="admin-grid-2" style={{ marginTop: '8px' }}>
            <div class="field">
              <label
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  gap: '6px',
                  cursor: 'pointer',
                }}
              >
                <input
                  type="checkbox"
                  checked={encirclementBonusEnabled}
                  onChange={(e) => {
                    const checked = (e.target as HTMLInputElement).checked;
                    setCostConfig((prev) => ({
                      ...prev,
                      encirclement_attack_discount_pct: checked
                        ? Math.min(
                            MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
                            Math.max(
                              1,
                              Math.round(lastEncirclementDiscountPctRef.current || DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT)
                            )
                          )
                        : 0,
                    }));
                  }}
                />
                <span>包囲攻撃ボーナスを有効にする</span>
              </label>
              {encirclementBonusEnabled && (
                <div style={{ marginTop: '6px' }}>
                  <label htmlFor="rule-encirclement_attack_discount_pct">
                    割引率 (%) (1〜{MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT} / 標準:{' '}
                    {DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT})
                  </label>
                  <input
                    {...fieldError('encirclement_attack_discount_pct')}
                    id="rule-encirclement_attack_discount_pct"
                    type="number"
                    class="input"
                    min={1}
                    max={MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT}
                    step={1}
                    value={numVal(
                      costConfig.encirclement_attack_discount_pct
                    )}
                    onInput={(e) =>
                      setCostConfig((prev) => ({
                        ...prev,
                        encirclement_attack_discount_pct: parseNumInput(
                          (e.target as HTMLInputElement).value
                        ),
                      }))
                    }
                    onBlur={() =>
                      setCostConfig((prev) => ({
                        ...prev,
                        encirclement_attack_discount_pct: Math.min(
                          MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
                          Math.max(
                            1,
                            Math.round(
                              fallbackNum(
                                prev.encirclement_attack_discount_pct,
                                DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT
                              )
                            )
                          )
                        ),
                      }))
                    }
                  />
                </div>
              )}
              <div class="field-hint">
                包囲判定中の敵占領地クラスタへの攻撃コスト軽減（最小 1 AP・複数選択・自動塗り時は対象マスのAP合計に適用）。
                {!encirclementBonusEnabled ? (
                  <strong> 無効</strong>
                ) : curEncirclementCaptureTicks > 1 ? (
                  <>
                    {' '}
                    包囲 1 Tick 後から最大 <strong>-{curEncirclementDiscountPct}%</strong> まで段階的に増加（{curEncirclementCaptureTicks} Tick 陥落設定では 1 Tick 後 -{Math.round(curEncirclementDiscountPct / (curEncirclementCaptureTicks - 1))}% 〜 {curEncirclementCaptureTicks - 1} Tick 後 -{curEncirclementDiscountPct}%）。例: 最大時 通常10 AP →{' '}
                    <strong>
                      {applyAttackDiscount(10, curEncirclementDiscountPct)} AP
                    </strong>
                  </>
                ) : curEncirclementCaptureTicks === 1 ? (
                  <>
                    {' '}
                    1 Tick で即陥落する設定のため、段階割引は発動前に陥落します。
                  </>
                ) : (
                  <>
                    {' '}
                    包囲陥落無効時は一律 <strong>-{curEncirclementDiscountPct}%</strong> を適用。例: 通常10 AP →{' '}
                    <strong>
                      {applyAttackDiscount(10, curEncirclementDiscountPct)} AP
                    </strong>
                  </>
                )}
              </div>
            </div>
          </div>
        </div>

        <button
          type="submit"
          class="btn btn-primary"
          style={{ marginTop: '8px' }}
          disabled={busy}
        >
          {busy ? '保存中...' : 'コスト設定を保存して反映する'}
        </button>
        <SaveNotice target="cost" />
      </form>
    </section>
  );
}
