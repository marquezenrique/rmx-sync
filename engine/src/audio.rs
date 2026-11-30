//! Áudio (cpal) com relógio do Link.
//!
//! - Saída: passthrough da música (se houver entrada) + click de teste (+ efeitos nas
//!   próximas etapas), tudo posicionado pelo host time do Link.
//! - Entrada (opcional, ex.: VB-Cable/BlackHole com o master do Rekordbox): vai para um
//!   anel lock-free e passa por um detector de kick que mede a fase da música.
//!
//! Regras do callback: sem alocação, sem lock, sem I/O; parâmetros por atômicos.
//!
//! Quando um efeito na batida b deve soar (host time):
//!   - sem passthrough: time_at_beat(b) + ajuste_fino
//!   - com passthrough: time_at_beat(b) + atraso_da_música + atraso_do_passthrough + ajuste_fino
//! O atraso do passthrough é medido a cada buffer (acompanha sozinho); o atraso da
//! música (Rekordbox → cabo virtual, em relação à grade do Link) é medido pelos kicks
//! e fixado no botão Calibrar. POSITIVO = mais tarde.
use crate::link::LinkSync;
use crate::onset::KickDetector;
use crate::passthrough::{self, DriftReader, Frame, InputClock};
use crate::timing::{BufferClock, QUANTUM};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use rtrb::{Consumer, Producer, RingBuffer};
use rusty_link::{AblLink, HostTimeFilter, SessionState};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

fn f64_load(a: &AtomicU64) -> f64 {
    f64::from_bits(a.load(Ordering::Relaxed))
}
fn f64_store(a: &AtomicU64, v: f64) {
    a.store(v.to_bits(), Ordering::Relaxed)
}

/// Parâmetros escritos pela UI/MIDI e lidos pelo áudio.
pub struct Params {
    pub click_on: AtomicBool,
    /// f32 bits
    pub click_gain: AtomicU32,
    /// ajuste fino manual, µs; positivo = efeitos mais tarde
    pub offset_us: AtomicI64,
    /// atraso calibrado da música em relação à grade do Link, µs (só com passthrough)
    pub music_offset_us: AtomicI64,
    /// volume da música no passthrough (f32 bits)
    pub music_gain: AtomicU32,
    /// folga do anel de passthrough em µs
    pub margin_us: AtomicI64,
    /// som do click: false = bip, true = kick grave (gerador de teste)
    pub click_kick: AtomicBool,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            click_on: AtomicBool::new(true),
            click_gain: AtomicU32::new(0.5f32.to_bits()),
            offset_us: AtomicI64::new(0),
            music_offset_us: AtomicI64::new(0),
            music_gain: AtomicU32::new(1.0f32.to_bits()),
            margin_us: AtomicI64::new(5_000),
            click_kick: AtomicBool::new(false),
        }
    }
}

