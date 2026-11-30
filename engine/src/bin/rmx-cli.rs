//! CLI de diagnóstico (sem interface).
//!   rmx-cli link [segundos]        contador de batidas da sessão Link
//!   rmx-cli devices                lista saídas de áudio
//!   rmx-cli click [id] [segundos]  click travado no Link na saída escolhida
//!   rmx-cli inputs                 lista entradas de áudio
//!   rmx-cli pass <entrada> <saída|-> [segundos]
//!                                  passthrough + medição da fase dos kicks
//!   rmx-cli selftest               dois peers no mesmo processo: confere tempo e fase
use rmx_engine::{audio, link::LinkSync, timing};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("link") => cmd_link(args.get(1).and_then(|s| s.parse().ok()).unwrap_or(30)),
        Some("devices") => {
            for d in audio::list_output_devices() {
                println!("{} [{}] {}{}", d.id, d.host, d.name, if d.is_default { "  (padrão)" } else { "" });
            }
        }
        Some("inputs") => {
            for d in audio::list_input_devices() {
                println!("{} [{}] {}{}", d.id, d.host, d.name, if d.is_default { "  (padrão)" } else { "" });
            }
        }
        Some("pass") => cmd_pass(
            args.get(1).cloned(),
            args.get(2).cloned().filter(|s| s != "-"),
            args.get(3).and_then(|s| s.parse().ok()).unwrap_or(60),
        ),
        Some("click") => cmd_click(args.get(1).cloned().filter(|s| s != "-"), args.get(2).and_then(|s| s.parse().ok()).unwrap_or(30)),
        Some("selftest") => std::process::exit(cmd_selftest()),
        _ => eprintln!("uso: rmx-cli link [s] | devices | inputs | click [id|-] [s] | pass <entrada> <saída|-> [s] | selftest"),
    }
}

