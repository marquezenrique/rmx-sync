//! Saída de áudio (cpal) com relógio do Link.
//!
//! Etapa 1: só um click (metrônomo) travado na sessão Link, para conferir de ouvido
//! e por medição que a fase bate com o Rekordbox. As próximas etapas penduram
//! passthrough, X-Pad e Noise neste mesmo callback.
//!
//! Regras do callback (thread de áudio):
//! - sem alocação, sem lock, sem I/O;
//! - parâmetros chegam por atômicos;
//! - o host time de cada frame = relógio do Link filtrado + latência de saída + offset manual.
use crate::link::LinkSync;
use crate::timing::{BufferClock, QUANTUM};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use rusty_link::{AblLink, HostTimeFilter, SessionState};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

/// Parâmetros escritos pela UI/MIDI e lidos pelo áudio.
pub struct Params {
    pub click_on: AtomicBool,
    /// Ganho do click em f32 (bits).
    pub click_gain: AtomicU32,
    /// Offset manual de calibração em µs (positivo = efeitos saem mais tarde).
    pub offset_us: AtomicI64,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            click_on: AtomicBool::new(true),
            click_gain: AtomicU32::new(0.5f32.to_bits()),
            offset_us: AtomicI64::new(0),
        }
    }
}

/// Medidas que o áudio publica para a UI.
#[derive(Default)]
pub struct Stats {
    pub callbacks: AtomicU64,
    pub output_latency_us: AtomicI64,
    pub buffer_frames: AtomicU32,
    pub sample_rate: AtomicU32,
    pub errors: AtomicU64,
    /// Batida do primeiro frame do último buffer (f64 bits) — no instante em que soa.
    pub last_beat_bits: AtomicU64,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub host: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioStatus {
    pub running: bool,
    pub device: Option<String>,
    pub sample_rate: u32,
    pub buffer_frames: u32,
    pub output_latency_ms: f64,
    pub callbacks: u64,
    pub errors: u64,
}

pub fn list_output_devices() -> Vec<DeviceInfo> {
    let mut out = Vec::new();
    for host_id in cpal::available_hosts() {
        let Ok(host) = cpal::host_from_id(host_id) else { continue };
        let default_id = host.default_output_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
        if let Ok(devs) = host.output_devices() {
            for d in devs {
                let id = d.id().map(|i| i.to_string()).unwrap_or_default();
                let name = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| id.clone());
                out.push(DeviceInfo { is_default: Some(&id) == default_id.as_ref(), id, name, host: format!("{host_id:?}") });
            }
        }
    }
    out
}

fn find_output_device(id: Option<&str>) -> Result<cpal::Device, String> {
    if let Some(want) = id {
        for host_id in cpal::available_hosts() {
            let Ok(host) = cpal::host_from_id(host_id) else { continue };
            if let Ok(devs) = host.output_devices() {
                for d in devs {
                    if d.id().map(|i| i.to_string()).as_deref() == Ok(want) {
                        return Ok(d);
                    }
                }
            }
        }
        return Err(format!("dispositivo não encontrado: {want}"));
    }
    cpal::default_host().default_output_device().ok_or_else(|| "sem dispositivo de saída".into())
}

/// Voz do click: senoide curta com envelope exponencial. Acento no 1.
struct Click {
    phase: f32,
    freq: f32,
    env: f32,
    decay: f32,
}

impl Click {
    fn new(sr: f32) -> Self {
        Self { phase: 0.0, freq: 1000.0, env: 0.0, decay: (-1.0 / (0.03 * sr)).exp() }
    }
    fn trigger(&mut self, accent: bool) {
        self.freq = if accent { 1600.0 } else { 1000.0 };
        self.env = 1.0;
        self.phase = 0.0;
    }
    #[inline]
    fn next(&mut self, sr: f32) -> f32 {
        if self.env < 1e-4 {
            return 0.0;
        }
        let s = (self.phase * std::f32::consts::TAU).sin() * self.env;
        self.phase = (self.phase + self.freq / sr).fract();
        self.env *= self.decay;
        s
    }
}

struct Rt {
    link: Arc<AblLink>,
    session: SessionState,
    filter: HostTimeFilter,
    sample_clock: u64,
    sr: f64,
    channels: usize,
    click: Click,
    params: Arc<Params>,
    stats: Arc<Stats>,
    #[cfg(test)]
    test_log: Vec<(u64, f64)>,
    #[cfg(test)]
    test_frames: u64,
}

