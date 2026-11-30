import { invoke } from '@tauri-apps/api/core'

export type LinkSnapshot = {
  enabled: boolean; peers: number; tempo: number; beat: number; phase: number
  beat_in_bar: number; is_playing: boolean; start_stop_sync: boolean; host_time_us: number
}
export type DeviceInfo = { id: string; name: string; host: string; is_default: boolean }
export type KickReport = { count: number; median_ms: number; spread_ms: number; recent_ms: number[] }
export type AudioStatus = {
  running: boolean; device: string | null; input_device: string | null; sample_rate: number; buffer_frames: number
  output_latency_ms: number; callbacks: number; errors: number
  input_running: boolean; input_sample_rate: number; input_buffer_frames: number; input_latency_ms: number
  input_peak: number; input_overflows: number
  passthrough_primed: boolean; passthrough_delay_ms: number; passthrough_fill_frames: number
  passthrough_drift_ppm: number; passthrough_underruns: number; passthrough_resyncs: number
  kicks: KickReport; offset_ms: number; music_offset_ms: number; effective_offset_ms: number; residual_ms: number | null
}

const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window

// Simulação para abrir a UI no navegador sem o app (só desenvolvimento).
const mock = (() => {
  const t0 = performance.now(); let tempo = 128; let enabled = true
  return {
    link_snapshot: (): LinkSnapshot => {
      const beat = ((performance.now() - t0) / 1000) * (tempo / 60)
      const phase = beat % 4
      return { enabled, peers: 1, tempo, beat, phase, beat_in_bar: Math.floor(phase) + 1, is_playing: true, start_stop_sync: false, host_time_us: 0 }
    },
    link_enable: ({ on }: { on: boolean }) => { enabled = on },
    link_set_tempo: ({ bpm }: { bpm: number }) => { tempo = bpm },
    audio_devices: (): DeviceInfo[] => [
      { id: 'wasapi:scarlett', name: 'Scarlett Solo 4th Gen', host: 'Wasapi', is_default: false },
      { id: 'wasapi:speakers', name: 'Alto-falantes (Realtek)', host: 'Wasapi', is_default: true }],
    audio_inputs: (): DeviceInfo[] => [
      { id: 'wasapi:cable', name: 'CABLE Output (VB-Audio Virtual Cable)', host: 'Wasapi', is_default: false },
      { id: 'wasapi:mic', name: 'Microfone (Realtek)', host: 'Wasapi', is_default: true }],
    audio_start: () => 'Alto-falantes (Realtek)',
    audio_status: (): AudioStatus => {
      const r = Array.from({ length: 24 }, (_, i) => 15.6 + Math.sin(i * 1.7) * 0.4)
      return {
        running: true, device: 'Scarlett Solo 4th Gen', input_device: 'CABLE Output (VB-Audio Virtual Cable)', sample_rate: 48000, buffer_frames: 480,
        output_latency_ms: 20.3, callbacks: 1234, errors: 0, input_running: true, input_sample_rate: 48000, input_buffer_frames: 480,
        input_latency_ms: 10.1, input_peak: 0.62, input_overflows: 0, passthrough_primed: true, passthrough_delay_ms: 41.8,
        passthrough_fill_frames: 1490, passthrough_drift_ppm: 23, passthrough_underruns: 0, passthrough_resyncs: 1,
        kicks: { count: 48, median_ms: 15.7, spread_ms: 0.3, recent_ms: r }, offset_ms: 0, music_offset_ms: 15.5, effective_offset_ms: 57.3, residual_ms: -0.2,
      }
    },
    calibrate: () => 15.7,
  } as unknown as Record<string, (a: never) => unknown>
})()

export function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (inTauri) return invoke<T>(cmd, args)
  const f = mock[cmd]
  return Promise.resolve((f ? f(args as never) : undefined) as T)
}
