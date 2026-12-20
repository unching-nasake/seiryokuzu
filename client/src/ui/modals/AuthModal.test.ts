import { expect, it } from 'vitest';
import { USERNAME_MAX_LEN, USERNAME_MIN_LEN } from '../../shared/protocol';
import { passwordError, usernameError } from './AuthModal';

it('登録名は補助文字を含めサーバーと同じUnicodeコードポイント数で判定する', () => {
  expect(usernameError('🌱'.repeat(USERNAME_MIN_LEN - 1), true)).toContain(`${USERNAME_MIN_LEN}〜${USERNAME_MAX_LEN}文字`);
  expect(usernameError('🌱'.repeat(USERNAME_MIN_LEN), true)).toBeNull();
  expect(usernameError('🌱'.repeat(USERNAME_MAX_LEN), true)).toBeNull();
  expect(usernameError(`  ${'🌱'.repeat(USERNAME_MAX_LEN)}  `, true)).toBeNull();
  expect(usernameError('🌱'.repeat(USERNAME_MAX_LEN + 1), true)).toContain(`${USERNAME_MIN_LEN}〜${USERNAME_MAX_LEN}文字`);
  expect(usernameError('   ', false)).toContain('ユーザー名');
  expect(usernameError('a', false)).toBeNull();
});

it('登録はコードポイントで8文字以上、ログインは既存の短いパスワードも許可する', () => {
  expect(passwordError('🌱'.repeat(7), true)).toContain('8文字');
  expect(passwordError('🌱'.repeat(8), true)).toBeNull();
  expect(passwordError('short', false)).toBeNull();
});

it.each([true, false])('UTF-8で128バイトまで許可する（登録 %s）', registering => {
  const limit = 'あ'.repeat(42) + 'ab';
  expect(passwordError(limit, registering)).toBeNull();
  expect(passwordError(limit + 'c', registering)).toContain('128バイト');
  expect(passwordError('🌱'.repeat(33), registering)).toContain('128バイト');
});