impl Rt {
    fn process<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], info: &cpal::OutputCallbackInfo) {
        let frames = out.len() / self.channels;
        let ts = info.timestamp();
        let out_lat_us = ts.playback.duration_since(ts.callback).as_micros() as i64;
        let host_now = self.filter.sample_time_to_host_time(self.link.clock_micros(), self.sample_clock);
        let offset = self.params.offset_us.load(Ordering::Relaxed);
        let clock = BufferClock {
            first_frame_us: (host_now + out_lat_us + offset) as f64,
            sample_rate: self.sr,
            frames,
        };
        self.render(out, clock);
        self.sample_clock += frames as u64;
        self.stats.callbacks.fetch_add(1, Ordering::Relaxed);
        self.stats.output_latency_us.store(out_lat_us, Ordering::Relaxed);
        self.stats.buffer_frames.store(frames as u32, Ordering::Relaxed);
    }

    /// Renderiza um buffer dado o host time do primeiro frame. Separado de `process`
    /// para ser testável sem placa de som.
    fn render<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], clock: BufferClock) {
        let frames = clock.frames;
        self.link.capture_audio_session_state(&mut self.session);

        // Batidas inteiras que caem dentro deste buffer -> frame exato do click.
        let b0 = self.session.beat_at_time(clock.first_frame_us as i64, QUANTUM);
        let b1 = self.session.beat_at_time(clock.end_us() as i64, QUANTUM);
        let mut trig_frame: isize = -1;
        let mut trig_accent = false;
        let next_int = b0.ceil();
        if next_int < b1 {
            let t = self.session.time_at_beat(next_int, QUANTUM) as f64;
            let f = clock.frame_at(t).round();
            if (0.0..frames as f64).contains(&f) {
                trig_frame = f as isize;
                trig_accent = next_int.rem_euclid(QUANTUM) == 0.0;
            }
        }

        let click_on = self.params.click_on.load(Ordering::Relaxed);
        let gain = f32::from_bits(self.params.click_gain.load(Ordering::Relaxed));
        let sr = self.sr as f32;
        for (i, frame) in out.chunks_mut(self.channels).enumerate() {
            if i as isize == trig_frame && click_on {
                self.click.trigger(trig_accent);
            }
            let s = self.click.next(sr) * gain;
            for ch in frame.iter_mut() {
                *ch = T::from_sample(s);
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

enum Cmd {
    Start { device: Option<String>, buffer: Option<u32>, reply: mpsc::Sender<Result<String, String>> },
    Stop,
}

/// Dono da stream de áudio. A `cpal::Stream` não é `Send` em todos os backends,
/// então ela vive numa thread própria e é controlada por mensagens.
pub struct AudioEngine {
    tx: mpsc::Sender<Cmd>,
    pub params: Arc<Params>,
    pub stats: Arc<Stats>,
    running: Arc<AtomicBool>,
    device: Arc<std::sync::Mutex<Option<String>>>,
}

impl AudioEngine {
    pub fn new(link: &LinkSync) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let params = Arc::new(Params::default());
        let stats = Arc::new(Stats::default());
        let running = Arc::new(AtomicBool::new(false));
        let device = Arc::new(std::sync::Mutex::new(None));
        let (p, s, r, l, dname) = (params.clone(), stats.clone(), running.clone(), link.raw().clone(), device.clone());
        thread::Builder::new()
            .name("rmx-audio-host".into())
            .spawn(move || {
                let mut stream: Option<cpal::Stream> = None;
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        Cmd::Stop => {
                            stream = None;
                            r.store(false, Ordering::Relaxed);
                        }
                        Cmd::Start { device, buffer, reply } => {
                            stream = None;
                            let res = build_stream(device.as_deref(), buffer, l.clone(), p.clone(), s.clone());
                            match res {
                                Ok((st, name)) => {
                                    stream = Some(st);
                                    r.store(true, Ordering::Relaxed);
                                    *dname.lock().unwrap() = Some(name.clone());
                                    let _ = reply.send(Ok(name));
                                }
                                Err(e) => {
                                    r.store(false, Ordering::Relaxed);
                                    let _ = reply.send(Err(e));
                                }
                            }
                        }
                    }
                }
                drop(stream);
            })
            .expect("thread de áudio");
        Self { tx, params, stats, running, device }
    }

    pub fn start(&self, device: Option<String>, buffer: Option<u32>) -> Result<String, String> {
        let (reply, rx) = mpsc::channel();
        self.tx.send(Cmd::Start { device, buffer, reply }).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn status(&self) -> AudioStatus {
        AudioStatus {
            running: self.running.load(Ordering::Relaxed),
            device: self.device.lock().unwrap().clone(),
            sample_rate: self.stats.sample_rate.load(Ordering::Relaxed),
            buffer_frames: self.stats.buffer_frames.load(Ordering::Relaxed),
            output_latency_ms: self.stats.output_latency_us.load(Ordering::Relaxed) as f64 / 1000.0,
            callbacks: self.stats.callbacks.load(Ordering::Relaxed),
            errors: self.stats.errors.load(Ordering::Relaxed),
        }
    }
}

fn build_stream(
    device_id: Option<&str>,
    buffer: Option<u32>,
    link: Arc<AblLink>,
    params: Arc<Params>,
    stats: Arc<Stats>,
) -> Result<(cpal::Stream, String), String> {
    let device = find_output_device(device_id)?;
    let name = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "?".into());
    let default = device.default_output_config().map_err(|e| e.to_string())?;
    let mut config: cpal::StreamConfig = default.config();
    if let Some(b) = buffer {
        config.buffer_size = cpal::BufferSize::Fixed(b);
    }
    stats.sample_rate.store(config.sample_rate, Ordering::Relaxed);
    let rt = Rt {
        link,
        session: SessionState::new(),
        filter: HostTimeFilter::new(),
        sample_clock: 0,
        sr: config.sample_rate as f64,
        channels: config.channels as usize,
        click: Click::new(config.sample_rate as f32),
        params,
        stats: stats.clone(),
        #[cfg(test)]
        test_log: Vec::new(),
        #[cfg(test)]
        test_frames: 0,
    };
    let stream = match default.sample_format() {
        cpal::SampleFormat::F32 => run::<f32>(&device, config, rt, stats),
        cpal::SampleFormat::I16 => run::<i16>(&device, config, rt, stats),
        cpal::SampleFormat::I32 => run::<i32>(&device, config, rt, stats),
        cpal::SampleFormat::U16 => run::<u16>(&device, config, rt, stats),
        f => Err(format!("formato não suportado: {f:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, name))
}

fn run<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut rt: Rt,
    stats: Arc<Stats>,
) -> Result<cpal::Stream, String> {
    device
        .build_output_stream(
            config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| rt.process(data, info),
            move |e| {
                stats.errors.fetch_add(1, Ordering::Relaxed);
                eprintln!("erro de áudio: {e}");
            },
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O click de cada batida tem que cair no frame exato de `time_at_beat`, sem pular
    /// nem duplicar batidas nas bordas dos buffers, com vários tamanhos de buffer.
    #[test]
    fn click_lands_on_exact_frame_across_buffers() {
        for &buf in &[64usize, 128, 256, 441, 512, 1024] {
            let link = Arc::new(AblLink::new(127.0));
            let sr = 48_000.0;
            let mut rt = Rt {
                link: link.clone(),
                session: SessionState::new(),
                filter: HostTimeFilter::new(),
                sample_clock: 0,
                sr,
                channels: 2,
                click: Click::new(sr as f32),
                params: Arc::new(Params::default()),
                stats: Arc::new(Stats::default()),
                test_log: Vec::new(),
                test_frames: 0,
            };
            let t0 = link.clock_micros() as f64 + 10_000.0;
            let mut out = vec![0f32; buf * 2];
            let total = (sr * 5.0) as usize; // 5 s
            let mut done = 0;
            while done < total {
                let clock = BufferClock { first_frame_us: t0 + done as f64 * 1e6 / sr, sample_rate: sr, frames: buf };
                rt.render(&mut out, clock);
                done += buf;
            }
            let mut st = SessionState::new();
            link.capture_app_session_state(&mut st);
            let b_first = st.beat_at_time(t0 as i64, QUANTUM).ceil();
            let b_last = st.beat_at_time((t0 + done as f64 * 1e6 / sr) as i64, QUANTUM);
            let expected = (b_last.floor() - b_first + 1.0) as usize;
            assert_eq!(rt.test_log.len(), expected, "buf {buf}: batidas perdidas/duplicadas");
            for (frame, beat) in &rt.test_log {
                let t = st.time_at_beat(*beat, QUANTUM) as f64;
                let want = (t - t0) * sr / 1e6;
                let err_frames = *frame as f64 - want;
                assert!(err_frames.abs() <= 1.0, "buf {buf} batida {beat}: erro {err_frames} frames");
            }
        }
    }
}
