import { SaveNotice, useFieldError } from './SaveNotice';
import { PHASE_LABELS } from '../appHelpers';
import { RefObject } from 'preact';
import { Dispatch, StateUpdater } from 'preact/hooks';
import { DbBackupInfo, DbBackupsResponse } from '../../shared/api';
import {
  AdminStatus,
  DEFAULT_GAME_TITLE,
  GameRulesConfig,
  MAX_GAME_TITLE_LEN,
  MapSizeLimits,
  SeasonPhase,
} from '../../shared/protocol';
import {
  formatJstDateTime,
  formatLakeAreaSetting,
  previewSeason,
  countLimitToSliderValue,
  numVal,
  sliderValueToCountLimit,
} from './adminConfig';

export interface AdminMapTabProps {
  status: AdminStatus;
  busy: boolean;
  boardWidth: number;
  boardHeight: number;
  sizeLimits: MapSizeLimits[];
  activeLimit: MapSizeLimits;
  landRatioPct: number;
  continentRatioPct: number;
  maxIslandCount: number | null;
  maxLakeCount: number | null;
  maxLakeAreaPct: number;
  onChangeMaxLakeAreaPct: (value: number) => void;
  seedInput: string;
  previewCanvasRef: RefObject<HTMLCanvasElement>;
  actualLandPct: string;
  previewError: string | null;
  previewCleared: boolean;
  onReloadPreview: () => void;
  phaseControl: {
    modeKey: 'auto' | SeasonPhase;
    shortLabel: string;
    detailText: string;
  };
  gameRules: GameRulesConfig;
  setGameRules: Dispatch<StateUpdater<GameRulesConfig>>;
  gameTitleInput: string;
  onChangeGameTitleInput: (value: string) => void;
  onSaveGameTitle: (e: Event) => void | Promise<void>;
  dbBackupsInfo: DbBackupsResponse | null;
  dbBackupsLoading: boolean;
  dbBackupsError: string | null;
  dbBackupRotationWarning: string | null;
  dbBackupCanRetryRotation: boolean;
  onApplyDefaults: () => void;
  onSelectSize: (width: number, height: number) => void;
  onChangeLandRatioPct: (value: number) => void;
  onChangeContinentRatioPct: (value: number) => void;
  onChangeMaxIslandCount: (value: number | null) => void;
  onChangeMaxLakeCount: (value: number | null) => void;
  onChangeSeedInput: (value: string) => void;
  onRegenerate: (e: Event) => void | Promise<void>;
  onPhase: (phase: 'preparation' | 'active' | 'frozen' | 'auto') => void | Promise<void>;
  onTick: () => void | Promise<void>;
  onCaptureTimelapse: () => void | Promise<void>;
  onSaveScheduleRules: (e: Event) => void | Promise<void>;
  onLoadDbBackups: () => void | Promise<void>;
  onCreateDbBackup: () => void | Promise<void>;
  onRotateDbBackups: () => void | Promise<void>;
}

function CountLimitSlider({ name, min, max, value, onChange, hint }: {
  name: '島' | '湖';
  min: number;
  max: number;
  value: number | null;
  onChange: (value: number | null) => void;
  hint: string;
}) {
  const text = value === null ? '制限なし' : value === 0 ? '0 個（湖なし）' : `最大 ${value} 個`;
  return (
    <div class="form-field">
      <label for={`count-limit-${name}`}>
        {name}の数の上限 <strong>{text}</strong>（範囲 {min}〜{max}・制限なし）
      </label>
      <input
        id={`count-limit-${name}`}
        type="range"
        class="slider"
        min={min}
        max={max + 1}
        value={countLimitToSliderValue(value, min, max)}
        aria-valuetext={text}
        onInput={(e) => onChange(sliderValueToCountLimit(e.currentTarget.valueAsNumber, min, max))}
      />
      <div class="field-hint">{hint}</div>
    </div>
  );
}