/// Medidas publicadas pelo áudio para a UI.
#[derive(Default)]
pub struct Stats {
    pub callbacks: AtomicU64,
    pub output_latency_us: AtomicI64,
    pub buffer_frames: AtomicU32,
    pub sample_rate: AtomicU32,
    pub errors: AtomicU64,
    pub last_beat_bits: AtomicU64,
    // entrada
    pub in_running: AtomicBool,
    pub in_callbacks: AtomicU64,
    pub in_latency_us: AtomicI64,
    pub in_buffer_frames: AtomicU32,
    pub in_buffer_max: AtomicU32,
    pub in_sample_rate: AtomicU32,
    pub in_overflows: AtomicU64,
    pub in_peak_bits: AtomicU32,
    /// host time de captura da amostra de entrada nº 0 (f64 bits) — atualizado a cada bloco
    pub in_origin_us: AtomicU64,
    // passthrough
    pub pass_delay_us: AtomicU64,
    pub pass_fill: AtomicU64,
    pub pass_drift_ppm: AtomicU64,
    pub pass_underruns: AtomicU64,
    pub pass_resyncs: AtomicU64,
    pub pass_primed: AtomicBool,
    /// deslocamento total aplicado aos efeitos no último buffer (f64 bits, µs)
    pub effective_offset_us: AtomicU64,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub host: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct KickReport {
    /// quantos kicks entraram na conta
    pub count: usize,
    /// erro do kick (captura) vs grade do Link, mediana, ms (positivo = kick atrasado)
    pub median_ms: f64,
    /// dispersão (meia distância interquartil), ms
    pub spread_ms: f64,
    /// últimos erros, ms (para o gráfico)
    pub recent_ms: Vec<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioStatus {
    pub running: bool,
    pub device: Option<String>,
    pub input_device: Option<String>,
    pub sample_rate: u32,
    pub buffer_frames: u32,
    pub output_latency_ms: f64,
    pub callbacks: u64,
    pub errors: u64,
    pub input_running: bool,
    pub input_sample_rate: u32,
    pub input_buffer_frames: u32,
    pub input_latency_ms: f64,
    pub input_peak: f32,
    pub input_overflows: u64,
    pub passthrough_primed: bool,
    /// atraso total entrada→saída medido pelos timestamps, ms
    pub passthrough_delay_ms: f64,
    pub passthrough_fill_frames: f64,
    pub passthrough_drift_ppm: f64,
    pub passthrough_underruns: u64,
    pub passthrough_resyncs: u64,
    pub kicks: KickReport,
    /// ajuste fino manual, ms
    pub offset_ms: f64,
    /// atraso da música calibrado, ms
    pub music_offset_ms: f64,
    /// deslocamento total aplicado agora aos efeitos, ms
    pub effective_offset_ms: f64,
    /// erro previsto efeitos − música na saída (mediana dos kicks − calibrado), ms.
    /// Só existe com passthrough e kicks suficientes.
    pub residual_ms: Option<f64>,
}

fn list_devices(input: bool) -> Vec<DeviceInfo> {
    let mut out = Vec::new();
    for host_id in cpal::available_hosts() {
        let Ok(host) = cpal::host_from_id(host_id) else { continue };
        let default = if input { host.default_input_device() } else { host.default_output_device() };
        let default_id = default.and_then(|d| d.id().ok()).map(|i| i.to_string());
        let devs = if input { host.input_devices() } else { host.output_devices() };
        if let Ok(devs) = devs {
            for d in devs {
                let id = d.id().map(|i| i.to_string()).unwrap_or_default();
                let name = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| id.clone());
                out.push(DeviceInfo { is_default: Some(&id) == default_id.as_ref(), id, name, host: format!("{host_id:?}") });
            }
        }
    }
    out
}

pub fn list_output_devices() -> Vec<DeviceInfo> {
    list_devices(false)
}

pub fn list_input_devices() -> Vec<DeviceInfo> {
    list_devices(true)
}

fn find_device(id: Option<&str>, input: bool) -> Result<cpal::Device, String> {
    if let Some(want) = id {
        for host_id in cpal::available_hosts() {
            let Ok(host) = cpal::host_from_id(host_id) else { continue };
            let devs = if input { host.input_devices() } else { host.output_devices() };
            if let Ok(devs) = devs {
                for d in devs {
                    if d.id().map(|i| i.to_string()).as_deref() == Ok(want) {
                        return Ok(d);
                    }
                }
            }
        }
        return Err(format!("dispositivo não encontrado: {want}"));
    }
    let host = cpal::default_host();
    let d = if input { host.default_input_device() } else { host.default_output_device() };
    d.ok_or_else(|| "sem dispositivo padrão".into())
}

/// Voz do click: senoide curta com envelope exponencial. Acento no 1.
struct Click {
    phase: f32,
    freq: f32,
    env: f32,
    decay: f32,
    kick: bool,
    t: f32,
}

impl Click {
    fn new(sr: f32) -> Self {
        Self { phase: 0.0, freq: 1000.0, env: 0.0, decay: (-1.0 / (0.03 * sr)).exp(), kick: false, t: 0.0 }
    }
    fn trigger(&mut self, accent: bool, kick: bool) {
        self.freq = if accent { 1600.0 } else { 1000.0 };
        self.env = 1.0;
        self.phase = 0.0;
        self.kick = kick;
        self.t = 0.0;
    }
    #[inline]
    fn next(&mut self, sr: f32) -> f32 {
        if self.env < 1e-4 {
            return 0.0;
        }
        if self.kick {
            // kick sintético (120→50 Hz), usado como "música" de teste
            self.t += 1.0 / sr;
            let f = 50.0 + 70.0 * (-self.t * 30.0).exp();
            let s = (self.phase * std::f32::consts::TAU).sin() * (-self.t * 12.0).exp();
            self.phase = (self.phase + f / sr).fract();
            if self.t > 0.4 { self.env = 0.0; }
            return s;
        }
        let s = (self.phase * std::f32::consts::TAU).sin() * self.env;
        self.phase = (self.phase + self.freq / sr).fract();
        self.env *= self.decay;
        s
    }
}

/// Estado da thread de saída.
struct OutRt {
    link: Arc<AblLink>,
    session: SessionState,
    filter: HostTimeFilter,
    sample_clock: u64,
    sr: f64,
    channels: usize,
    click: Click,
    params: Arc<Params>,
    stats: Arc<Stats>,
    pass: Option<(DriftReader, Arc<InputClock>, f64)>,
    last_click_beat: f64,
    #[cfg(test)]
    test_log: Vec<(u64, f64)>,
    #[cfg(test)]
    test_frames: u64,
}

impl OutRt {
    fn process<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], info: &cpal::OutputCallbackInfo) {
        let frames = out.len() / self.channels;
        let ts = info.timestamp();
        let out_lat_us = ts.playback.duration_since(ts.callback).as_micros() as i64;
        let host_now = self.filter.sample_time_to_host_time(self.link.clock_micros(), self.sample_clock);
        let play_us = (host_now + out_lat_us) as f64; // quando o 1º frame sai do DAC
        let mut offset = self.params.offset_us.load(Ordering::Relaxed) as f64;

        // passthrough: ajusta a malha e mede o atraso entrada→saída
        if let Some((reader, iclock, sr_in)) = self.pass.as_mut() {
            reader.margin = self.params.margin_us.load(Ordering::Relaxed) as f64 * *sr_in / 1e6;
            // relógio cru (sem filtro) dos dois lados: queremos o instante real da chegada
            let vf = iclock.virtual_fill(reader.consumed, self.link.clock_micros() as f64, *sr_in);
            reader.begin_block(frames, Some(vf));
            if reader.is_primed() {
                let origin = f64_load(&self.stats.in_origin_us);
                let cap_us = origin + reader.next_position() * 1e6 / *sr_in;
                let d = play_us - cap_us;
                let prev = f64_load(&self.stats.pass_delay_us);
                f64_store(&self.stats.pass_delay_us, if prev == 0.0 { d } else { prev + (d - prev) * 0.02 });
            }
            f64_store(&self.stats.pass_fill, reader.smoothed_fill());
            f64_store(&self.stats.pass_drift_ppm, reader.drift_ppm());
            self.stats.pass_underruns.store(reader.underruns, Ordering::Relaxed);
            self.stats.pass_resyncs.store(reader.resyncs, Ordering::Relaxed);
            self.stats.pass_primed.store(reader.is_primed(), Ordering::Relaxed);
            if reader.is_primed() {
                // efeitos acompanham a música: atraso da música + passthrough (medido agora)
                offset += self.params.music_offset_us.load(Ordering::Relaxed) as f64
                    + f64_load(&self.stats.pass_delay_us);
            }
        }
        f64_store(&self.stats.effective_offset_us, offset);
        // Um evento na batida b deve SOAR em time_at_beat(b) + offset.
        let clock = BufferClock { first_frame_us: play_us - offset, sample_rate: self.sr, frames };

        self.render(out, clock);
        self.sample_clock += frames as u64;
        self.stats.callbacks.fetch_add(1, Ordering::Relaxed);
        self.stats.output_latency_us.store(out_lat_us, Ordering::Relaxed);
        self.stats.buffer_frames.store(frames as u32, Ordering::Relaxed);
    }

    /// Renderiza um buffer dado o host time "musical" do primeiro frame.
    fn render<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], clock: BufferClock) {
        let frames = clock.frames;
        self.link.capture_audio_session_state(&mut self.session);

        // Próxima batida inteira ainda não tocada que cai antes do fim deste buffer.
        // Guardar a última batida tocada evita perder/duplicar batidas que caem
        // exatamente na fronteira entre dois buffers.
        let b0 = self.session.beat_at_time(clock.first_frame_us as i64, QUANTUM);
        let b1 = self.session.beat_at_time(clock.end_us() as i64, QUANTUM);
        let mut trig_frame: isize = -1;
        let mut trig_accent = false;
        let mut next_int = self.last_click_beat + 1.0;
        // primeira vez, ou a timeline pulou (tempo/fase mudou): recomeça na próxima batida
        if !next_int.is_finite() || next_int < b0 - 1.0 || next_int > b1 + 8.0 {
            next_int = b0.ceil();
        }
        if next_int < b1 {
            let t = self.session.time_at_beat(next_int, QUANTUM) as f64;
            let f = clock.frame_at(t).ceil().max(0.0);
            if f < frames as f64 {
                trig_frame = f as isize;
                trig_accent = next_int.rem_euclid(QUANTUM) == 0.0;
                self.last_click_beat = next_int;
            }
        }

        let click_on = self.params.click_on.load(Ordering::Relaxed);
        let gain = f32::from_bits(self.params.click_gain.load(Ordering::Relaxed));
        let mgain = f32::from_bits(self.params.music_gain.load(Ordering::Relaxed));
        let sr = self.sr as f32;
        let ch = self.channels;
        for (i, frame) in out.chunks_mut(ch).enumerate() {
            if i as isize == trig_frame && click_on {
                self.click.trigger(trig_accent, self.params.click_kick.load(Ordering::Relaxed));
            }
            let c = self.click.next(sr) * gain;
            let m: Frame = match self.pass.as_mut() {
                Some((r, _, _)) => r.next(),
                None => [0.0; 2],
            };
            let (l, r) = (m[0] * mgain + c, m[1] * mgain + c);
            if ch == 1 {
                frame[0] = T::from_sample(0.5 * (l + r));
            } else {
                frame[0] = T::from_sample(l);
                frame[1] = T::from_sample(r);
                for s in frame.iter_mut().skip(2) {
                    *s = T::from_sample(0.0f32);
                }
            }
        }

        self.stats.last_beat_bits.store(b0.to_bits(), Ordering::Relaxed);
        #[cfg(test)]
        if trig_frame >= 0 {
            self.test_log.push((self.test_frames + trig_frame as u64, next_int));
        }
        #[cfg(test)]
        {
            self.test_frames += frames as u64;
        }
    }
}

