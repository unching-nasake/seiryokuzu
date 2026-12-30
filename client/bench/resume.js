// 計測ビルド専用。1 件の計画が終わるまで同じポートを使う。
export function createResumeQueue() {
  let channel
  return {
    enqueue(resume) {
      if (!channel) {
        const current = new MessageChannel()
        current.port1.onmessage = () => {
          if (channel === current) resume()
        }
        channel = current
      }
      channel.port2.postMessage(null)
    },
    clear() {
      if (!channel) return
      channel.port1.onmessage = null
      channel.port1.close()
      channel.port2.close()
      channel = undefined
    },
  }
}
