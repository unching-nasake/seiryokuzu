import { SaveNotice } from './SaveNotice';
import { Dispatch, StateUpdater } from 'preact/hooks';
import { AdminStatus, ApConfig, CostConfig, GameRulesConfig } from '../../shared/protocol';
import { GameRulesSection } from './adminConfig';
import { AdminApSettings } from './AdminApSettings';
import { AdminCostSettings } from './AdminCostSettings';
import { AdminTerritorySettings } from './AdminTerritorySettings';
import { AdminTickSettings } from './AdminTickSettings';
import { AdminDiplomacySettings } from './AdminDiplomacySettings';
import { AdminRateSettings } from './AdminRateSettings';

export interface AdminRulesTabProps {
  status: AdminStatus;
  busy: boolean;
  apConfig: ApConfig;
  setApConfig: Dispatch<StateUpdater<ApConfig>>;
  costConfig: CostConfig;
  setCostConfig: Dispatch<StateUpdater<CostConfig>>;
  gameRules: GameRulesConfig;
  setGameRules: Dispatch<StateUpdater<GameRulesConfig>>;
  onSaveAllRules: () => void | Promise<void>;
  onSaveApConfig: (e: Event) => void | Promise<void>;
  onSaveCostConfig: (e: Event) => void | Promise<void>;
  onSaveRulesConfig: (e: Event, section: GameRulesSection) => void | Promise<void>;
  pointUnitInput?: string;
  setPointUnitInput?: Dispatch<StateUpdater<string>>;
  onSavePointUnit?: (e: Event) => void | Promise<void>;
}

const sections = [
  ['ap', 'AP', AdminApSettings],
  ['cost', 'コスト', AdminCostSettings],
  ['territory', '領土', AdminTerritorySettings],
  ['tick', 'Tick', AdminTickSettings],
  ['diplomacy', '外交', AdminDiplomacySettings],
  ['recolor', '操作制限', AdminRateSettings],
] as const;

export function AdminRulesTab(props: AdminRulesTabProps) {
  const { busy, onSaveAllRules: handleSaveAllRules } = props;
  return (
      <>
        <nav class="admin-tabs" aria-label="ルール設定の目次">
          {sections.map(([id, title]) => (
            <button
              key={id}
              type="button"
              class="admin-tab"
              onClick={() => {
                const target = document.getElementById('rules-' + id);
                target?.focus({ preventScroll: true });
                target?.scrollIntoView({ block: 'start' });
              }}
            >
              {title}
            </button>
          ))}
        </nav>
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            flexWrap: 'wrap',
            gap: '8px',
            marginBottom: '12px',
          }}
        >
          <span style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
            各項目は個別にも保存できます。勢力ポイント単位は「まとめて保存」の対象外のため「単位を保存」で、開幕日程とタイムラプス保持数は「マップ・進行」で別に保存してください。
          </span>
          <button
            type="button"
            class="btn btn-gold"
            disabled={busy}
            onClick={() => void handleSaveAllRules()}
          >
            {busy ? '保存中...' : 'このタブの変更をまとめて保存'}
          </button>
        </div>

        <SaveNotice target="all" />
        {sections.map(([id, title, Settings]) => (
          <div key={id} id={'rules-' + id} tabIndex={-1} style={{ marginBottom: '16px' }} role="group" aria-label={title}>
            <Settings {...props} />
          </div>
        ))}
      </>
  );
}
