//! Passthrough entre dois dispositivos com relógios diferentes
//! (ex.: VB-Cable → Scarlett). A entrada escreve num anel SPSC lock-free; a saída
//! lê com um resampler cúbico cuja razão é corrigida por um controlador PI para
//! manter o anel num nível alvo. Assim não há estouro nem falta de amostras
//! mesmo com os cristais das placas andando em velocidades levemente diferentes.
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::{AtomicU64, Ordering};

pub type Frame = [f32; 2];

pub fn channel(capacity_frames: usize) -> (Producer<Frame>, Consumer<Frame>) {
    RingBuffer::new(capacity_frames)
}

/// Lado de leitura (thread de áudio da saída). Não aloca depois de criado.
pub struct DriftReader {
    cons: Consumer<Frame>,
    /// 4 últimos frames de entrada para a interpolação cúbica: posição entre h[1] e h[2].
    h: [Frame; 4],
    frac: f64,
    /// sr_in / sr_out
    nominal: f64,
    ratio: f64,
    integ: f64,
    fill_avg: f64,
    /// nível alvo (frames de entrada) — calculado a cada bloco
    pub target_fill: f64,
    /// folga extra (frames de entrada) acima do mínimo necessário
    pub margin: f64,
    /// maior diferença observada entre o nível "virtual" e o nível real do anel
    /// (= quanto a entrada pode atrasar a entrega), com esquecimento lento
    gap_max: f64,
    /// blocos de saída desde o início (para ignorar o transitório de abertura)
    blocks: u64,
    primed: bool,
    /// Frames de entrada consumidos desde o início (para medir o atraso).
    pub consumed: u64,
    pub underruns: u64,
    /// vezes que o excesso acumulado foi descartado de uma vez
    pub resyncs: u64,
}

impl DriftReader {
    pub fn new(cons: Consumer<Frame>, sr_in: f64, sr_out: f64, target_fill: f64) -> Self {
        Self {
            cons,
            h: [[0.0; 2]; 4],
            frac: 0.0,
            nominal: sr_in / sr_out,
            ratio: sr_in / sr_out,
            integ: 0.0,
            fill_avg: target_fill,
            target_fill,
            margin: target_fill,
            gap_max: 0.0,
            blocks: 0,
            primed: false,
            consumed: 0,
            underruns: 0,
            resyncs: 0,
        }
    }

    pub fn fill(&self) -> usize {
        self.cons.slots()
    }

    /// Desvio atual da razão em ppm (positivo = consumindo mais rápido que o nominal).
    /// (termo integral da malha = diferença de velocidade estimada entre os relógios)
    pub fn drift_ppm(&self) -> f64 {
        self.integ * 1e6
    }

    /// Índice (fracionário, em frames de entrada) do PRÓXIMO frame que `next()` vai gerar.
    /// O frame interpolado fica entre h[1] e h[2]; h[3] = entrada nº `consumed - 1`,
    /// logo h[1] = `consumed - 3`.
    pub fn next_position(&self) -> f64 {
        self.consumed as f64 - 3.0 + self.frac + self.ratio
    }

    /// Nível médio (frames) que a malha está segurando.
    pub fn smoothed_fill(&self) -> f64 {
        self.fill_avg
    }

    pub fn is_primed(&self) -> bool {
        self.primed
    }

