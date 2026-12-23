import { SaveNotice, useFieldError } from './SaveNotice';
import { MAX_POINT_UNIT_LEN } from '../../shared/protocol';
import type { AdminRulesTabProps } from './AdminRulesTab';

export function AdminPointUnitSettings({
  busy,
  pointUnitInput,
  setPointUnitInput,
  onSavePointUnit,
}: Pick<
  AdminRulesTabProps,
  'busy' | 'pointUnitInput' | 'setPointUnitInput' | 'onSavePointUnit'
>) {
  const fieldError = useFieldError();
  if (!onSavePointUnit || !setPointUnitInput) return null;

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
          <h2>勢力ポイント単位設定</h2>
        </div>
      </div>

      <form onSubmit={(e) => void onSavePointUnit(e)}>
        <div class="form-field" style={{ maxWidth: '320px' }}>
          <label htmlFor="admin-point-unit">勢力ポイント単位（1〜{MAX_POINT_UNIT_LEN}文字 / 標準: 💰️）</label>
          <div style={{ display: 'flex', gap: '8px' }}>
            <input
              {...fieldError('point_unit')}
              id="admin-point-unit"
              type="text"
              class="input"
              maxLength={16}
              value={pointUnitInput ?? ''}
              onInput={(e) => setPointUnitInput((e.target as HTMLInputElement).value)}
            />
            <button type="submit" class="btn btn-primary" disabled={busy}>
              単位を保存
            </button>
          </div>
        </div>
        <SaveNotice target="point_unit" />
      </form>
    </section>
  );
}
