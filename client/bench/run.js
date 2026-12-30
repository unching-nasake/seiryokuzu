import { schedulerStats, groupName } from './scheduler.js'
import { h, render } from 'preact'
import { useMultiSelectController } from '../src/ui/useMultiSelectController'
import { MultiSelectBar } from '../src/ui/MultiSelectControls'
import { createBoardBuffers, sabBeginWrite, sabEndWrite } from '../src/shared/sab'
import { baseParams, setCell } from '../src/shared/multiPaint.testHelpers'

const now = () => performance.now()
const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
const root = document.querySelector('main')
const noop = () => {}
const ref = current => ({ current })

function fixture(name) {
  const buffers = createBoardBuffers(1000, 500)
  const board = buffers.rawCells
  const coast = name === 'coast'
  const allies = name === 'allies'
  if (!coast) for (let i = 0; i < board.length; i += 8) board[i] = 1
  const sources = [[0, coast ? 0 : 100]]
  if (allies) sources.push([0,499], [1,499], [2,499], [999,499])
  sources.forEach(([x,y], i) => setCell(board,1000,x,y,{ factionId:i+1, layers:1, isCore:true }))
  const cells = Array.from({ length:name === 'small' ? 16 : 100000 }, (_,i) => {
    const x = coast ? (i%499+1)*2 : i%1000
    const y = coast ? Math.floor(i/499)*2 : name === 'small' ? 99 : Math.floor(i/1000)
    if (coast) setCell(board,1000,x,y,{})
    return { x,y }
  })
  const user = { id:1, faction_id:1, ap:0, permissions:{ can_recolor:true, can_declare_war:true } }
  const state = {
    user, boardWidth:1000, boardHeight:500, actionMode:0, selectedColorId:5, multiSupport:true,
    season:{ phase:'active', cost_config:baseParams().costConfig, game_rules:{ initial_core_quota:0, max_layers:10 } },
    diplomacy:{ wars:[], alliances:allies ? [{ members:[1,2,3,4,5] }] : [] },
    factions:sources.map((_,i) => ({ id:i+1, initial_core_used:0 })),
  }
  return { buffers, cells, state }
}

function mount(name, method, switchAfter) {
  const cancel = Boolean(switchAfter)
  const host = document.createElement('section')
  root.append(host)
  const { buffers, cells, state } = fixture(name)
  const worker = new Worker(new URL('../src/workers/logic.worker.ts', import.meta.url), { type:'module', name:method })
  worker.postMessage({ type:'init', boardWidth:1000, boardHeight:500, skipInitialLabels:true,
    rawCellsBuffer:buffers.rawCellsBuffer, ctrlBuffer:buffers.ctrlBuffer })
  let controller, sent, receive, reject
  let switched, cancelled, oldId, oldStats
  const deps = {
    user:state.user, actionMode:0, seasonPhase:'active', stateRef:ref(state),
    logicWorkerRef:ref({ postMessage(msg, transfer) {
      if (msg.type === 'planMultiSelect') {
        if (cancel && msg.cells instanceof Int32Array) msg.switchAfter = switchAfter
        sent = now()
      }
      worker.postMessage(msg, transfer)
    }}),
    buffersRef:ref(buffers), boardSyncedRef:ref(true), wsConnectedRef:ref(true),
    timelapseModeRef:ref(false), autoPaintEditActiveRef:ref(false), unmountedRef:ref(false),
    selectedInfoRef:ref(null), notifyInspectListeners:noop, setSelectedCell:noop,
    setEyedropperActive:noop, setPaintPaletteOpen:noop, requestOverlayRedraw:noop,
    addToast:console.warn,
  }
  function Host() {
    controller = useMultiSelectController(deps)
    return h(MultiSelectBar, {
      actionMode:0, selectedColorId:5, recentColors:[], selectedCount:controller.multiSelectCells.size,
      maxCells:100000, plan:controller.multiSelectPlan, planPending:controller.multiSelectPlanPending,
      availableAp:0, canRecolor:true, tool:'rect', targetLayers:1, maxLayers:10,
    })
  }
  render(h(Host, {}), host)
  controller.enterMultiSelectMode()
  worker.onerror = e => reject(Error(e.message))
  worker.onmessage = e => {
    const arrival = now()
    const { type, requestId, plan, stats } = e.data
    if (cancel && type === 'switchSelection') {
      oldId = requestId
      switched = now()
      controller.clearMultiSelectCells()
      controller.addMultiSelectCells(name === 'coast' ? cells.slice(0,16) : cells.slice(99000,99016))
      return
    }
    if (cancel && type === 'cancelled' && switched !== undefined && stats?.requestId === oldId) {
      oldStats = stats
      cancelled = arrival-switched
      return
    }
    if (type === 'multiSelectPlanFailed') reject(Error(type))
    if (type !== 'multiSelectPlanResult') return
    const received = now()
    if (!controller.applyMultiSelectPlanResult(requestId, plan)) return reject(Error('stale'))
    receive({ arrival, received, stats, plan })
  }
  return Object.assign(async (compare) => {
    switched = cancelled = oldId = oldStats = undefined
    const result = new Promise((resolve, fail) => { receive = resolve; reject = fail })
    // 同じ内容の新世代でスナップショットのヒットを除く。
    sabBeginWrite(buffers.ctrl)
    sabEndWrite(buffers.ctrl)
    controller.clearMultiSelectCells()
    const start = now()
    const count = controller.addMultiSelectCells(cells)
    if (count !== cells.length) throw Error('selection ' + count)
    const { arrival, received, stats:s, plan } = await result
    await frame()
    if (controller.multiSelectPlan !== plan || !host.textContent.includes('AP不足')) throw Error(host.textContent)
    const visible = now()
    if (cancel) {
      if (cancelled === undefined || plan.executable.length !== 16) throw Error('cancel')
      return { ...schedulerStats(oldStats, method), plan:compare ? plan : null, cancelled, switchToDisplay:visible-switched }
    }
    if (plan.executable.length !== count || !plan.insufficientAp) throw Error(name)
    const wall = s.end - s.begin
    return {
      plan:compare ? plan : null, count, ap:plan.totalCostAp, executed:plan.executable.length,
      sab:buffers.sabEnabled, total:visible-start, beforePack:window.packStart-start,
      pack:sent-window.packStart,
      acquire:s.acquire, copy:s.copy, index:s.index, fields:s.fields, field:s.field,
      rest:s.active-s.acquire-s.copy-s.index-s.field, active:s.active, wall,
      wait:wall-s.active, ...schedulerStats(s, method), longest:s.longest,
      transport:arrival-sent-wall, decode:received-arrival, ui:visible-received,
    }
  }, { close() {
    worker.terminate()
    render(null, host)
    host.remove()
  } })
}