/// Kick detectado: host time (µs) em que o kick foi capturado, e força.
pub type KickEvent = (f64, f32);

/// Estado da thread de entrada.
struct InRt {
    link: Arc<AblLink>,
    filter: HostTimeFilter,
    sample_clock: u64,
    sr: f64,
    channels: usize,
    prod: Producer<Frame>,
    iclock: Arc<InputClock>,
    kick: KickDetector,
    kicks: Producer<KickEvent>,
    stats: Arc<Stats>,
    peak: f32,
}

impl InRt {
    fn process<T: SizedSample>(&mut self, data: &[T], info: &cpal::InputCallbackInfo)
    where
        f32: FromSample<T>,
    {
        let frames = data.len() / self.channels;
        let ts = info.timestamp();
        let in_lat_us = ts.callback.duration_since(ts.capture).as_micros() as i64;
        let host_now = self.filter.sample_time_to_host_time(self.link.clock_micros(), self.sample_clock) as f64;
        let cap_first = host_now - in_lat_us as f64; // captura do 1º frame do bloco
        f64_store(&self.stats.in_origin_us, cap_first - self.sample_clock as f64 * 1e6 / self.sr);

        for (i, f) in data.chunks(self.channels).enumerate() {
            let l: f32 = f[0].to_sample();
            let r: f32 = if self.channels > 1 { f[1].to_sample() } else { l };
            if self.prod.push([l, r]).is_err() {
                self.stats.in_overflows.fetch_add(1, Ordering::Relaxed);
            }
            self.peak = self.peak.max(l.abs()).max(r.abs());
            if let Some((back, strength)) = self.kick.process(0.5 * (l + r)) {
                let t = cap_first + (i as f64 - back as f64) * 1e6 / self.sr;
                let _ = self.kicks.push((t, strength));
            }
        }
        self.sample_clock += frames as u64;
        self.iclock.publish(self.sample_clock, self.link.clock_micros() as f64);

        self.stats.in_callbacks.fetch_add(1, Ordering::Relaxed);
        self.stats.in_latency_us.store(in_lat_us, Ordering::Relaxed);
        self.stats.in_buffer_frames.store(frames as u32, Ordering::Relaxed);
        self.stats.in_buffer_max.fetch_max(frames as u32, Ordering::Relaxed);
        // pico com queda lenta, para o medidor
        let prev = f32::from_bits(self.stats.in_peak_bits.load(Ordering::Relaxed));
        self.stats.in_peak_bits.store(self.peak.max(prev * 0.9).to_bits(), Ordering::Relaxed);
        self.peak = 0.0;
    }
}

