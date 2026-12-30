import { expect, it } from 'vitest'
import { groupName, schedulerStats } from './scheduler'

it.each([
  ['timer', 0, 3, null, 'timer', 'core-timer'],
  ['channel', 3, 0, null, 'channel', 'core-channel'],
  ['channel', 0, 0, null, 'none', 'core-channel'],
  ['channel', 0, 3, 'unavailable', 'timer', 'core-fallback-timer-unavailable'],
  ['channel', 0, 3, 'constructor', 'timer', 'core-fallback-timer-constructor'],
  ['channel', 2, 1, 'postMessage', 'mixed', 'core-fallback-mixed-postMessage'],
  ['channel', 0, 3, 'postMessage', 'timer', 'core-fallback-timer-postMessage'],
])('要求 %s、ポート %i 回、タイマー %i 回、理由 %s の集計', (method, channelPosts, timerPosts, reason, actual, name) => {
  const stats = { slices:channelPosts + timerPosts + 1, channelPosts, timerPosts, reason, fallbacks:reason ? 1 : 0 }
  const sample = schedulerStats(stats, method)
  expect(sample).toEqual({ ...stats, requested:method, actual })
  expect(groupName('core', sample)).toBe(name)
})