fn cmd_link(secs: u64) {
    let link = LinkSync::new(120.0);
    link.enable(true);
    let t0 = Instant::now();
    let mut last = -1i64;
    while t0.elapsed() < Duration::from_secs(secs) {
        let s = link.snapshot();
        let b = s.beat.floor() as i64;
        if b != last {
            last = b;
            let bar: String = (1..=4).map(|i| if i == s.beat_in_bar { '●' } else { '○' }).collect();
            println!("peers {}  bpm {:7.2}  batida {:8.2}  compasso {}  {}", s.peers, s.tempo, s.beat, bar, s.beat_in_bar);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn cmd_click(device: Option<String>, secs: u64) {
    let link = LinkSync::new(120.0);
    link.enable(true);
    let eng = audio::AudioEngine::new(&link);
    // RMX_KICK=1 troca o bip por um kick; RMX_OFFSET_MS desloca (gerador de teste)
    if std::env::var("RMX_KICK").is_ok() {
        eng.params.click_kick.store(true, std::sync::atomic::Ordering::Relaxed);
        eng.params.click_gain.store(0.8f32.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(ms) = std::env::var("RMX_OFFSET_MS").ok().and_then(|v| v.parse::<f64>().ok()) {
        eng.params.offset_us.store((ms * 1000.0) as i64, std::sync::atomic::Ordering::Relaxed);
    }
    match eng.start(device, None, env_buffer()) {
        Ok(n) => println!("tocando em: {n}"),
        Err(e) => { eprintln!("erro: {e}"); return; }
    }
    for _ in 0..secs {
        std::thread::sleep(Duration::from_secs(1));
        let st = eng.status();
        let s = link.snapshot();
        println!("peers {} bpm {:.2} beat {:.2} | sr {} buf {} latência saída {:.2} ms callbacks {} erros {}",
            s.peers, s.tempo, s.beat, st.sample_rate, st.buffer_frames, st.output_latency_ms, st.callbacks, st.errors);
    }
}

fn cmd_pass(input: Option<String>, output: Option<String>, secs: u64) {
    let Some(input) = input else { eprintln!("informe a entrada (rmx-cli inputs)"); return };
    let link = LinkSync::new(120.0);
    link.enable(true);
    let eng = audio::AudioEngine::new(&link);
    // RMX_CLICK=1 liga o click; RMX_CALIBRATE_AFTER=s aplica a calibração depois de s segundos
    let click = std::env::var("RMX_CLICK").is_ok();
    eng.params.click_on.store(click, std::sync::atomic::Ordering::Relaxed);
    let cal_after: Option<u64> = std::env::var("RMX_CALIBRATE_AFTER").ok().and_then(|v| v.parse().ok());
    match eng.start(output, Some(input), env_buffer()) {
        Ok(n) => println!("saída: {n}"),
        Err(e) => { eprintln!("erro: {e}"); return; }
    }
    for sec in 0..secs {
        std::thread::sleep(Duration::from_secs(1));
        if cal_after == Some(sec) {
            println!(">>> calibrado: ajuste = {:?} ms", eng.calibrate());
        }
        let st = eng.status();
        let s = link.snapshot();
        println!(
            "peers {} bpm {:.2} | entrada {:.1} ms saída {:.1} ms passthrough {:.1} ms drift {:+.0} ppm faltas {} resync {} | kicks {} erro {:+.1} ms ±{:.1} | total {:+.1} ms erro previsto {}",
            s.peers, s.tempo, st.input_latency_ms, st.output_latency_ms, st.passthrough_delay_ms,
            st.passthrough_drift_ppm, st.passthrough_underruns, st.passthrough_resyncs, st.kicks.count, st.kicks.median_ms, st.kicks.spread_ms,
            st.effective_offset_ms, st.residual_ms.map(|x| format!("{x:+.1} ms")).unwrap_or("—".into())
        );
        if std::env::var("RMX_DEBUG").is_ok() {
            println!("   in_buf {} in_sr {} out_buf {} out_sr {} fill {:.0}", st.input_buffer_frames, st.input_sample_rate, st.buffer_frames, st.sample_rate, st.passthrough_fill_frames);
        }
    }
}

/// Dois peers Link no mesmo processo: B entra depois, A muda o tempo; os dois devem
/// concordar em tempo e na fase do compasso (quantum 4) com erro < 0,1 ms.
fn cmd_selftest() -> i32 {
    let a = LinkSync::new(128.0);
    a.enable(true);
    std::thread::sleep(Duration::from_millis(300));
    let b = LinkSync::new(90.0);
    b.enable(true);
    let t0 = Instant::now();
    while (a.snapshot().peers == 0 || b.snapshot().peers == 0) && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let (sa, sb) = (a.snapshot(), b.snapshot());
    println!("peers: A={} B={}", sa.peers, sb.peers);
    if sa.peers == 0 {
        println!("FALHA: os peers não se encontraram (rede/multicast indisponível?)");
        return 2;
    }
    std::thread::sleep(Duration::from_millis(500));
    a.set_tempo(133.0);
    std::thread::sleep(Duration::from_millis(1000));
    let mut worst_ms: f64 = 0.0;
    let mut ok = true;
    for _ in 0..20 {
        let (sa, sb) = (a.snapshot(), b.snapshot());
        // mesmo instante de relógio para os dois
        let t = a.clock_micros();
        let (pa, pb) = (phase_at(&a, t), phase_at(&b, t));
        let err_beats = timing::phase_error_beats(pa, pb);
        let err_ms = err_beats * 60_000.0 / sa.tempo;
        worst_ms = worst_ms.max(err_ms.abs());
        if (sa.tempo - sb.tempo).abs() > 1e-3 || err_beats.abs() > 1e-3 {
            ok = false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let (sa, sb) = (a.snapshot(), b.snapshot());
    println!("tempo A {:.3} B {:.3}  pior erro de fase {:.4} ms", sa.tempo, sb.tempo, worst_ms);
    if ok && worst_ms < 0.1 { println!("OK"); 0 } else { println!("FALHA"); 1 }
}

fn phase_at(l: &LinkSync, t: i64) -> f64 {
    let mut st = rusty_link::SessionState::new();
    l.raw().capture_app_session_state(&mut st);
    st.phase_at_time(t, timing::QUANTUM)
}

/// RMX_BUFFER=256 fixa o tamanho do buffer (frames).
fn env_buffer() -> Option<u32> {
    std::env::var("RMX_BUFFER").ok().and_then(|v| v.parse().ok())
}
