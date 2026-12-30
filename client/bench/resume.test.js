import { expect, it, vi } from 'vitest'
import { createResumeQueue } from './resume'

it('取消済みの通知は次の見積もりを再開せず、完了時に両ポートを解放する', () => {
  const channels = []
  const pending = []
  vi.stubGlobal('MessageChannel', class {
    port1 = { close:vi.fn() }
    port2 = { close:vi.fn(), postMessage:() => pending.push(this.port1.onmessage) }
    constructor() { channels.push(this) }
  })
  try {
    const queue = createResumeQueue()
    const old = vi.fn()
    const next = vi.fn()
    queue.enqueue(old)
    queue.clear()
    queue.enqueue(next)
    // close 前にすでに取り出された通知も失効させる。
    pending.shift()()
    expect(old).not.toHaveBeenCalled()
    expect(next).not.toHaveBeenCalled()
    pending.shift()()
    queue.enqueue(next)
    pending.shift()()
    expect(next).toHaveBeenCalledTimes(2)
    expect(channels).toHaveLength(2)
    queue.clear()
    queue.clear()
    for (const { port1, port2 } of channels) {
      expect(port1.onmessage).toBeNull()
      expect(port1.close).toHaveBeenCalledTimes(1)
      expect(port2.close).toHaveBeenCalledTimes(1)
    }
  } finally {
    vi.unstubAllGlobals()
  }
})
