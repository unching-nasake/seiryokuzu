import { describe, expect, it } from 'vitest';
import { formatPointsShort, formatPointsSigned } from './pointFormat';

describe('pointFormat', () => {
  it('formats boundaries with K/M truncation and negative signs', () => {
    expect(formatPointsShort(0)).toBe('0');
    expect(formatPointsShort(999)).toBe('999');
    expect(formatPointsShort(1000)).toBe('1K');
    expect(formatPointsShort(1099)).toBe('1K');
    expect(formatPointsShort(1250)).toBe('1.2K');
    expect(formatPointsShort(100000)).toBe('100K');
    expect(formatPointsShort(999999)).toBe('999.9K');
    expect(formatPointsShort(1000000)).toBe('1M');
    expect(formatPointsShort(1550000)).toBe('1.5M');
    expect(formatPointsShort(-2)).toBe('-2');
    expect(formatPointsShort(-1250)).toBe('-1.2K');
    expect(formatPointsShort(-1000000)).toBe('-1M');
  });

  it('formats signed deltas cleanly', () => {
    expect(formatPointsSigned(0)).toBe('0');
    expect(formatPointsSigned(1000)).toBe('+1K');
    expect(formatPointsSigned(1250)).toBe('+1.2K');
    expect(formatPointsSigned(-200)).toBe('-200');
    expect(formatPointsSigned(-1500)).toBe('-1.5K');
  });
});
