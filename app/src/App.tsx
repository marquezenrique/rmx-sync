import { useEffect, useRef, useState } from 'react'
import { call, type AudioStatus, type DeviceInfo, type LinkSnapshot } from './api'
import './index.css'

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

export default function App() {
  const s = useLink()
  const [devices, setDevices] = useState<DeviceInfo[]>([])
  const [device, setDevice] = useState<string>('')
  const [buffer, setBuffer] = useState<string>('256')
  const [status, setStatus] = useState<AudioStatus | null>(null)
  const [err, setErr] = useState<string>('')
  const [click, setClick] = useState(true)
  const [gain, setGain] = useState(0.5)
  const [offset, setOffset] = useState(0)
  const [bpmEdit, setBpmEdit] = useState('')
  const timer = useRef<number>(0)

  useEffect(() => {
    call<DeviceInfo[]>('audio_devices').then(d => {
      setDevices(d); const def = d.find(x => x.is_default); if (def) setDevice(def.id)
    })
    timer.current = window.setInterval(() => call<AudioStatus>('audio_status').then(setStatus), 500)
    return () => clearInterval(timer.current)
  }, [])

  useEffect(() => { call('set_click', { on: click, gain }) }, [click, gain])
  useEffect(() => { call('set_offset_ms', { ms: offset }) }, [offset])

  const start = async () => {
    setErr('')
    try { await call('audio_start', { device: device || null, buffer: buffer === 'auto' ? null : Number(buffer) }) }
    catch (e) { setErr(String(e)) }
  }

  return (
    <main>
      <header>
        <h1>RMX Sync</h1>
        <span className="stage">Etapa 1 · Link + fase</span>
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
        <h2>Saída de áudio <small>(click travado no Link para conferir a fase de ouvido)</small></h2>
        <div className="row">
          <select value={device} onChange={e => setDevice(e.target.value)}>
            {devices.map(d => <option key={d.id} value={d.id}>{d.name} · {d.host}{d.is_default ? ' (padrão)' : ''}</option>)}
          </select>
          <select value={buffer} onChange={e => setBuffer(e.target.value)} title="Buffer (frames)">
            {['64', '128', '256', '512', 'auto'].map(b => <option key={b} value={b}>{b === 'auto' ? 'buffer auto' : `${b} frames`}</option>)}
          </select>
          <button onClick={start}>{status?.running ? 'Reiniciar' : 'Iniciar'}</button>
          <button className="ghost" onClick={() => call('audio_stop')}>Parar</button>
        </div>
        {err && <p className="error">{err}</p>}
        <div className="row metrics">
          <div className="stat"><label>Estado</label><b className={status?.running ? 'ok' : 'warn'}>{status?.running ? 'rodando' : 'parado'}</b></div>
          <div className="stat"><label>Taxa</label><b>{status?.sample_rate ? `${status.sample_rate} Hz` : '–'}</b></div>
          <div className="stat"><label>Buffer</label><b>{status?.buffer_frames || '–'}</b></div>
          <div className="stat"><label>Latência de saída</label><b>{status ? `${status.output_latency_ms.toFixed(1)} ms` : '–'}</b></div>
          <div className="stat"><label>Erros</label><b className={status?.errors ? 'warn' : ''}>{status?.errors ?? 0}</b></div>
        </div>
        <div className="row">
          <label className="check"><input type="checkbox" checked={click} onChange={e => setClick(e.target.checked)} /> Click</label>
          <label className="slider">Volume <input type="range" min={0} max={1} step={0.01} value={gain} onChange={e => setGain(Number(e.target.value))} /></label>
          <label className="slider">Ajuste fino <input type="range" min={-50} max={50} step={0.5} value={offset} onChange={e => setOffset(Number(e.target.value))} />
            <span className="mono">{offset > 0 ? '+' : ''}{offset.toFixed(1)} ms</span></label>
          <button className="ghost small" onClick={() => setOffset(0)}>zerar</button>
        </div>
      </section>
    </main>
  )
}
