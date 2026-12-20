export interface AllianceSupportProps {
  checked: boolean;
  onChange: (enabled: boolean) => void;
  disabled?: boolean;
}

export function AllianceSupportCheckbox({ checked, onChange, disabled }: AllianceSupportProps) {
  return (
    <label title="共同参戦中の同盟国を経由して奪ったマスは、その同盟国の領土になります">
      <input type="checkbox" checked={checked} disabled={disabled}
        onChange={(event) => onChange(event.currentTarget.checked)} />
      同盟支援
    </label>
  );
}
