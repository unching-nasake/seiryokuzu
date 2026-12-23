export interface VisualChange {
  x: number;
  y: number;
  kind: 'loss' | 'capture' | 'claim' | 'damage' | 'guard' | 'core' | 'development';
  oldFid?: number;
  newFid?: number;
  oldColor?: number;
  color?: number;
  amount?: number;
}