/// Análise de fase dos kicks (thread de UI, fora do áudio).
struct KickAnalysis {
    cons: Option<Consumer<KickEvent>>,
    errors: VecDeque<f64>,
}

impl KickAnalysis {
    const KEEP: usize = 48;

    fn drain(&mut self, link: &AblLink) {
        let Some(cons) = self.cons.as_mut() else { return };
        let mut ts = Vec::new();
        while let Ok((t, _strength)) = cons.pop() {
            ts.push(t);
        }
        let mut st = SessionState::new();
        link.capture_app_session_state(&mut st);
        for t in ts {
            self.push_error(&st, t);
        }
    }

    fn push_error(&mut self, st: &SessionState, t: f64) {
        let beat = st.beat_at_time(t as i64, QUANTUM);
        let nearest = beat.round();
        let e_ms = (t - st.time_at_beat(nearest, QUANTUM) as f64) / 1000.0;
        // kicks longe da grade (> 1/4 de batida) são contratempo/ruído
        let quarter_ms = 60_000.0 / st.tempo() / 4.0;
        if e_ms.abs() < quarter_ms {
            self.errors.push_back(e_ms);
            if self.errors.len() > Self::KEEP {
                self.errors.pop_front();
            }
        }
    }

    fn report(&self) -> KickReport {
        if self.errors.is_empty() {
            return KickReport::default();
        }
        let mut v: Vec<f64> = self.errors.iter().copied().collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
        KickReport {
            count: v.len(),
            median_ms: q(0.5),
            spread_ms: (q(0.75) - q(0.25)) / 2.0,
            recent_ms: self.errors.iter().rev().take(24).copied().collect(),
        }
    }

