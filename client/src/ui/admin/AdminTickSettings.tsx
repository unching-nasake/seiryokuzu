import { SaveNotice, useFieldError } from './SaveNotice';
import { useEffect, useState } from 'preact/hooks';
import {
  DEFAULT_GAME_RULES,
  calcMaxTicksFromEndDateTime,
  fallbackNum,
  formatJstDateTimeLocal,
  numVal,
  parseNumInput,
  previewSeason,
} from './adminConfig';
import type { AdminRulesTabProps } from './AdminRulesTab';

type MaxTicksMode = 'count' | 'datetime';

export function AdminTickSettings({
  busy,
  gameRules,
  setGameRules,
  onSaveRulesConfig: handleSaveRulesConfig,
}: Pick<AdminRulesTabProps, 'busy' | 'gameRules' | 'setGameRules' | 'onSaveRulesConfig'>) {
  const [maxTicksMode, setMaxTicksMode] = useState<MaxTicksMode>('count');
  const [endDateTimeInput, setEndDateTimeInput] = useState<string>('');

  const tickInterval = Math.max(1, fallbackNum(gameRules.tick_interval_minutes, DEFAULT_GAME_RULES.tick_interval_minutes));
  const preview = previewSeason({ ...gameRules, tick_interval_minutes: tickInterval });
  const startMs = preview?.from ?? null;

  // 日時指定モード中に下書きの開始日時やTick間隔が変わった場合も、同じ下書きから終了Tick数を再計算する
  useEffect(() => {
    if (maxTicksMode !== 'datetime' || !endDateTimeInput) return;
    if (startMs === null) return;
    const calc = calcMaxTicksFromEndDateTime(startMs, endDateTimeInput, tickInterval);
    setGameRules((prev) => {
      const nextTicks = calc ?? NaN;
      if (Object.is(prev.max_ticks, nextTicks)) return prev;
      return { ...prev, max_ticks: nextTicks };
    });
  }, [maxTicksMode, endDateTimeInput, startMs, tickInterval, setGameRules]);

  const formatJstLabel = (ms: number) => formatJstDateTimeLocal(ms).replace('T', ' ');

  const applyIntervalChange = (nextInterval: number) => {
    setGameRules((prev) => {
      const next = { ...prev, tick_interval_minutes: nextInterval };
      if (maxTicksMode === 'datetime' && startMs !== null && Number.isFinite(nextInterval) && nextInterval >= 1) {
        const calc = calcMaxTicksFromEndDateTime(startMs, endDateTimeInput, nextInterval);
        if (calc !== null) {
          next.max_ticks = calc;
        }
      }
      return next;
    });
  };

  const switchMode = (mode: MaxTicksMode) => {
    setMaxTicksMode(mode);
    if (mode === 'datetime' && startMs !== null) {
      const curTicks = Math.max(1, fallbackNum(gameRules.max_ticks, preview?.maxTicks ?? 1440));
      if (curTicks !== gameRules.max_ticks) {
        setGameRules((prev) => ({ ...prev, max_ticks: curTicks }));
      }
      setEndDateTimeInput(formatJstDateTimeLocal(startMs + curTicks * tickInterval * 60000));
    }
  };

  const estimatedEndMs =
    startMs !== null && Number.isFinite(gameRules.max_ticks) && gameRules.max_ticks >= 1
      ? startMs + gameRules.max_ticks * tickInterval * 60000
      : null;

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
              previewSeason({ ...gameRules, tick_interval_minutes: DEFAULT_GAME_RULES.tick_interval_minutes })?.maxTicks ?? gameRules.max_ticks;
            setGameRules((prev) => ({
              ...prev,
              tick_interval_minutes: DEFAULT_GAME_RULES.tick_interval_minutes,
              max_ticks: defaultMaxTicks,
            }));
            if (maxTicksMode === 'datetime' && startMs !== null) {
              setEndDateTimeInput(formatJstDateTimeLocal(startMs + defaultMaxTicks * DEFAULT_GAME_RULES.tick_interval_minutes * 60000));
            }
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
                    setEndDateTimeInput(val);
                    const ticks = startMs === null ? null : calcMaxTicksFromEndDateTime(startMs, val, tickInterval);
                    setGameRules((prev) => ({ ...prev, max_ticks: ticks ?? NaN }));
                  }}
                />
                <p class="field-hint">
                  {startMs === null
                    ? 'シーズン開始日時を確定すると終了Tick数を計算できます。'
                    : !endDateTimeInput || !Number.isFinite(gameRules.max_ticks)
                      ? '終了日時を入力してください。'
                      : gameRules.max_ticks === 0
                        ? `開始日時（${formatJstLabel(startMs)} JST）より後の日時を指定してください。`
                        : `算出された終了Tick数: ${gameRules.max_ticks.toLocaleString('ja-JP')} Tick（開始 ${formatJstLabel(startMs)} JST・Tick間隔 ${tickInterval}分で計算）`}
                </p>
              </>
            )}
            {preview && estimatedEndMs !== null && estimatedEndMs > preview.end && (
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
          disabled={busy || (maxTicksMode === 'datetime' && (!endDateTimeInput || startMs === null))}
        >
          {busy ? '保存中...' : 'Tick設定を保存して反映する'}
        </button>
        <SaveNotice target="tick" />
      </form>
    </section>
  );
}
