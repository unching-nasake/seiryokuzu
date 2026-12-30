export function schedulerStats(stats, method) {
  const { slices, channelPosts, timerPosts, fallbacks, reason } = stats
  const actual = channelPosts ? (timerPosts ? 'mixed' : 'channel') : (timerPosts ? 'timer' : 'none')
  const requested = method === 'timer' ? 'timer' : 'channel'
  return { requested, actual, slices, channelPosts, timerPosts, fallbacks, reason }
}

export function groupName(prefix, sample) {
  const { requested, actual, reason } = sample
  if (actual === 'none' || actual === requested) return prefix + '-' + requested
  return [prefix, 'fallback', actual, reason].join('-')
}