    fn reset(&mut self) {
        self.errors.clear();
    }
}

enum Cmd {
    Start {
        output: Option<String>,
        input: Option<String>,
        buffer: Option<u32>,
        reply: mpsc::Sender<Result<String, String>>,
    },
    Stop,
}

/// Dono das streams. `cpal::Stream` não é `Send` em todos os backends, então as
/// streams vivem numa thread própria controlada por mensagens.
pub struct AudioEngine {
    tx: mpsc::Sender<Cmd>,
    pub params: Arc<Params>,
    pub stats: Arc<Stats>,
    link: Arc<AblLink>,
    running: Arc<AtomicBool>,
    names: Arc<Mutex<(Option<String>, Option<String>)>>,
    analysis: Arc<Mutex<KickAnalysis>>,
}

impl AudioEngine {
    pub fn new(link: &LinkSync) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let params = Arc::new(Params::default());
        let stats = Arc::new(Stats::default());
        let running = Arc::new(AtomicBool::new(false));
        let names = Arc::new(Mutex::new((None, None)));
        let analysis = Arc::new(Mutex::new(KickAnalysis { cons: None, errors: VecDeque::new() }));
        let (p, s, r, l, nm, an) =
            (params.clone(), stats.clone(), running.clone(), link.raw().clone(), names.clone(), analysis.clone());
        thread::Builder::new()
            .name("rmx-audio-host".into())
            .spawn(move || {
                let mut streams: Vec<cpal::Stream> = Vec::new();
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        Cmd::Stop => {
                            streams.clear();
                            r.store(false, Ordering::Relaxed);
                            s.in_running.store(false, Ordering::Relaxed);
                        }
                        Cmd::Start { output, input, buffer, reply } => {
                            streams.clear();
                            s.in_running.store(false, Ordering::Relaxed);
                            match build_all(output.as_deref(), input.as_deref(), buffer, l.clone(), p.clone(), s.clone()) {
                                Ok((st, out_name, in_name, kick_cons)) => {
                                    streams = st;
                                    r.store(true, Ordering::Relaxed);
                                    s.in_running.store(in_name.is_some(), Ordering::Relaxed);
                                    *nm.lock().unwrap() = (Some(out_name.clone()), in_name);
                                    let mut a = an.lock().unwrap();
                                    a.cons = kick_cons;
                                    a.reset();
                                    let _ = reply.send(Ok(out_name));
                                }
                                Err(e) => {
                                    r.store(false, Ordering::Relaxed);
                                    let _ = reply.send(Err(e));
                                }
                            }
                        }
                    }
                }
                drop(streams);
            })
            .expect("thread de áudio");
        Self { tx, params, stats, link: link.raw().clone(), running, names, analysis }
    }

    /// Inicia (ou reinicia) as streams. `input = None` = sem passthrough.
    pub fn start(&self, output: Option<String>, input: Option<String>, buffer: Option<u32>) -> Result<String, String> {
        let (reply, rx) = mpsc::channel();
        self.tx.send(Cmd::Start { output, input, buffer, reply }).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn reset_kicks(&self) {
        self.analysis.lock().unwrap().reset();
    }

    /// Fixa o atraso da música = mediana dos kicks medidos. Devolve o valor em ms.
    pub fn calibrate(&self) -> Option<f64> {
        let st = self.status();
        if !(st.input_running && st.passthrough_primed && st.kicks.count >= 8) {
            return None;
        }
        let m = st.kicks.median_ms;
        self.params.music_offset_us.store((m * 1000.0).round() as i64, Ordering::Relaxed);
        Some(m)
    }

    pub fn status(&self) -> AudioStatus {
        let kicks = {
            let mut a = self.analysis.lock().unwrap();
            a.drain(&self.link);
            a.report()
        };
        let s = &self.stats;
        let names = self.names.lock().unwrap().clone();
        let in_running = s.in_running.load(Ordering::Relaxed);
        let primed = s.pass_primed.load(Ordering::Relaxed);
        let delay_ms = f64_load(&s.pass_delay_us) / 1000.0;
        let offset_ms = self.params.offset_us.load(Ordering::Relaxed) as f64 / 1000.0;
        let music_ms = self.params.music_offset_us.load(Ordering::Relaxed) as f64 / 1000.0;
        let residual = (in_running && primed && kicks.count >= 8).then(|| music_ms + offset_ms - kicks.median_ms);
        AudioStatus {
            running: self.running.load(Ordering::Relaxed),
            device: names.0,
            input_device: names.1,
            sample_rate: s.sample_rate.load(Ordering::Relaxed),
            buffer_frames: s.buffer_frames.load(Ordering::Relaxed),
            output_latency_ms: s.output_latency_us.load(Ordering::Relaxed) as f64 / 1000.0,
            callbacks: s.callbacks.load(Ordering::Relaxed),
            errors: s.errors.load(Ordering::Relaxed),
            input_running: in_running,
            input_sample_rate: s.in_sample_rate.load(Ordering::Relaxed),
            input_buffer_frames: s.in_buffer_frames.load(Ordering::Relaxed),
            input_latency_ms: s.in_latency_us.load(Ordering::Relaxed) as f64 / 1000.0,
            input_peak: f32::from_bits(s.in_peak_bits.load(Ordering::Relaxed)),
            input_overflows: s.in_overflows.load(Ordering::Relaxed),
            passthrough_primed: primed,
            passthrough_delay_ms: delay_ms,
            passthrough_fill_frames: f64_load(&s.pass_fill),
            passthrough_drift_ppm: f64_load(&s.pass_drift_ppm),
            passthrough_underruns: s.pass_underruns.load(Ordering::Relaxed),
            passthrough_resyncs: s.pass_resyncs.load(Ordering::Relaxed),
            kicks,
            offset_ms,
            music_offset_ms: music_ms,
            effective_offset_ms: f64_load(&s.effective_offset_us) / 1000.0,
            residual_ms: residual,
        }
    }
}

