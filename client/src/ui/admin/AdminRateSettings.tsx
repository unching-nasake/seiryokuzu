import { SaveNotice, useFieldError } from './SaveNotice';
import { DEFAULT_PAINT_BURST, DEFAULT_PAINT_MAX_PER_SEC, DEFAULT_RECOLOR_BURST, DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC, DEFAULT_RECOLOR_MAX_PER_SEC, DEFAULT_RECOLOR_PENALTY_THRESHOLD, DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES, fallbackNum, MAX_ACTION_RATE_LIMIT, numVal, parseNumInput } from './adminConfig';
import type { AdminRulesTabProps } from './AdminRulesTab';

export function AdminRateSettings({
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
          <h2>操作レート制限（塗り・マス色変更）</h2>
        </div>
        <button
          type="button"
          class="btn btn-sm"
          onClick={() =>
            setGameRules((prev) => ({
              ...prev,
              paint_max_per_sec: DEFAULT_PAINT_MAX_PER_SEC,
              paint_burst: DEFAULT_PAINT_BURST,
              recolor_max_per_sec: DEFAULT_RECOLOR_MAX_PER_SEC,
              recolor_burst: DEFAULT_RECOLOR_BURST,
              recolor_penalty_threshold: DEFAULT_RECOLOR_PENALTY_THRESHOLD,
              recolor_penalty_window_minutes: DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES,
              recolor_global_max_per_sec: DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC,
            }))
          }
        >
          標準設定に戻す
        </button>
      </div>

      <form onSubmit={(e) => void handleSaveRulesConfig(e, 'recolor')}>
        <div class="admin-grid">
          <div class="form-field">
            <label>
              通常塗り上限（1〜{MAX_ACTION_RATE_LIMIT} 回/秒 / 標準: {DEFAULT_PAINT_MAX_PER_SEC} 回/秒）
            </label>
            <input
              {...fieldError('paint_max_per_sec')}
              type="number"
              class="input"
              min={1}
              max={MAX_ACTION_RATE_LIMIT}
              value={numVal(gameRules.paint_max_per_sec)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  paint_max_per_sec: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  paint_max_per_sec: Math.min(
                    MAX_ACTION_RATE_LIMIT,
                    Math.max(
                      1,
                      fallbackNum(
                        prev.paint_max_per_sec,
                        DEFAULT_PAINT_MAX_PER_SEC
                      )
                    )
                  ),
                }))
              }
            />
            <div class="field-hint">
              ユーザーごとの通常塗り・色指定塗りの秒間補充レートです。
            </div>
          </div>
          <div class="form-field">
            <label>
              通常塗りバースト上限（1〜{MAX_ACTION_RATE_LIMIT} 回 / 標準: {DEFAULT_PAINT_BURST} 回）
            </label>
            <input
              {...fieldError('paint_burst')}
              type="number"
              class="input"
              min={1}
              max={MAX_ACTION_RATE_LIMIT}
              value={numVal(gameRules.paint_burst)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  paint_burst: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  paint_burst: Math.min(
                    MAX_ACTION_RATE_LIMIT,
                    Math.max(
                      1,
                      fallbackNum(prev.paint_burst, DEFAULT_PAINT_BURST)
                    )
                  ),
                }))
              }
            />
            <div class="field-hint">
              通常塗りで短時間に連続許可するトークン上限（バースト）です。
            </div>
          </div>
          <div class="form-field">
            <label>
              マス色変更上限（1〜{MAX_ACTION_RATE_LIMIT} 回/秒 / 標準: {DEFAULT_RECOLOR_MAX_PER_SEC} 回/秒）
            </label>
            <input
              {...fieldError('recolor_max_per_sec')}
              type="number"
              class="input"
              min={1}
              max={MAX_ACTION_RATE_LIMIT}
              value={numVal(gameRules.recolor_max_per_sec)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_max_per_sec: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_max_per_sec: Math.min(
                    MAX_ACTION_RATE_LIMIT,
                    Math.max(
                      1,
                      fallbackNum(
                        prev.recolor_max_per_sec,
                        DEFAULT_RECOLOR_MAX_PER_SEC
                      )
                    )
                  ),
                }))
              }
            />
            <div class="field-hint">
              ユーザーごとの通常時マス色変更の秒間補充レートです。
            </div>
          </div>
          <div class="form-field">
            <label>
              マス色変更バースト上限（1〜{MAX_ACTION_RATE_LIMIT} 回 / 標準: {DEFAULT_RECOLOR_BURST} 回）
            </label>
            <input
              {...fieldError('recolor_burst')}
              type="number"
              class="input"
              min={1}
              max={MAX_ACTION_RATE_LIMIT}
              value={numVal(gameRules.recolor_burst)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_burst: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_burst: Math.min(
                    MAX_ACTION_RATE_LIMIT,
                    Math.max(
                      1,
                      fallbackNum(
                        prev.recolor_burst,
                        DEFAULT_RECOLOR_BURST
                      )
                    )
                  ),
                }))
              }
            />
            <div class="field-hint">
              マス色変更で短時間に連続許可するトークン上限（バースト）です。
            </div>
          </div>
          <div class="form-field">
            <label>
              制限強化しきい値（0〜100000 回 / 標準: {DEFAULT_RECOLOR_PENALTY_THRESHOLD} 回 / 0で無効）
            </label>
            <input
              {...fieldError('recolor_penalty_threshold')}
              type="number"
              class="input"
              min={0}
              max={100000}
              value={numVal(
                gameRules.recolor_penalty_threshold
              )}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_penalty_threshold: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_penalty_threshold: Math.min(
                    100000,
                    Math.max(
                      0,
                      fallbackNum(
                        prev.recolor_penalty_threshold,
                        DEFAULT_RECOLOR_PENALTY_THRESHOLD
                      )
                    )
                  ),
                }))
              }
            />
            <div class="field-hint">
              カウント対象時間内にこの回数へ達したユーザーのみ、5 分間「毎秒 1 回（バースト 2）」へ強化します。
            </div>
          </div>
          <div class="form-field">
            <label>
              カウント対象時間（1〜1440 分 / 標準: {DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES} 分）
            </label>
            <input
              {...fieldError('recolor_penalty_window_minutes')}
              type="number"
              class="input"
              min={1}
              max={1440}
              value={numVal(
                gameRules.recolor_penalty_window_minutes
              )}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_penalty_window_minutes: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_penalty_window_minutes: Math.min(
                    1440,
                    Math.max(
                      1,
                      fallbackNum(
                        prev.recolor_penalty_window_minutes,
                        DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES
                      )
                    )
                  ),
                }))
              }
            />
            <div class="field-hint">
              しきい値到達を判定する集計時間窓です。対象時間を超えて通常利用したユーザーはカウントがリセットされます。
            </div>
          </div>
          <div class="form-field">
            <label>
              サーバー全体上限（0〜1000 回/秒 / 標準: {DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC} 回/秒 / 0で無制限）
            </label>
            <input
              {...fieldError('recolor_global_max_per_sec')}
              type="number"
              class="input"
              min={0}
              max={1000}
              value={numVal(
                gameRules.recolor_global_max_per_sec
              )}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_global_max_per_sec: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  recolor_global_max_per_sec: Math.min(
                    1000,
                    Math.max(
                      0,
                      fallbackNum(
                        prev.recolor_global_max_per_sec,
                        DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC
                      )
                    )
                  ),
                }))
              }
            />
            <div class="field-hint">
              全ユーザーのマス色変更を合算した秒間上限です。多数ユーザーによる同時色変更時の配信・ロック負荷を抑制します。
            </div>
          </div>
        </div>
        <button
          type="submit"
          class="btn btn-primary"
          style={{ marginTop: '8px' }}
          disabled={busy}
        >
          {busy ? '保存中...' : '操作レート設定を保存して反映する'}
        </button>
        <SaveNotice target="recolor" />
      </form>
    </section>
  );
}
