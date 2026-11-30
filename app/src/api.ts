import { invoke } from '@tauri-apps/api/core'

export type LinkSnapshot = {
  enabled: boolean; peers: number; tempo: number; beat: number; phase: number
  beat_in_bar: number; is_playing: boolean; start_stop_sync: boolean; host_time_us: number
}
export type DeviceInfo = { id: string; name: string; host: string; is_default: boolean }
export type AudioStatus = {
  running: boolean; device: string | null; sample_rate: number; buffer_frames: number
  output_latency_ms: number; callbacks: number; errors: number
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
    audio_start: () => 'Alto-falantes (Realtek)',
    audio_status: (): AudioStatus => ({ running: true, device: 'Alto-falantes (Realtek)', sample_rate: 48000, buffer_frames: 256, output_latency_ms: 10.7, callbacks: 1234, errors: 0 }),
  } as unknown as Record<string, (a: never) => unknown>
})()

export function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (inTauri) return invoke<T>(cmd, args)
  const f = mock[cmd]
  return Promise.resolve((f ? f(args as never) : undefined) as T)
}