export function AdminMapTab({
  status,
  busy,
  boardWidth,
  boardHeight,
  sizeLimits,
  activeLimit,
  landRatioPct,
  continentRatioPct,
  maxIslandCount,
  maxLakeCount,
  maxLakeAreaPct,
  onChangeMaxLakeAreaPct,
  seedInput,
  previewCanvasRef,
  actualLandPct,
  previewError,
  previewCleared,
  onReloadPreview,
  phaseControl,
  gameRules,
  setGameRules,
  gameTitleInput,
  onChangeGameTitleInput,
  onSaveGameTitle,
  dbBackupsInfo,
  dbBackupsLoading,
  dbBackupsError,
  dbBackupRotationWarning,
  dbBackupCanRetryRotation,
  onApplyDefaults,
  onSelectSize,
  onChangeLandRatioPct,
  onChangeContinentRatioPct,
  onChangeMaxIslandCount,
  onChangeMaxLakeCount,
  onChangeSeedInput,
  onRegenerate,
  onPhase,
  onTick,
  onCaptureTimelapse,
  onSaveScheduleRules,
  onLoadDbBackups,
  onCreateDbBackup,
  onRotateDbBackups,
}: AdminMapTabProps) {
  const minIslandLimit = activeLimit.min_island_count_limit ?? 1;
  const maxIslandLimit = activeLimit.max_island_count_limit ?? 30;
  const maxLakeLimit = activeLimit.max_lake_count_limit ?? 30;
  const currentMapW = status.map_params.width;
  const currentMapH = status.map_params.height;
  const preview = previewSeason({ ...gameRules, tick_interval_minutes: status.game_rules?.tick_interval_minutes ?? 5 });
  const dateLabel = (ms: number) => new Date(ms + 9 * 3600000).toISOString().slice(0, 16).replace('T', ' ');
  const origin = String(gameRules.season_origin_month);

  const fieldError = useFieldError();
  return (
    <div class="admin-grid">
      {/* 左: マップ再生成設定（データ削除あり） */}
      <section class="admin-card">
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            marginBottom: '12px',
          }}
        >
          <h2>マップ再生成設定</h2>
          <button type="button" class="btn btn-sm" onClick={onApplyDefaults}>
            標準設定に戻す
          </button>
        </div>

        <form onSubmit={onRegenerate}>
          <div class="form-field">
            <label>マップサイズ（デフォルト: 250×250）</label>
            <div class="size-selector">
              {sizeLimits.map((lim) => {
                const limW = lim.width;
                const limH = lim.height;
                const isActive = boardWidth === limW && boardHeight === limH;
                const suffix =
                  limW === 250 && limH === 250
                    ? ' (標準)'
                    : limW > limH
                      ? ' (横長)'
                      : '';
                return (
                  <button
                    key={`${limW}x${limH}`}
                    type="button"
                    class={`size-pill ${isActive ? 'active' : ''}`}
                    title={`横${limW} × 縦${limH}`}
                    onClick={() => onSelectSize(limW, limH)}
                  >
                    {limW}×{limH}
                    {suffix}
                  </button>
                );
              })}
            </div>
            <div class="field-hint">
              選択中: 横{boardWidth} × 縦{boardHeight} / 範囲: 陸地 {activeLimit.min_land_ratio_pct}%〜
              {activeLimit.max_land_ratio_pct}% / 大陸割合{' '}
              {activeLimit.min_continent_ratio_pct}%〜{activeLimit.max_continent_ratio_pct}%
              （大陸は1つ固定）
            </div>
          </div>

          <div class="form-field">
            <label>
              陸地の割合: <strong>{landRatioPct}%</strong>（範囲:{' '}
              {activeLimit.min_land_ratio_pct}%〜{activeLimit.max_land_ratio_pct}%）
            </label>
            <input
              type="range"
              class="slider"
              min={activeLimit.min_land_ratio_pct}
              max={activeLimit.max_land_ratio_pct}
              value={landRatioPct}
              onInput={(e) => onChangeLandRatioPct(Number((e.target as HTMLInputElement).value))}
            />
          </div>

          <div class="form-field">
            <label>
              全陸地に対する大陸の割合: <strong>{continentRatioPct}%</strong>（範囲:{' '}
              {activeLimit.min_continent_ratio_pct}%〜{activeLimit.max_continent_ratio_pct}%）
            </label>
            <input
              type="range"
              class="slider"
              min={activeLimit.min_continent_ratio_pct}
              max={activeLimit.max_continent_ratio_pct}
              value={continentRatioPct}
              onInput={(e) =>
                onChangeContinentRatioPct(Number((e.target as HTMLInputElement).value))
              }
            />
            <div class="field-hint">
              {continentRatioPct >= 100
                ? '島は生成されません（大陸1つのみ）'
                : maxIslandCount === null
                  ? `残り ${100 - continentRatioPct}% が島々（島数はランダム・最小1マス）`
                  : maxIslandCount === 1
                    ? `残り ${100 - continentRatioPct}% が島（最大 1 個）`
                    : `残り ${100 - continentRatioPct}% が島々（最大 ${maxIslandCount} 個・最小1マス）`}
            </div>
          </div>

          {continentRatioPct < 100 && (
            <CountLimitSlider
              name="島"
              min={minIslandLimit}
              max={maxIslandLimit}
              value={maxIslandCount}
              onChange={onChangeMaxIslandCount}
              hint={
                maxIslandCount === null
                  ? '右端で「制限なし」：島数はサイズ・面積に応じてランダムに決定されます'
                  : maxIslandCount === 1
                    ? continentRatioPct < 50
                      ? '島は 1 個のみ生成されます（大陸より小さいサイズに制限されるため、実測の陸地割合は目標より低くなります）'
                      : '島は 1 個のみ生成されます（大陸より小さいサイズに収まります）'
                    : `1〜${maxIslandCount} 個の範囲でランダムに生成されます（右端で制限なし）`
              }
            />
          )}

          <CountLimitSlider
            name="湖"
            min={0}
            max={maxLakeLimit}
            value={maxLakeCount}
            onChange={onChangeMaxLakeCount}
            hint="左端の0で湖なし、右端で制限なし。湖の数は上限の範囲内でランダムに決まります。"
          />

          <div class="form-field">
            <label for="lake-area">湖1つの最大面積（囲む陸塊に対する割合） <strong>{maxLakeAreaPct}%</strong></label>
            <input
              id="lake-area"
              type="range"
              class="slider"
              min={1}
              max={20}
              step={1}
              value={maxLakeAreaPct}
              onInput={(e) => onChangeMaxLakeAreaPct(Number(e.currentTarget.value))}
            />
            <div class="field-hint">
              次回のマップ生成に使う設定です。既存の地形には適用されません。
              1〜20%（標準5%）。湖を埋めた陸塊の面積を基準に、水マス数の上限を小数点以下切り捨てで決めます。
            </div>
            <div class="field-hint">
              保存済みの生成設定　{formatLakeAreaSetting(status.map_params.max_lake_area_pct)}
            </div>
          </div>

          <div class="form-field">
            <label>シード値（空欄にすると毎回ランダムな配置・形状で生成）</label>
            <input
              class="input"
              placeholder="空欄 = ランダム生成"
              value={seedInput}
              onInput={(e) => onChangeSeedInput((e.target as HTMLInputElement).value)}
            />
          </div>

          <div class="admin-alert admin-alert-warn">
            <div><strong>削除されるもの</strong>　現在の地形・全アカウント・全セッション・全勢力・領土・戦争状態・行動ログ・今期のタイムラプス</div>
            <div><strong>残るもの</strong>　過去のシーズンのタイムラプス</div>
            <div>全クライアントに即時反映されます。</div>
            {status.user_count === 0 && (
              <strong>登録アカウントが0件のため、RESETの確認入力なしで直ちに実行します。</strong>
            )}
          </div>

          <button
            type="submit"
            class="btn btn-danger"
            style={{ width: '100%', padding: '10px' }}
            disabled={busy}
          >
            {busy ? '生成中...' : 'データを削除してマップを再生成する'}
          </button>
        </form>
      </section>

      {/* 右: 現在のマッププレビュー & シーズン制御 */}
      <section class="admin-card">
        <h2 style={{ marginBottom: '10px' }}>稼働中のマップ。入力中の設定は反映されません</h2>
        <div class="preview-wrap">
          <canvas
            ref={previewCanvasRef}
            class="preview-canvas"
            style={{
              aspectRatio: `${currentMapW} / ${currentMapH}`,
              display: previewCleared || previewError ? 'none' : undefined,
            }}
          />
          {previewError && (
            <div class="hint" style={{ padding: '16px', textAlign: 'center' }}>
              <div style={{ marginBottom: '8px', color: 'var(--danger, #e05252)' }}>
                {previewError}
              </div>
              <button
                type="button"
                class="btn-secondary"
                disabled={busy}
                onClick={onReloadPreview}
              >
                プレビューを再取得
              </button>
            </div>
          )}
        </div>
        <div class="preview-meta">
          <div>
            サイズ: <strong>{currentMapW}×{currentMapH}</strong>
          </div>
          <div>
            大陸サイズ割合: 全陸地の <strong>{status.map_params.continent_ratio_pct}%</strong>
            （
            {status.map_params.continent_ratio_pct >= 100
              ? '島なし'
              : status.map_params.max_island_count != null
                ? `島々 ${100 - status.map_params.continent_ratio_pct}%・最大${status.map_params.max_island_count}個`
                : `島々 ${100 - status.map_params.continent_ratio_pct}%・数ランダム（制限なし）`}
            ）
          </div>
          <div>
            湖の数の上限{' '}
            <strong>
              {status.map_params.max_lake_count == null
                ? '制限なし'
                : `${status.map_params.max_lake_count}個`}
            </strong>
          </div>
          <div>
            陸地割合: 目標 <strong>{status.map_params.land_ratio_pct}%</strong>（実測{' '}
            <strong>{actualLandPct}%</strong>）
          </div>
          <div>
            シード: <code>{status.map_params.seed}</code>
          </div>
        </div>

        <div class="section-title" style={{ marginTop: '18px' }}>
          シーズンフェーズ・ティック操作
        </div>
        <div class="admin-phase-mode">
          <div>
            現在のフェーズ: <strong>{PHASE_LABELS[status.phase] ?? status.phase}</strong>
          </div>
          <div>
            制御方法: <strong>{phaseControl.detailText}</strong>
          </div>
        </div>
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', marginBottom: '10px' }}>
          <button
            class={`btn btn-sm ${phaseControl.modeKey === 'preparation' ? 'phase-btn-active' : ''}`}
            disabled={busy}
            onClick={() => void onPhase('preparation')}
          >
            準備に切替（予定時刻に自動開幕）
          </button>
          <button
            class={`btn btn-primary btn-sm ${phaseControl.modeKey === 'active' ? 'phase-btn-active' : ''}`}
            disabled={busy}
            onClick={() => void onPhase('active')}
          >
            開催に固定
          </button>
          <button
            class={`btn btn-gold btn-sm ${phaseControl.modeKey === 'frozen' ? 'phase-btn-active' : ''}`}
            disabled={busy}
            onClick={() => void onPhase('frozen')}
          >
            凍結に固定
          </button>
          <button
            class={`btn btn-sm ${phaseControl.modeKey === 'auto' ? 'phase-btn-active' : ''}`}
            disabled={busy}
            onClick={() => void onPhase('auto')}
          >
            日程どおりに戻す
          </button>
        </div>
        <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
          <button
            class="btn"
            disabled={busy || status.phase !== 'active'}
            title={status.phase !== 'active' ? '開催フェーズ中のみ実行できます' : undefined}
            onClick={() => void onTick()}
          >
            ターンティックを即時実行
          </button>
          <button
            class="btn btn-sm"
            disabled={busy}
            onClick={() => void onCaptureTimelapse()}
          >
            タイムラプスを今すぐ記録
          </button>
        </div>
      </section>

      {/* シーズン設定 */}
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
            <h2>シーズン設定</h2>
          </div>
          <button
            type="button"
            class="btn btn-sm"
            onClick={() =>
              setGameRules((prev) => ({
                ...prev,
                season_months: 1,
                timelapse_retention: 0,
                season_start_day: 1,
                season_start_hour: 0,
                season_start_minute: 0,
              }))
            }
          >
            標準設定に戻す
          </button>
        </div>

        <form onSubmit={(e) => void onSaveScheduleRules(e)}>
          <div class="form-field">
            <label for="season-origin">起点年月（シーズン #1）</label>
            <input {...fieldError('season_origin_month')} id="season-origin" type="month" required class="input" min="1000-01" max="9999-12"
              value={origin.slice(0, 4) + '-' + origin.slice(4)}
              onInput={(e) => setGameRules({ ...gameRules, season_origin_month: Number(e.currentTarget.value.replace('-', '')) })} />
          </div>
          <div class="admin-grid">
            <div class="form-field">
              <label for="season-months">1シーズンの期間（か月）</label>
              <input {...fieldError('season_months')} id="season-months" class="input" type="number" required min={1}
                value={numVal(gameRules.season_months)}
                onInput={(e) => setGameRules({ ...gameRules, season_months: e.currentTarget.valueAsNumber })} />
            </div>
            <div class="form-field">
              <label for="season-day">開幕日（該当日がない月は月末）</label>
              <input {...fieldError('season_start_day')} id="season-day" class="input" type="number" required min={1} max={31}
                value={numVal(gameRules.season_start_day)}
                onInput={(e) => setGameRules({ ...gameRules, season_start_day: e.currentTarget.valueAsNumber })} />
            </div>
            <div class="form-field">
              <label for="season-time">開幕時刻（JST）</label>
              <input {...fieldError('season_start_hour', 'season_start_minute')} id="season-time" class="input" type="time" required
                value={[gameRules.season_start_hour, gameRules.season_start_minute].map(n => String(n).padStart(2, '0')).join(':')}
                onInput={(e) => {
                  const [hour, minute] = e.currentTarget.value.split(':').map(Number);
                  setGameRules({ ...gameRules, season_start_hour: hour, season_start_minute: minute });
                }} />
            </div>
          </div>
          <div class="form-field">
            <fieldset>
              <legend>タイムラプス保存数</legend>
              <label>
                <input type="radio" name="retention" checked={gameRules.timelapse_retention === 0}
                  onChange={() => setGameRules({ ...gameRules, timelapse_retention: 0 })} />
                全シーズンを保存
              </label>
              <label>
                <input type="radio" name="retention" checked={gameRules.timelapse_retention !== 0}
                  onChange={() => setGameRules({ ...gameRules, timelapse_retention: 12 })} />
                終了済みの直近分を保存
              </label>
              {gameRules.timelapse_retention !== 0 && (
                <label>過去 <input {...fieldError('timelapse_retention')} aria-label="保存する過去シーズン数" class="input" type="number"
                  style={{ width: '100px' }} min={1} required value={numVal(gameRules.timelapse_retention)}
                  onInput={(e) => setGameRules({ ...gameRules, timelapse_retention: e.currentTarget.valueAsNumber || NaN })} /> シーズン</label>
              )}
              <div class="field-hint">現在のシーズンは常に保存されます。上限を超えた過去分は削除されます。</div>
            </fieldset>
            {preview && (
              <div class="field-hint" aria-live="polite">
                <strong>日程プレビュー（JST） · シーズン #{preview.number}</strong><br />
                開幕　{dateLabel(preview.from)}<br />
                開催終了　{dateLabel(preview.end)}<br />
                次回準備開始　{dateLabel(preview.prep)}<br />
                次回開幕　{dateLabel(preview.next)}<br />
                最大Tick数　{preview.maxTicks.toLocaleString('ja-JP')}（保存済みのTick間隔で計算）
              </div>
            )}
            {(phaseControl.modeKey === 'active' || phaseControl.modeKey === 'frozen') && (
              <div class="field-hint" style={{ color: '#fcd34d' }}>
                ※ 現在「{phaseControl.modeKey === 'active' ? '開催' : '凍結'}フェーズ」に手動固定されているため、指定時刻になっても自動遷移しません。スケジュール通りに進行させるには「日程どおりに戻す」または「準備に切替」を選択してください。
              </div>
            )}
            {phaseControl.modeKey === 'preparation' && (
              <div class="field-hint" style={{ color: '#a7f3d0' }}>
                ※ 現在「準備フェーズ」中です。指定の開幕時刻（現在予定:{' '}
                {status.prep_auto_start_at ? formatJstDateTime(status.prep_auto_start_at) : '算出中'}
                ）になると自動で「開催フェーズ」へ移行します（スケジュール変更保存時は次回開幕時刻も再計算されます）。
              </div>
            )}
          </div>
          <button
            type="submit"
            class="btn btn-primary"
            style={{ marginTop: '8px' }}
            disabled={busy}
          >
            {busy ? '保存中...' : 'シーズン設定を保存して反映する'}
          </button>
          <SaveNotice target="schedule" />
        </form>
      </section>

      {/* データベースバックアップ */}
      <section class="admin-card">
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            marginBottom: '12px',
          }}
        >
          <h2>ゲームタイトル設定</h2>
          <button
            type="button"
            class="btn btn-sm"
            disabled={busy}
            onClick={() => onChangeGameTitleInput(DEFAULT_GAME_TITLE)}
          >
            デフォルト（{DEFAULT_GAME_TITLE}）に戻す
          </button>
        </div>
        <form onSubmit={onSaveGameTitle}>
          <div class="form-field">
            <label htmlFor="game-title">
              ゲームタイトル（最大 {MAX_GAME_TITLE_LEN} 文字 / 現在{' '}
              {Array.from(gameTitleInput.trim()).length} 文字）
            </label>
            <input
              id="game-title"
              {...fieldError('game_title')}
              type="text"
              class="input"
              maxLength={MAX_GAME_TITLE_LEN}
              placeholder={DEFAULT_GAME_TITLE}
              value={gameTitleInput}
              onInput={(e) => onChangeGameTitleInput((e.target as HTMLInputElement).value)}
            />
            <div class="field-hint">
              トップバーのタイトル、ブラウザタブ、メタ情報（OGP・PWA）に反映されます。
            </div>
          </div>
          <button type="submit" class="btn btn-primary" disabled={busy}>
            {busy ? '保存中...' : 'ゲームタイトルを保存して反映する'}
          </button>
          <SaveNotice target="title" />
        </form>
      </section>

      {/* データベースバックアップ */}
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
            <h2>データベースバックアップ</h2>
          </div>
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
            <button
              type="button"
              class="btn btn-sm"
              disabled={busy || dbBackupsLoading}
              onClick={() => void onLoadDbBackups()}
            >
              {dbBackupsLoading ? '読み込み中...' : '一覧を更新'}
            </button>
            <button
              type="button"
              class="btn btn-primary btn-sm"
              disabled={busy}
              onClick={() => void onCreateDbBackup()}
            >
              今すぐバックアップ作成
            </button>
          </div>
        </div>
        <div role="status">
          {dbBackupsLoading ? 'バックアップ情報を取得中…'
            : dbBackupsError ? 'バックアップ情報の取得に失敗しました。一覧を更新してください。'
            : !dbBackupsInfo ? 'バックアップ情報は未取得です。' : null}
          {dbBackupsInfo && (dbBackupsError || dbBackupsLoading) && ' 以下は前回取得した情報です。'}
        </div>
        {dbBackupsInfo && (
          <div class="preview-meta" style={{ marginBottom: '10px' }}>
            <div>
              保存先: <code>{dbBackupsInfo.backup_dir ?? '--'}</code>
            </div>
            <div>
              自動間隔:{' '}
              <strong>
                {dbBackupsInfo.interval_hours === 0
                  ? '無効（手動のみ）'
                  : `${dbBackupsInfo.interval_hours} 時間ごと`}
              </strong>{' '}
              / 保持世代上限:{' '}
              <strong>
                {dbBackupsInfo.keep_count ?? '--'}
                {dbBackupsInfo.auto_prune_enabled === false ? '（自動削除無効・手動整理が必要）' : ''}
              </strong>
            </div>
          </div>
        )}
        {dbBackupsInfo?.auto_prune_enabled === false && (
          <div class="admin-alert" style={{ marginBottom: '10px' }}>
            自動世代整理は無効です（設定された保持世代上限は自動適用されません）:{' '}
            {dbBackupsInfo.auto_prune_disabled_reason ??
              '現在の環境では公開名の永続化をOS APIで保証できないため、旧世代の自動削除を見送ります。不要な旧世代は手動で整理してください。'}
          </div>
        )}
        {dbBackupRotationWarning && (
          <div
            class="admin-alert admin-alert-warn"
            style={{
              marginBottom: '10px',
              display: 'flex',
              justifyContent: 'space-between',
              alignItems: 'center',
              gap: '10px',
              flexWrap: 'wrap',
            }}
          >
            <span>{dbBackupRotationWarning}</span>
            {dbBackupCanRetryRotation && (
              <button
                type="button"
                class="btn btn-sm"
                disabled={busy}
                onClick={() => void onRotateDbBackups()}
              >
                世代整理のみ再試行
              </button>
            )}
          </div>
        )}
        {dbBackupsError && (
          <div class="admin-alert admin-alert-err" style={{ marginBottom: '10px' }}>
            {dbBackupsError}
          </div>
        )}
        {!dbBackupsLoading && dbBackupsInfo && dbBackupsInfo.backups.length === 0 && (
          <div class="admin-sub">この環境で確認済みのバックアップは0件です。</div>
        )}
        {dbBackupsInfo && dbBackupsInfo.backups.length > 0 && (
          <div style={{ maxHeight: '220px', overflowY: 'auto', display: 'grid', gap: '6px' }}>
            {dbBackupsInfo.backups.map((item: DbBackupInfo) => (
              <div
                key={item.filename}
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'center',
                  gap: '12px',
                  padding: '6px 10px',
                  borderRadius: '6px',
                  background: 'rgba(255,255,255,0.04)',
                  fontSize: '0.88rem',
                }}
              >
                <code>{item.filename}</code>
                <span class="admin-sub" style={{ whiteSpace: 'nowrap' }}>
                  {(item.size_bytes / 1024).toFixed(1)} KB /{' '}
                  {item.modified_unix > 0
                    ? new Date(item.modified_unix * 1000).toLocaleString('ja-JP')
                    : '--'}
                </span>
              </div>
            ))}
          </div>
        )}
        {dbBackupsInfo?.legacy_warning && (
          <div class="admin-alert admin-alert-warn">{dbBackupsInfo.legacy_warning}</div>
        )}
        {dbBackupsInfo?.unverified_legacy_backups &&
          dbBackupsInfo.unverified_legacy_backups.length > 0 && (
            <div style={{ marginTop: '12px' }}>
              <div class="admin-sub" style={{ marginBottom: '6px' }}>
                帰属未確認の旧形式バックアップ（自動整理・自動削除の対象外 / 手動管理）
              </div>
              <div style={{ maxHeight: '160px', overflowY: 'auto', display: 'grid', gap: '6px' }}>
                {dbBackupsInfo.unverified_legacy_backups.map((item: DbBackupInfo) => (
                  <div
                    key={item.filename}
                    style={{
                      display: 'flex',
                      justifyContent: 'space-between',
                      alignItems: 'center',
                      gap: '12px',
                      padding: '6px 10px',
                      borderRadius: '6px',
                      background: 'rgba(255,200,80,0.08)',
                      fontSize: '0.85rem',
                    }}
                  >
                    <code>{item.filename}</code>
                    <span class="admin-sub" style={{ whiteSpace: 'nowrap' }}>
                      対象外 / {(item.size_bytes / 1024).toFixed(1)} KB /{' '}
                      {item.modified_unix > 0
                        ? new Date(item.modified_unix * 1000).toLocaleString('ja-JP')
                        : '--'}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          )}
      </section>
    </div>
  );
}
