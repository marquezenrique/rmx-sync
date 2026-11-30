//! CLI de diagnóstico (sem interface).
//!   rmx-cli link [segundos]        contador de batidas da sessão Link
//!   rmx-cli devices                lista saídas de áudio
//!   rmx-cli click [id] [segundos]  click travado no Link na saída escolhida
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
        Some("click") => cmd_click(args.get(1).cloned().filter(|s| s != "-"), args.get(2).and_then(|s| s.parse().ok()).unwrap_or(30)),
        Some("selftest") => std::process::exit(cmd_selftest()),
        _ => eprintln!("uso: rmx-cli link [s] | devices | click [id|-] [s] | selftest"),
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
    match eng.start(device, None) {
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