type Built = (Vec<cpal::Stream>, String, Option<String>, Option<Consumer<KickEvent>>);

fn build_all(
    output: Option<&str>,
    input: Option<&str>,
    buffer: Option<u32>,
    link: Arc<AblLink>,
    params: Arc<Params>,
    stats: Arc<Stats>,
) -> Result<Built, String> {
    let out_dev = find_device(output, false)?;
    let out_name = out_dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "?".into());
    let out_def = out_dev.default_output_config().map_err(|e| e.to_string())?;
    let mut out_cfg: cpal::StreamConfig = out_def.config();
    if let Some(b) = buffer {
        out_cfg.buffer_size = cpal::BufferSize::Fixed(b);
    }
    stats.sample_rate.store(out_cfg.sample_rate, Ordering::Relaxed);

    let mut streams = Vec::new();
    let mut in_name = None;
    let mut kick_cons = None;
    let mut pass = None;

    if let Some(in_id) = input {
        let in_dev = find_device(Some(in_id), true)?;
        in_name = Some(in_dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "?".into()));
        let in_def = in_dev.default_input_config().map_err(|e| e.to_string())?;
        let mut in_cfg: cpal::StreamConfig = in_def.config();
        if let Some(b) = buffer {
            in_cfg.buffer_size = cpal::BufferSize::Fixed(b);
        }
        let sr_in = in_cfg.sample_rate as f64;
        stats.in_sample_rate.store(in_cfg.sample_rate, Ordering::Relaxed);
        stats.in_buffer_max.store(0, Ordering::Relaxed);
        stats.in_overflows.store(0, Ordering::Relaxed);
        f64_store(&stats.pass_delay_us, 0.0);
        let (prod, cons) = passthrough::channel((sr_in * 2.0) as usize); // 2 s de folga
        let (kprod, kcons) = RingBuffer::<KickEvent>::new(256);
        let iclock = Arc::new(InputClock::default());
        let rt = InRt {
            link: link.clone(),
            filter: HostTimeFilter::new(),
            sample_clock: 0,
            sr: sr_in,
            channels: in_cfg.channels as usize,
            prod,
            iclock: iclock.clone(),
            kick: KickDetector::new(sr_in as f32),
            kicks: kprod,
            stats: stats.clone(),
            peak: 0.0,
        };
        let st = match in_def.sample_format() {
            cpal::SampleFormat::F32 => run_in::<f32>(&in_dev, in_cfg, rt, stats.clone()),
            cpal::SampleFormat::I16 => run_in::<i16>(&in_dev, in_cfg, rt, stats.clone()),
            cpal::SampleFormat::I32 => run_in::<i32>(&in_dev, in_cfg, rt, stats.clone()),
            cpal::SampleFormat::U16 => run_in::<u16>(&in_dev, in_cfg, rt, stats.clone()),
            f => Err(format!("formato de entrada não suportado: {f:?}")),
        }?;
        let reader = DriftReader::new(cons, sr_in, out_cfg.sample_rate as f64, sr_in * 0.02);
        pass = Some((reader, iclock, sr_in));
        kick_cons = Some(kcons);
        streams.push(st);
    }

    let rt = OutRt {
        link,
        session: SessionState::new(),
        filter: HostTimeFilter::new(),
        sample_clock: 0,
        sr: out_cfg.sample_rate as f64,
        channels: out_cfg.channels as usize,
        click: Click::new(out_cfg.sample_rate as f32),
        params,
        stats: stats.clone(),
        pass,
        last_click_beat: f64::NEG_INFINITY,
        #[cfg(test)]
        test_log: Vec::new(),
        #[cfg(test)]
        test_frames: 0,
    };
    let st = match out_def.sample_format() {
        cpal::SampleFormat::F32 => run_out::<f32>(&out_dev, out_cfg, rt, stats.clone()),
        cpal::SampleFormat::I16 => run_out::<i16>(&out_dev, out_cfg, rt, stats.clone()),
        cpal::SampleFormat::I32 => run_out::<i32>(&out_dev, out_cfg, rt, stats.clone()),
        cpal::SampleFormat::U16 => run_out::<u16>(&out_dev, out_cfg, rt, stats.clone()),
        f => Err(format!("formato de saída não suportado: {f:?}")),
    }?;
    streams.push(st);
    for s in &streams {
        s.play().map_err(|e| e.to_string())?;
    }
    Ok((streams, out_name, in_name, kick_cons))
}

