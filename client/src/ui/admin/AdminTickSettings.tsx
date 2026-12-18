import { SaveNotice, useFieldError } from './SaveNotice';
import { useEffect, useState } from 'preact/hooks';
import {
  DEFAULT_GAME_RULES,
  tickSchedule,
  tickEndMs,
  ticksForEnd,
  fallbackNum,
  formatJstDateTimeLocal,
  numVal,
  parseNumInput,
} from './adminConfig';
import type { AdminRulesTabProps } from './AdminRulesTab';

type MaxTicksMode = 'count' | 'datetime';

export function AdminTickSettings({
  status,
  busy,
  gameRules,
  setGameRules,
  onSaveRulesConfig: handleSaveRulesConfig,
}: Pick<AdminRulesTabProps, 'status' | 'busy' | 'gameRules' | 'setGameRules' | 'onSaveRulesConfig'>) {
  const [maxTicksMode, setMaxTicksMode] = useState<MaxTicksMode>('count');
  // 日時を編集するまでは、自然終了で丸めた表示から保存済み上限を逆算しない。
  const [input, setInput] = useState<string | null>(null);
  const tickInterval = Math.max(1, fallbackNum(gameRules.tick_interval_minutes, DEFAULT_GAME_RULES.tick_interval_minutes));
  const preview = tickSchedule({ ...gameRules, tick_interval_minutes: tickInterval }, status);
  const estimatedEndMs = preview && tickEndMs(preview, gameRules.max_ticks);
  const endDateTimeInput = input ?? (estimatedEndMs === null ? '' : formatJstDateTimeLocal(estimatedEndMs));
  const calculated = preview && input !== null ? ticksForEnd(preview, input) : null;

  useEffect(() => {
    if (maxTicksMode !== 'datetime' || input === null) return;
    const ticks = calculated ?? NaN;
    setGameRules(prev => Object.is(prev.max_ticks, ticks) ? prev : { ...prev, max_ticks: ticks });
  }, [maxTicksMode, input, calculated, setGameRules]);

  const formatJstLabel = (ms: number) => formatJstDateTimeLocal(ms).replace('T', ' ');

  const applyIntervalChange = (nextInterval: number) => {
    if (maxTicksMode === 'datetime' && endDateTimeInput) setInput(endDateTimeInput);
    setGameRules(prev => ({ ...prev, tick_interval_minutes: nextInterval }));
  };

  const switchMode = (mode: MaxTicksMode) => {
    setInput(null);
    setMaxTicksMode(mode);
  };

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
          <h2>Tick設定</h2>
        </div>
        <button
          type="button"
          class="btn btn-sm"
          onClick={() => {
            const defaultMaxTicks =
              tickSchedule({ ...gameRules, tick_interval_minutes: DEFAULT_GAME_RULES.tick_interval_minutes }, status)?.maxTicks ?? gameRules.max_ticks;
            setGameRules((prev) => ({
              ...prev,
              tick_interval_minutes: DEFAULT_GAME_RULES.tick_interval_minutes,
              max_ticks: defaultMaxTicks,
            }));
            setInput(null);
          }}
        >
          標準設定に戻す
        </button>
      </div>

      <form onSubmit={(e) => void handleSaveRulesConfig(e, 'tick')}>
        <div class="admin-grid">
          <div class="form-field">
            <label>Tick 間隔（分単位: 1〜1440 / 標準: {DEFAULT_GAME_RULES.tick_interval_minutes}分）</label>
            <div class="size-selector" style={{ marginBottom: '6px' }}>
              {[1, 5, 10, 15, 30, 60].map((mins) => (
                <button
                  key={mins}
                  type="button"
                  class={`size-pill ${gameRules.tick_interval_minutes === mins ? 'active' : ''}`}
                  onClick={() => applyIntervalChange(mins)}
                >
                  {mins}分
                </button>
              ))}
            </div>
            <input
              {...fieldError('tick_interval_minutes')}
              type="number"
              class="input"
              min={1}
              max={1440}
              value={numVal(gameRules.tick_interval_minutes)}
              onInput={(e) => applyIntervalChange(parseNumInput((e.target as HTMLInputElement).value))}
              onBlur={() =>
                applyIntervalChange(Math.max(1, fallbackNum(gameRules.tick_interval_minutes, DEFAULT_GAME_RULES.tick_interval_minutes)))
              }
            />
          </div>

          <div class="form-field">
            <label>終了Tick数（1〜100000）</label>
            <div class="size-selector" style={{ marginBottom: '6px' }}>
              <button
                type="button"
                class={`size-pill ${maxTicksMode === 'count' ? 'active' : ''}`}
                onClick={() => switchMode('count')}
              >
                数値指定
              </button>
              <button
                type="button"
                class={`size-pill ${maxTicksMode === 'datetime' ? 'active' : ''}`}
                onClick={() => switchMode('datetime')}
              >
                日時指定
              </button>
            </div>

            {maxTicksMode === 'count' ? (
              <>
                <input
                  {...fieldError('max_ticks')}
                  type="number"
                  class="input"
                  min={1}
                  max={100000}
                  value={numVal(gameRules.max_ticks)}
                  onInput={(e) =>
                    setGameRules((prev) => ({
                      ...prev,
                      max_ticks: parseNumInput((e.target as HTMLInputElement).value),
                    }))
                  }
                  onBlur={() =>
                    setGameRules((prev) => ({
                      ...prev,
                      max_ticks: Math.min(
                        100000,
                        Math.max(1, fallbackNum(prev.max_ticks, preview?.maxTicks ?? 1440))
                      ),
                    }))
                  }
                />
                {estimatedEndMs !== null && (
                  <p class="field-hint">
                    推定終了日時（JST）: {formatJstLabel(estimatedEndMs)}（Tick間隔 {tickInterval}分で計算）
                  </p>
                )}
              </>
            ) : (
              <>
                <input
                  {...fieldError('max_ticks')}
                  type="datetime-local"
                  required
                  class="input"
                  value={endDateTimeInput}
                  onInput={(e) => {
                    const val = (e.target as HTMLInputElement).value;
                    setInput(val);
                    const ticks = preview && ticksForEnd(preview, val);
                    setGameRules((prev) => ({ ...prev, max_ticks: ticks ?? NaN }));
                  }}
                />
                <p class="field-hint">
                  {!preview || !Number.isFinite(gameRules.max_ticks)
                    ? '終了日時を入力してください。'
                    : gameRules.max_ticks === 0 || estimatedEndMs === null
                      ? '盤面生成後の予定枠を指定してください。'
                      : `算出された終了Tick数: ${gameRules.max_ticks.toLocaleString('ja-JP')} Tick（終了予定 ${formatJstLabel(estimatedEndMs)} JST）`}
                </p>
              </>
            )}
            {preview && estimatedEndMs !== null && estimatedEndMs === preview.end && (
              <p class="field-hint" role="status">
                JST自動判定では、終了Tick数に達していなくても暦上の終了日時（{formatJstLabel(preview.end)} JST）に凍結されます。
              </p>
            )}
          </div>
        </div>
        <button
          type="submit"
          class="btn btn-primary"
          style={{ marginTop: '8px' }}
          disabled={busy || (maxTicksMode === 'datetime' && (!endDateTimeInput || !preview))}
        >
          {busy ? '保存中...' : 'Tick設定を保存して反映する'}
        </button>
        <SaveNotice target="tick" />
      </form>
    </section>
  );
}
