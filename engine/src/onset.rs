//! Detector de kick barato, para rodar dentro do callback de entrada.
//! Passa-baixas de 2 polos (~150 Hz), envelope com ataque rápido, e disparo quando o
//! envelope cruza `ratio` × média lenta, com período refratário. Devolve o índice do
//! frame do disparo, corrigido pelo atraso de grupo do filtro.

const HIST: usize = 4096; // ~85 ms a 48 kHz

pub struct KickDetector {
    sr: f32,
    lp1: f32,
    lp2: f32,
    a_lp: f32,
    env: f32,
    a_rel: f32,
    slow: f32,
    a_slow: f32,
    ratio: f32,
    floor: f32,
    refractory: u32,
    since: u32,
    hist: Box<[f32; HIST]>,
    pos: usize,
    /// > 0 enquanto procura o pico depois do disparo
    armed_left: u32,
    trig_pos: usize,
    peak: f32,
    /// frames de aquecimento (média lenta ainda não estabilizou)
    warm: u32,
    /// atraso de grupo do filtro (frames), descontado do instante detectado
    pub delay_frames: f32,
}

impl KickDetector {
    pub fn new(sr: f32) -> Self {
        let fc = 150.0;
        let a_lp = 1.0 - (-std::f32::consts::TAU * fc / sr).exp();
        Self {
            sr,
            lp1: 0.0,
            lp2: 0.0,
            a_lp,
            env: 0.0,
            a_rel: (-1.0 / (0.050 * sr)).exp(),
            slow: 0.0,
            a_slow: 1.0 - (-1.0 / (0.5 * sr)).exp(),
            ratio: 3.0,
            floor: 1e-3,
            refractory: (0.18 * sr) as u32,
            since: u32::MAX / 2,
            hist: Box::new([0.0; HIST]),
            pos: 0,
            armed_left: 0,
            trig_pos: 0,
            peak: 0.0,
            warm: (1.0 * sr) as u32,
            delay_frames: 2.0 * sr / (std::f32::consts::TAU * fc),
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sr
    }

    /// Processa um frame mono. Quando um kick é confirmado (pico encontrado ~15 ms
    /// depois do disparo), devolve `Some((frames_atrás, força))`: o início do kick
    /// aconteceu `frames_atrás` frames antes do frame atual (já sem o atraso do filtro).
    #[inline]
    pub fn process(&mut self, x: f32) -> Option<(f32, f32)> {
        self.lp1 += (x - self.lp1) * self.a_lp;
        self.lp2 += (self.lp1 - self.lp2) * self.a_lp;
        let r = self.lp2.abs();
        self.env = if r > self.env { r } else { self.env * self.a_rel };
        self.slow += (self.env - self.slow) * self.a_slow;
        self.pos = (self.pos + 1) % HIST;
        self.hist[self.pos] = self.env;
        self.since = self.since.saturating_add(1);
        self.warm = self.warm.saturating_sub(1);

        if self.armed_left > 0 {
            self.peak = self.peak.max(self.env);
            self.armed_left -= 1;
            if self.armed_left == 0 {
                // volta no histórico até o envelope ficar abaixo de 20% do pico
                let thr = self.peak * 0.2;
                let max_back = (0.05 * self.sr) as usize;
                let mut back = (self.pos + HIST - self.trig_pos) % HIST;
                while back < max_back {
                    let i = (self.pos + HIST - back) % HIST;
                    if self.hist[i] < thr {
                        break;
                    }
                    back += 1;
                }
                return Some((back as f32 + self.delay_frames, self.peak));
            }
            return None;
        }
        if self.since > self.refractory && self.warm == 0 && self.env > self.floor && self.env > self.slow * self.ratio {
            self.since = 0;
            self.armed_left = (0.015 * self.sr) as u32;
            self.trig_pos = self.pos;
            self.peak = self.env;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kick(sr: f32, n: usize) -> f32 {
        // kick sintético: senoide caindo de 120 para 50 Hz com decaimento
        let t = n as f32 / sr;
        let f = 50.0 + 70.0 * (-t * 30.0).exp();
        (std::f32::consts::TAU * f * t).sin() * (-t * 12.0).exp()
    }

    /// Kicks a 128 BPM com ruído/hats por cima: todo kick detectado, erro < 2 ms
    /// depois de descontar o atraso do filtro.
    #[test]
    fn detects_kicks_on_time() {
        let sr = 48_000.0f32;
        let beat = (60.0 / 128.0 * sr) as usize;
        let first = 60_000;
        let total = first + beat * 40;
        let mut sig = vec![0f32; total];
        let mut seed = 1u32;
        for (i, s) in sig.iter_mut().enumerate() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
            *s = noise * 0.05;
            if i >= first {
                let k = (i - first) % beat;
                *s += 0.8 * kick(sr, k);
                let h = (i - first + beat / 2) % beat; // hat no contratempo
                if h < 400 {
                    *s += 0.2 * noise * (-(h as f32) / 80.0).exp();
                }
            }
        }
        let mut d = KickDetector::new(sr);
        let mut hits = Vec::new();
        for (i, &x) in sig.iter().enumerate() {
            if let Some((back, _)) = d.process(x) {
                hits.push(i as f32 - back);
            }
        }
        // cada kick verdadeiro tem que ter um disparo a menos de 2 ms;
        // disparos falsos são tolerados (a análise usa mediana), mas poucos.
        let mut worst = 0f32;
        let mut errs = Vec::new();
        for k in 0..40 {
            let want = (first + k * beat) as f32;
            let e = hits.iter().map(|h| (h - want) / sr * 1000.0).fold(f32::MAX, |m, e| if e.abs() < m.abs() { e } else { m });
            errs.push(e);
            worst = worst.max(e.abs());
        }
        let false_hits = hits.len() as i32 - 40;
        eprintln!("erros (ms): {:?} falsos: {false_hits}", &errs[..5]);
        assert!(false_hits <= 2, "disparos falsos: {false_hits}");
        assert!(worst < 2.0, "pior erro {worst} ms");
    }
}