fn run_out<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut rt: OutRt,
    stats: Arc<Stats>,
) -> Result<cpal::Stream, String> {
    device
        .build_output_stream(
            config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| rt.process(data, info),
            move |e| {
                stats.errors.fetch_add(1, Ordering::Relaxed);
                eprintln!("erro de áudio (saída): {e}");
            },
            None,
        )
        .map_err(|e| e.to_string())
}

fn run_in<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut rt: InRt,
    stats: Arc<Stats>,
) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], info: &cpal::InputCallbackInfo| rt.process(data, info),
            move |e| {
                stats.errors.fetch_add(1, Ordering::Relaxed);
                eprintln!("erro de áudio (entrada): {e}");
            },
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out_rt(link: &Arc<AblLink>, sr: f64, offset_us: i64) -> OutRt {
        let params = Arc::new(Params::default());
        params.offset_us.store(offset_us, Ordering::Relaxed);
        OutRt {
            link: link.clone(),
            session: SessionState::new(),
            filter: HostTimeFilter::new(),
            sample_clock: 0,
            sr,
            channels: 2,
            click: Click::new(sr as f32),
            params,
            stats: Arc::new(Stats::default()),
            pass: None,
            last_click_beat: f64::NEG_INFINITY,
            test_log: Vec::new(),
            test_frames: 0,
        }
    }

    /// Simula `process`: o 1º frame de cada buffer SOA em `play_us`.
    fn run(rt: &mut OutRt, t0_play: f64, buf: usize, seconds: f64) {
        let mut out = vec![0f32; buf * 2];
        let total = (rt.sr * seconds) as usize;
        let mut done = 0;
        while done < total {
            let play = t0_play + done as f64 * 1e6 / rt.sr;
            let offset = rt.params.offset_us.load(Ordering::Relaxed) as f64;
            let clock = BufferClock { first_frame_us: play - offset, sample_rate: rt.sr, frames: buf };
            rt.render(&mut out, clock);
            done += buf;
        }
    }

    /// O click de cada batida cai no frame exato, sem perder nem duplicar batidas
    /// nas bordas dos buffers, com vários tamanhos de buffer.
    #[test]
    fn click_lands_on_exact_frame_across_buffers() {
        for (n, &buf) in [64usize, 128, 256, 441, 512, 1024].iter().cycle().take(60).enumerate() {
            let link = Arc::new(AblLink::new(127.0 + n as f64 * 0.37));
            let sr = 48_000.0;
            let mut rt = out_rt(&link, sr, 0);
            // posições iniciais variadas, inclusive frações de frame
            let t0 = link.clock_micros() as f64 + 10_000.0 + n as f64 * 3_333.3;
            run(&mut rt, t0, buf, 5.0);
            let mut st = SessionState::new();
            link.capture_app_session_state(&mut st);
            let b_first = st.beat_at_time(t0 as i64, QUANTUM).ceil();
            let b_last = st.beat_at_time((t0 + rt.test_frames as f64 * 1e6 / sr) as i64, QUANTUM);
            assert_eq!(rt.test_log.len(), (b_last.floor() - b_first + 1.0) as usize, "buf {buf}");
            for (frame, beat) in &rt.test_log {
                let want = (st.time_at_beat(*beat, QUANTUM) as f64 - t0) * sr / 1e6;
                // o click sai no 1º frame em ou depois do instante exato: erro em [0, 1) frame
                let e = *frame as f64 - want;
                assert!((-1e-6..1.0 + 1e-6).contains(&e), "buf {buf} batida {beat}: {e}");
            }
        }
    }

    /// Ajuste positivo = click MAIS TARDE, exatamente o valor do ajuste.
    #[test]
    fn positive_offset_delays_events() {
        let link = Arc::new(AblLink::new(120.0));
        let sr = 48_000.0;
        let t0 = link.clock_micros() as f64 + 10_000.0;
        let mut a = out_rt(&link, sr, 0);
        let mut b = out_rt(&link, sr, 25_000);
        run(&mut a, t0, 256, 3.0);
        run(&mut b, t0, 256, 3.0);
        let fa = a.test_log[1].0 as f64;
        let fb = b.test_log.iter().find(|(_, beat)| *beat == a.test_log[1].1).unwrap().0 as f64;
        let delay_ms = (fb - fa) / sr * 1000.0;
        assert!((delay_ms - 25.0).abs() < 0.05, "atraso {delay_ms} ms");
    }

    /// Música com kicks 17 ms atrasados em relação à grade do Link: a análise
    /// (detector + conversão para host time) tem que achar ~17 ms.
    #[test]
    fn kick_analysis_finds_music_offset() {
        let link = Arc::new(AblLink::new(126.0));
        let mut st = SessionState::new();
        link.capture_app_session_state(&mut st);
        let sr = 48_000.0f64;
        let true_offset_us = 17_000.0;
        let t_start = link.clock_micros() as f64; // host time do 1º frame capturado
        let n = (sr * 20.0) as usize;
        // monta o sinal: kick em cada batida inteira + atraso
        let mut sig = vec![0f32; n];
        let first_beat = st.beat_at_time(t_start as i64, QUANTUM).ceil() as i64;
        for b in first_beat.. {
            let t = st.time_at_beat(b as f64, QUANTUM) as f64 + true_offset_us;
            let i0 = ((t - t_start) * sr / 1e6).round() as i64;
            if i0 as usize >= n { break; }
            for k in 0..6000usize {
                let i = i0 as usize + k;
                if i >= n { break; }
                let tt = k as f32 / sr as f32;
                let f = 50.0 + 70.0 * (-tt * 30.0).exp();
                sig[i] += (std::f32::consts::TAU * f * tt).sin() * (-tt * 12.0).exp() * 0.8;
            }
        }
        let mut det = KickDetector::new(sr as f32);
        let mut an = KickAnalysis { cons: None, errors: VecDeque::new() };
        for (i, &x) in sig.iter().enumerate() {
            if let Some((back, _)) = det.process(x) {
                let t = t_start + (i as f64 - back as f64) * 1e6 / sr;
                an.push_error(&st, t);
            }
        }
        let r = an.report();
        assert!(r.count >= 30, "kicks: {}", r.count);
        assert!((r.median_ms - 17.0).abs() < 1.5, "mediana {} ms", r.median_ms);
        assert!(r.spread_ms < 0.5, "dispersão {} ms", r.spread_ms);
    }
}
