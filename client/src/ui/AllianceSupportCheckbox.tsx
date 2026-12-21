export interface AllianceSupportProps {
  checked: boolean;
  onChange: (enabled: boolean) => void;
  disabled?: boolean;
}

export function AllianceSupportCheckbox({ checked, onChange, disabled }: AllianceSupportProps) {
  return (
    <label title="共同参戦中の同盟国・宗主国・保護国を経由して奪ったマスは、その勢力の領土になります">
      <input type="checkbox" checked={checked} disabled={disabled}
        onChange={(event) => onChange(event.currentTarget.checked)} />
      同盟・保護国支援
    </label>
  );
}
