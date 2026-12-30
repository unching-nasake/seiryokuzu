import base from '../vite.config.ts'
import { defineConfig } from 'vite'

// 計測点は専用ビルドでだけ挿入する。実装が変わったら黙ってゼロを報告しない。
function probe(cancel) {
  return {
    name: 'multi-plan-timing',
    enforce: 'pre',
    transform(source, id) {
      source = source.replaceAll('\r\n', '\n')
      function replace(from, to) {
        if (source.split(from).length !== 2) throw Error('計測点を確認してください ' + from)
        source = source.replace(from, to)
      }
      if (id.endsWith('/logicChunkIndex.ts')) {
        replace('this.labels = null;\n    this.changedOwners.clear();\n    const chunksX', 'const started = performance.now(); this.labels = null; this.changedOwners.clear(); const chunksX')
        replace('this.valid = true;', 'this.valid = true; self.stats.index += performance.now()-started;')
        replace('field = new Uint16Array(width * height);', 'const started = performance.now(); field = new Uint16Array(width * height);')
        replace('field[k] = best;\n        }\n      }', '$& self.stats.field += performance.now()-started; self.stats.fields++;')
      } else if (id.endsWith('/logic.worker.ts')) {
        // 通常版と同じ実装を使い、比較対象だけタイマーに固定する。
        replace('let planChannelDisabled = false;', `
          let planChannelDisabled = self.name === 'timer';
          let disabledReason = null;
          if (self.name === 'missing') self.MessageChannel = undefined;
          if (self.name === 'constructorError') self.MessageChannel = class {
            constructor() { throw Error('constructorError'); }
          };
        `)
        replace('planChannel.port2.postMessage(null);', `
          $&
          self.stats.channelPosts++;
        `)
        replace('planChannelDisabled = true;', `
          $&
          disabledReason = self.stats.created ? 'postMessage' : 'constructor';
        `)
        replace('planChannel = channel;', `
          $&
          self.stats.created = true;
          if (self.name === 'sendError') {
            const post = channel.port2.postMessage.bind(channel.port2);
            channel.port2.postMessage = value => {
              if (self.stats.channelPosts === 2) throw Error('sendError');
              post(value);
            };
          }
        `)
        replace('multiPlanRetryTimer = setTimeout(resume, 0) as unknown as number;', `
          $&
          self.stats.timerPosts++;
          if (self.name !== 'timer' && !self.stats.reason) {
            self.stats.reason = disabledReason ?? 'unavailable';
            self.stats.fallbacks++;
          }
        `)
        replace('const readable = acquireReadableCells(rawCells, expectedBytes);',
          'const a = performance.now(); $& self.stats.acquire = performance.now()-a;')
        replace('const scanCells = split ? readable.slice() : readable;',
          'const b = performance.now(); $& self.stats.copy = performance.now()-b;')
        replace('const job = executePlanMultiSelect(msg);', `
          const s = self.stats = { index:0, field:0, fields:0, active:0, slices:0, longest:0,
            requestId:msg.requestId, channelPosts:0, timerPosts:0, fallbacks:0, reason:null,
            begin: performance.now() };
          $&`)
        const notify = cancel
          ? "if (s.slices === msg.switchAfter) self.postMessage({ type:'switchSelection', requestId:msg.requestId });"
          : ''
        replace('let next = job.next();', notify + 'const start = performance.now(); $&')
        if (cancel) {
          replace("case 'cancelMultiSelectPlan':\n      clearMultiPlanRetry();",
            "$& self.postMessage({ type:'cancelled', stats:self.stats });")
        }
        replace('if (!next.done) {\n      schedulePlanResume(resume);', `
          const elapsed = performance.now()-start;
          s.active += elapsed;
          s.longest = Math.max(s.longest, elapsed);
          s.slices++;
          $&`)
        replace("type: 'multiSelectPlanResult', requestId:", "type: 'multiSelectPlanResult', stats:{...s,end:performance.now()}, requestId:")
      } else if (id.endsWith('/useMultiSelectController.ts')) {
        replace('const packed = selection.size', 'window.packStart = performance.now(); $&')
      } else return
      return source
    },
  }
}

export default defineConfig(({ mode }) => ({
  ...base,
  plugins: [...base.plugins, probe(mode === 'cancel')],
  worker: { ...base.worker, plugins: () => [probe(mode === 'cancel')] },
  build: {
    ...base.build, outDir: 'node_modules/.multi-plan-bench',
    rollupOptions: { ...base.build.rollupOptions, input: 'bench/index.html' },
  },
}))
