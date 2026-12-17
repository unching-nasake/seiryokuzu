import { expect, it } from 'vitest';
import type { SecessionPreview } from '../../../shared/protocol';
import { confirmedSecession, confirmedSecessionCost } from './FactionSecessionPanel';

it('更新中・独立不可・確認トークン欠落のプレビューでは実行できず、0 APの確認は有効', () => {
  const preview = {
    can_secede: true,
    secession_ap_cost: 0,
    confirmation_token: 'tok-1',
  } as SecessionPreview;
  expect(confirmedSecessionCost(null, false)).toBeNull();
  expect(confirmedSecessionCost(preview, true)).toBeNull();
  expect(confirmedSecessionCost({ ...preview, can_secede: false }, false)).toBeNull();
  expect(confirmedSecessionCost({ ...preview, confirmation_token: '' }, false)).toBeNull();
  expect(confirmedSecessionCost(preview, false)).toBe(0);
  expect(confirmedSecession(preview, false)).toEqual({
    apCost: 0,
    confirmationToken: 'tok-1',
  });
});