    /// Chamar uma vez por buffer de saída, antes de gerar os frames.
    /// `smooth_fill`: nível "virtual" do anel, sem o dente de serra da chegada em blocos
    /// (ver [`InputClock::virtual_fill`]). Sem ele, usa o nível bruto.
    pub fn begin_block(&mut self, out_frames: usize, smooth_fill: Option<f64>) {
        let mut raw = self.cons.slots() as f64;
        let out_in = out_frames as f64 * self.nominal;
        self.blocks += 1;
        if let (Some(v), true) = (smooth_fill, self.blocks > 50) {
            // esquece devagar (~20 s) a maior distância entre "capturado" e "entregue";
            // ignora os primeiros blocos (transitório de abertura das streams)
            self.gap_max = (self.gap_max * (1.0 - out_in / (20.0 * 48_000.0))).max(v - raw);
        }
        self.target_fill = self.gap_max + out_in + self.margin;
        // Excesso grande (ex.: a entrada entregou um lote acumulado ao iniciar, ou a
        // saída travou): descarta de uma vez em vez de esperar a malha lenta.
        let level = smooth_fill.unwrap_or(raw);
        let excess = level - self.target_fill;
        let limit = (self.target_fill * 0.5).max(512.0);
        if self.blocks > 50 && excess > limit && raw >= excess {
            let n = excess as usize;
            if let Ok(chunk) = self.cons.read_chunk(n) {
                chunk.commit_all();
                self.consumed += n as u64;
                raw -= n as f64;
                self.resyncs += 1;
                self.fill_avg = level - n as f64;
                self.integ = 0.0;
            }
        }
        if !self.primed {
            let level = smooth_fill.map(|v| v.min(raw + self.gap_max)).unwrap_or(raw);
            if level >= self.target_fill && raw >= out_in + 4.0 {
                self.primed = true;
                self.fill_avg = level;
                self.integ = 0.0;
            }
            return;
        }
        // Malha de controle em frames: banda ~0,3 rad/s, média do nível com tau 0,5 s
        // para ignorar o dente de serra da chegada em blocos.
        let dt = out_frames as f64 / (48_000.0 / self.nominal.max(1e-6)).max(1.0);
        let dt = dt.min(0.1);
        let fill = smooth_fill.unwrap_or(raw);
        self.fill_avg += (fill - self.fill_avg) * (dt / 0.5).min(1.0);
        let e = self.fill_avg - self.target_fill;
        const KP: f64 = 6.25e-6; // por frame de erro
        const KI: f64 = KP * 0.1; // por frame·s
        // anti-windup: só integra perto do alvo; longe dele quem age é o P (e o resync)
        if e.abs() < self.target_fill * 0.25 + 64.0 {
            self.integ = (self.integ + KI * e * dt).clamp(-0.004, 0.004);
        }
        let corr = (KP * e + self.integ).clamp(-0.005, 0.005);
        self.ratio = self.nominal * (1.0 + corr);
    }

    #[inline]
    fn pull(&mut self) -> bool {
        match self.cons.pop() {
            Ok(f) => {
                self.h = [self.h[1], self.h[2], self.h[3], f];
                self.consumed += 1;
                true
            }
            Err(_) => false,
        }
    }

    /// Próximo frame de saída. Silêncio enquanto não estiver "primed".
    #[inline]
    pub fn next(&mut self) -> Frame {
        if !self.primed {
            return [0.0; 2];
        }
        self.frac += self.ratio;
        while self.frac >= 1.0 {
            if !self.pull() {
                // faltou amostra: volta a encher antes de tocar de novo
                self.primed = false;
                self.underruns += 1;
                self.frac = 0.0;
                return [0.0; 2];
            }
            self.frac -= 1.0;
        }
        let t = self.frac as f32;
        let mut out = [0.0f32; 2];
        for c in 0..2 {
            let (y0, y1, y2, y3) = (self.h[0][c], self.h[1][c], self.h[2][c], self.h[3][c]);
            // Catmull-Rom
            let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
            let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let a2 = -0.5 * y0 + 0.5 * y2;
            out[c] = ((a0 * t + a1) * t + a2) * t + y1;
        }
        out
    }
}

/// Publicado pela thread de entrada, lido pela de saída: quantos frames já foram
/// escritos e quando (relógio do Link, µs). Permite estimar o nível do anel "entre"
/// as chegadas de bloco.
#[derive(Default)]
pub struct InputClock {
    written: AtomicU64,
    last_us: AtomicU64,
}

