import { useEffect, useState } from 'react'
import { call, type AudioStatus, type DeviceInfo, type LinkSnapshot } from './api'
import './index.css'

const store = {
  get(k: string, d: string) { try { return localStorage.getItem(`rmx.${k}`) ?? d } catch { return d } },
  set(k: string, v: string) { try { localStorage.setItem(`rmx.${k}`, v) } catch { /* sem storage */ } },
}

function useLink(): LinkSnapshot | null {
  const [s, setS] = useState<LinkSnapshot | null>(null)
  useEffect(() => {
    let alive = true; let raf = 0
    const tick = async () => {
      try { const v = await call<LinkSnapshot>('link_snapshot'); if (alive) setS(v) } catch { /* ignora */ }
      if (alive) raf = requestAnimationFrame(tick)
    }
    tick()
    return () => { alive = false; cancelAnimationFrame(raf) }
  }, [])
  return s
}

function BeatBar({ s }: { s: LinkSnapshot }) {
  const within = s.phase - Math.floor(s.phase)
  return (
    <div className="beats">
      {[1, 2, 3, 4].map(i => {
        const on = s.beat_in_bar === i
        return (
          <div key={i} className={`beat ${on ? 'on' : ''} ${i === 1 ? 'one' : ''}`}>
            <span>{i}</span>
            {on && <div className="fill" style={{ width: `${(1 - within) * 100}%` }} />}
          </div>
        )
      })}
    </div>
  )
}

/** Últimos erros dos kicks (ms) em torno do valor calibrado. */
function KickPlot({ values, center }: { values: number[]; center: number }) {
  const w = 240, h = 56, range = 10
  const pts = [...values].reverse()
  return (
    <svg className="plot" width={w} height={h} viewBox={`0 0 ${w} ${h}`} role="img" aria-label="Erro dos últimos kicks">
      <line x1={0} x2={w} y1={h / 2} y2={h / 2} className="axis" />
      <line x1={0} x2={w} y1={h / 2 - (5 / range) * (h / 2)} y2={h / 2 - (5 / range) * (h / 2)} className="band" />
      <line x1={0} x2={w} y1={h / 2 + (5 / range) * (h / 2)} y2={h / 2 + (5 / range) * (h / 2)} className="band" />
      {pts.map((v, i) => {
        const d = Math.max(-range, Math.min(range, v - center))
        return <circle key={i} cx={6 + i * ((w - 12) / Math.max(1, pts.length - 1))} cy={h / 2 - (d / range) * (h / 2 - 3)} r={2.6} />
      })}
    </svg>
  )
}

const fmt = (v: number | null | undefined, d = 1, sign = false) =>
  v == null || Number.isNaN(v) ? '–' : `${sign && v > 0 ? '+' : ''}${v.toFixed(d)}`