async function run(n, fault) {
  const rows = []
  const cancel = import.meta.env.MODE === 'cancel'
  const cases = cancel
    ? [['core',24], ['core',110], ['coast',24]]
    : [['core'], ['coast'], ['allies'], ['small']]
  for (const [name, switchAfter] of cases) {
    if (fault && (name !== 'core' || switchAfter === 110)) continue
    const methods = ['timer', fault || 'channel']
    const samples = methods.map(method => mount(name, method, switchAfter))
    try {
      for (let i = 0; i <= n; i++) {
        const results = []
        // 各組の先行方式を交替し、同時実行による競合を避ける。
        for (const j of i % 2 ? [1,0] : [0,1]) {
          const result = await samples[j](i === 0)
          results[j] = result
        }
        const [a,b] = results
        if ((!cancel && a.slices !== b.slices) || a.ap !== b.ap ||
            (i === 0 && JSON.stringify(a.plan) !== JSON.stringify(b.plan))) {
          throw Error('結果不一致 ' + name)
        }
        for (const [j, result] of results.entries()) {
          delete result.plan
          rows.push({ i, name:groupName([name, switchAfter].filter(Boolean).join('-'), result), ...result })
        }
      }
    } finally {
      for (const sample of samples) sample.close()
    }
  }
  return rows
}

window.run = (n = 30) => run(n)

// 通常・取消の両ビルドで実 Worker を通し、初回の計画も timer と照合する。
window.checkFallbacks = async () => {
  const samples = []
  for (const [fault, reason] of [['missing','unavailable'], ['constructorError','constructor'], ['sendError','postMessage']]) {
    const rows = await run(1, fault)
    const attempts = rows.filter(r => r.requested === 'channel')
    for (const row of attempts) {
      const mixed = fault === 'sendError' && row.i === 0
      if (row.reason !== reason || row.actual !== (mixed ? 'mixed' : 'timer') ||
          row.channelPosts !== (mixed ? 2 : 0) || !row.timerPosts || !row.name.includes('-fallback-')) {
        throw Error('フォールバック区分不一致 ' + JSON.stringify(row))
      }
    }
    samples.push(...attempts)
  }
  return samples
}