impl InputClock {
    pub fn publish(&self, written_total: u64, now_us: f64) {
        self.last_us.store(now_us.to_bits(), Ordering::Relaxed);
        self.written.store(written_total, Ordering::Release);
    }

    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    /// Nível estimado do anel no instante `now_us`, em frames de entrada.
    pub fn virtual_fill(&self, consumed: u64, now_us: f64, sr_in: f64) -> f64 {
        let w = self.written.load(Ordering::Acquire);
        let t = f64::from_bits(self.last_us.load(Ordering::Relaxed));
        let since = ((now_us - t) * sr_in / 1e6).clamp(0.0, sr_in * 0.2);
        w as f64 + since - consumed as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entrada a 48 000 Hz "de mentira" que na verdade corre 300 ppm mais rápido,
    /// em blocos de 480; saída a 48 000 em blocos de 256. Em 120 s simulados o anel
    /// tem que estabilizar sem estourar nem faltar, e o drift estimado ~ +300 ppm.
    #[test]
    fn drift_is_tracked_without_xruns() {
        let (mut prod, cons) = channel(16_384);
        let mut r = DriftReader::new(cons, 48_000.0, 48_000.0, 240.0);
        let clock = InputClock::default();
        let in_rate = 48_000.0 * (1.0 + 300e-6);
        let (in_block, out_block) = (480usize, 256usize);
        let mut t_in = 0.0f64; // tempo da próxima chegada de bloco de entrada
        let mut t_out = 0.0f64;
        let mut produced = 0u64;
        let mut overflow = 0;
        let mut primed_underruns = 0;
        let (mut lat_min, mut lat_max) = (f64::MAX, f64::MIN);
        let total_s = 120.0;
        while t_out < total_s {
            // um bloco de entrada só fica disponível quando termina de ser capturado
            while t_in + in_block as f64 / in_rate <= t_out {
                for i in 0..in_block {
                    let v = ((produced + i as u64) as f32 * 0.01).sin();
                    if prod.push([v, v]).is_err() {
                        overflow += 1;
                    }
                }
                produced += in_block as u64;
                // callback de entrada chega com 0–1 ms de atraso de agendamento
                let j_in = ((produced as f64 * 0.37).sin() * 0.5 + 0.5) * 0.001;
                clock.publish(produced, (t_in + in_block as f64 / in_rate + j_in) * 1e6);
                t_in += in_block as f64 / in_rate;
            }
            // callback de saída também com 0–1 ms de atraso
            let j_out = ((t_out * 7919.0).sin() * 0.5 + 0.5) * 0.001;
            let vf = clock.virtual_fill(r.consumed, (t_out + j_out) * 1e6, 48_000.0);
            r.begin_block(out_block, Some(vf));
            for _ in 0..out_block {
                r.next();
            }
            if t_out > 5.0 {
                primed_underruns = r.underruns;
            }
            if t_out > 60.0 {
                lat_min = lat_min.min(r.smoothed_fill());
                lat_max = lat_max.max(r.smoothed_fill());
            }
            t_out += out_block as f64 / 48_000.0;
        }
        assert_eq!(overflow, 0);
        assert_eq!(r.underruns, primed_underruns, "faltou amostra depois de estabilizar");
        assert!(r.underruns <= 1, "underruns: {}", r.underruns);
        let ppm = r.drift_ppm();
        assert!((ppm - 300.0).abs() < 30.0, "drift estimado {ppm} ppm");
        // o atraso (nível médio) tem que ficar estável: variação < 0,5 ms nos últimos 60 s
        assert!(lat_max - lat_min < 24.0, "nível variou {} frames", lat_max - lat_min);
        let fill = r.fill() as f64;
        assert!(fill < 1500.0, "anel fora do alvo: {fill}");
    }

    /// Com razão 1:1 e sinal suave, a interpolação devolve o sinal original (atrasado).
    #[test]
    fn unity_ratio_is_transparent() {
        let (mut prod, cons) = channel(4096);
        let mut r = DriftReader::new(cons, 48_000.0, 48_000.0, 1500.0);
        let sig: Vec<f32> = (0..2048).map(|i| (i as f32 * 0.05).sin()).collect();
        for &v in &sig {
            prod.push([v, v]).unwrap();
        }
        r.begin_block(64, None);
        let mut outs = Vec::new();
        for _ in 0..1500 {
            outs.push(r.next()[0]);
        }
        // saída k corresponde à entrada k-2 (frac volta a 0 a cada passo inteiro)
        for k in 10..1500 {
            let want = sig[k - 2];
            assert!((outs[k] - want).abs() < 1e-4, "k={k} {} vs {}", outs[k], want);
        }
    }
}