export default function App() {
  const s = useLink()
  const [outs, setOuts] = useState<DeviceInfo[]>([])
  const [ins, setIns] = useState<DeviceInfo[]>([])
  const [device, setDevice] = useState(store.get('out', ''))
  const [input, setInput] = useState(store.get('in', ''))
  const [buffer, setBuffer] = useState(store.get('buf', '256'))
  const [st, setSt] = useState<AudioStatus | null>(null)
  const [err, setErr] = useState('')
  const [click, setClick] = useState(store.get('click', '1') === '1')
  const [gain, setGain] = useState(Number(store.get('clickGain', '0.4')))
  const [music, setMusic] = useState(Number(store.get('music', '1')))
  const [offset, setOffset] = useState(Number(store.get('fine', '0')))
  const [bpmEdit, setBpmEdit] = useState('')

  const refreshDevices = () => {
    call<DeviceInfo[]>('audio_devices').then(d => { setOuts(d); if (!device) { const def = d.find(x => x.is_default); if (def) setDevice(def.id) } })
    call<DeviceInfo[]>('audio_inputs').then(d => {
      setIns(d)
      if (!input) { const cable = d.find(x => /cable|blackhole/i.test(x.name)); if (cable) setInput(cable.id) }
    })
  }
  useEffect(() => {
    refreshDevices()
    const t = window.setInterval(() => call<AudioStatus>('audio_status').then(setSt), 250)
    return () => clearInterval(t)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useEffect(() => { call('set_click', { on: click, gain }); store.set('click', click ? '1' : '0'); store.set('clickGain', String(gain)) }, [click, gain])
  useEffect(() => { call('set_offset_ms', { ms: offset }); store.set('fine', String(offset)) }, [offset])
  useEffect(() => { call('set_music_gain', { gain: music }); store.set('music', String(music)) }, [music])
  useEffect(() => { const m = store.get('musicOffset', ''); if (m) call('set_music_offset_ms', { ms: Number(m) }) }, [])

  const start = async () => {
    setErr('')
    store.set('out', device); store.set('in', input); store.set('buf', buffer)
    try { await call('audio_start', { device: device || null, input: input || null, buffer: buffer === 'auto' ? null : Number(buffer) }) }
    catch (e) { setErr(String(e)) }
  }
  const calibrate = async () => {
    const v = await call<number | null>('calibrate')
    if (v != null) store.set('musicOffset', String(v))
    else setErr('Ainda sem kicks suficientes: toque uma faixa com kick marcado por uns 10 s.')
  }

  const pass = st?.input_running
  const residual = st?.residual_ms
  const resClass = residual == null ? '' : Math.abs(residual) < 5 ? 'ok' : 'warn'

  return (
    <main>
      <header>
        <h1>RMX Sync</h1>
        <span className="stage">Etapa 2 · passthrough + medição de fase</span>
      </header>

      <section className="card link">
        <div className="row">
          <button className={`toggle ${s?.enabled ? 'active' : ''}`} onClick={() => call('link_enable', { on: !s?.enabled })}>
            LINK {s?.enabled ? 'ON' : 'OFF'}
          </button>
          <div className="stat"><label>Peers</label><b className={s && s.peers > 0 ? 'ok' : 'warn'}>{s?.peers ?? '–'}</b></div>
          <div className="stat bpm"><label>BPM da sessão</label><b>{s ? s.tempo.toFixed(2) : '–'}</b></div>
          <div className="stat"><label>Batida</label><b className="mono">{s ? s.beat.toFixed(2) : '–'}</b></div>
          <form className="bpmform" onSubmit={e => { e.preventDefault(); const v = Number(bpmEdit); if (v > 20) call('link_set_tempo', { bpm: v }); setBpmEdit('') }}>
            <input placeholder="BPM" value={bpmEdit} onChange={e => setBpmEdit(e.target.value)} inputMode="decimal" />
          </form>
        </div>
        {s && <BeatBar s={s} />}
        {s && s.peers === 0 && <p className="hint">Nenhum peer. Ligue o [LINK] global e o [LINK] da deck no Rekordbox (modo Performance).</p>}
      </section>

      <section className="card">
        <h2>Áudio</h2>
        <div className="grid2">
          <label className="field">Entrada (master do Rekordbox)
            <select value={input} onChange={e => setInput(e.target.value)}>
              <option value="">— nenhuma (só click) —</option>
              {ins.map(d => <option key={d.id} value={d.id}>{d.name} · {d.host}</option>)}
            </select>
          </label>
          <label className="field">Saída (Scarlett ou notebook)
            <select value={device} onChange={e => setDevice(e.target.value)}>
              {outs.map(d => <option key={d.id} value={d.id}>{d.name} · {d.host}{d.is_default ? ' (padrão)' : ''}</option>)}
            </select>
          </label>
        </div>
        <div className="row">
          <select value={buffer} onChange={e => setBuffer(e.target.value)} title="Buffer (frames)">
            {['64', '128', '256', '512', 'auto'].map(b => <option key={b} value={b}>{b === 'auto' ? 'buffer auto' : `${b} frames`}</option>)}
          </select>
          <button onClick={start}>{st?.running ? 'Reiniciar' : 'Iniciar'}</button>
          <button className="ghost" onClick={() => call('audio_stop')}>Parar</button>
          <button className="ghost small" onClick={refreshDevices}>atualizar lista</button>
          {pass && <div className="meter" title="Nível da entrada"><div style={{ width: `${Math.min(100, (st?.input_peak ?? 0) * 100)}%` }} /></div>}
        </div>
        {err && <p className="error">{err}</p>}
        <div className="row metrics">
          <div className="stat"><label>Estado</label><b className={st?.running ? 'ok' : 'warn'}>{st?.running ? (pass ? 'passthrough' : 'só saída') : 'parado'}</b></div>
          <div className="stat"><label>Saída</label><b>{st?.sample_rate ? `${st.sample_rate / 1000} kHz · ${st.buffer_frames}` : '–'}</b></div>
          <div className="stat"><label>Lat. saída</label><b>{fmt(st?.output_latency_ms)} ms</b></div>
          {pass && <>
            <div className="stat"><label>Lat. entrada</label><b>{fmt(st?.input_latency_ms)} ms</b></div>
            <div className="stat"><label>Passthrough</label><b>{fmt(st?.passthrough_delay_ms)} ms</b></div>
            <div className="stat"><label>Drift</label><b>{fmt(st?.passthrough_drift_ppm, 0, true)} ppm</b></div>
            <div className="stat"><label>Falhas</label><b className={st && (st.passthrough_underruns || st.input_overflows) ? 'warn' : ''}>{(st?.passthrough_underruns ?? 0) + (st?.input_overflows ?? 0)}</b></div>
          </>}
          <div className="stat"><label>Erros</label><b className={st?.errors ? 'warn' : ''}>{st?.errors ?? 0}</b></div>
        </div>
      </section>

      <section className="card">
        <h2>Sincronia <small>(efeitos × música, medida pelos kicks)</small></h2>
        {pass ? (
          <div className="sync">
            <div className="stat big"><label>Erro previsto na saída</label><b className={resClass}>{residual == null ? '–' : `${fmt(residual, 1, true)} ms`}</b></div>
            <div className="stat"><label>Kicks medidos</label><b>{st?.kicks.count ?? 0}</b></div>
            <div className="stat"><label>Atraso da música</label><b>{st && st.kicks.count ? `${fmt(st.kicks.median_ms, 1, true)} ± ${fmt(st.kicks.spread_ms)}` : '–'} ms</b></div>
            <div className="stat"><label>Calibrado</label><b>{fmt(st?.music_offset_ms, 1, true)} ms</b></div>
            <div className="stat"><label>Total aplicado</label><b>{fmt(st?.effective_offset_ms, 1, true)} ms</b></div>
            {st && st.kicks.count > 0 && <KickPlot values={st.kicks.recent_ms} center={st.music_offset_ms + st.offset_ms} />}
            <div className="row">
              <button className="primary" onClick={calibrate}>Calibrar</button>
              <button className="ghost small" onClick={() => call('reset_kicks')}>zerar medição</button>
            </div>
          </div>
        ) : <p className="hint dim">Escolha a entrada com o master do Rekordbox (VB-Cable no Windows, BlackHole no Mac) e clique Iniciar para medir a fase automaticamente.</p>}
        <div className="row">
          <label className="check"><input type="checkbox" checked={click} onChange={e => setClick(e.target.checked)} /> Click</label>
          <label className="slider">Volume <input type="range" min={0} max={1} step={0.01} value={gain} onChange={e => setGain(Number(e.target.value))} /></label>
          {pass && <label className="slider">Música <input type="range" min={0} max={1.5} step={0.01} value={music} onChange={e => setMusic(Number(e.target.value))} /></label>}
        </div>
        <div className="row">
          <label className="slider">Ajuste fino <input type="range" min={-50} max={50} step={0.5} value={offset} onChange={e => setOffset(Number(e.target.value))} />
            <span className="mono">{offset > 0 ? '+' : ''}{offset.toFixed(1)} ms</span></label>
          <button className="ghost small" onClick={() => setOffset(0)}>zerar</button>
          <span className="dim small">+ = efeitos mais tarde</span>
        </div>
      </section>
    </main>
  )
}
