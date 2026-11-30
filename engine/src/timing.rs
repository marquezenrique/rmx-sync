//! Matemática de tempo pura (sem Link, sem áudio) para poder ser testada.
//!
//! Convenção: "host time" = microssegundos no relógio do Link (`AblLink::clock_micros`).
//! Toda decisão musical (batida, grade, disparo do X-Pad, fase do LFO) é tomada sobre
//! o host time do instante em que o som SAI do alto-falante, nunca sobre um timer próprio.

/// Quantum fixo da sessão: 4 batidas (um compasso 4/4), igual ao Rekordbox.
pub const QUANTUM: f64 = 4.0;

/// Tolerância numérica para decidir se uma batida já "está" numa linha da grade.
const GRID_EPS: f64 = 1e-9;

/// Próxima linha da grade em batidas, >= `beat`.
/// `div` é o tamanho da grade em batidas (1.0 = semínima, 0.25 = semicolcheia).
pub fn next_grid_beat(beat: f64, div: f64) -> f64 {
    debug_assert!(div > 0.0);
    let n = (beat / div - GRID_EPS).ceil();
    n * div
}

/// Linha da grade anterior (<= `beat`).
pub fn prev_grid_beat(beat: f64, div: f64) -> f64 {
    let n = (beat / div + GRID_EPS).floor();
    n * div
}

/// Decide em que batida um pad apertado em `press_beat` deve tocar.
///
/// - Se o toque caiu até `late_window_beats` DEPOIS de uma linha da grade, toca "agora"
///   naquela linha (que já passou: o chamador toca imediatamente, com atraso mínimo).
///   Isso evita esperar uma grade inteira quando o dedo chega 5–20 ms atrasado.
/// - Senão, espera a próxima linha.
///
/// Retorna (batida_alvo, já_passou).
pub fn quantize_press(press_beat: f64, div: f64, late_window_beats: f64) -> (f64, bool) {
    let prev = prev_grid_beat(press_beat, div);
    if press_beat - prev <= late_window_beats {
        (prev, press_beat - prev > GRID_EPS)
    } else {
        (next_grid_beat(press_beat, div), false)
    }
}

/// Relógio de um buffer de áudio: mapeia frames do buffer <-> host time.
#[derive(Clone, Copy, Debug)]
pub struct BufferClock {
    /// Host time (µs) em que o PRIMEIRO frame deste buffer sai pelo DAC.
    pub first_frame_us: f64,
    pub sample_rate: f64,
    pub frames: usize,
}

impl BufferClock {
    pub fn frame_time_us(&self, frame: usize) -> f64 {
        self.first_frame_us + frame as f64 * 1e6 / self.sample_rate
    }
    pub fn end_us(&self) -> f64 {
        self.frame_time_us(self.frames)
    }
    /// Frame (fracionário) em que acontece o host time `t_us`. Pode ser negativo ou >= frames.
    pub fn frame_at(&self, t_us: f64) -> f64 {
        (t_us - self.first_frame_us) * self.sample_rate / 1e6
    }
}

/// Converte um tempo de batida em frames de duração no BPM dado.
pub fn beats_to_frames(beats: f64, bpm: f64, sample_rate: f64) -> f64 {
    beats * 60.0 / bpm * sample_rate
}

/// Erro de fase circular em batidas, no intervalo [-0.5, 0.5).
pub fn phase_error_beats(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(1.0);
    if d >= 0.5 { d - 1.0 } else { d }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_next_and_prev() {
        assert_eq!(next_grid_beat(0.0, 0.25), 0.0);
        assert_eq!(next_grid_beat(0.01, 0.25), 0.25);
        assert_eq!(next_grid_beat(3.99, 1.0), 4.0);
        assert_eq!(prev_grid_beat(3.99, 1.0), 3.0);
        assert_eq!(next_grid_beat(-0.1, 1.0), 0.0);
        // número que não é exato em binário não pode pular uma linha
        assert_eq!(next_grid_beat(0.1 + 0.2, 0.1), 0.30000000000000004);
    }

    #[test]
    fn press_quantization() {
        // 1/16 = 0.25 batida; janela de atraso 0.05 batida (~23 ms a 128 BPM)
        let (b, late) = quantize_press(4.02, 0.25, 0.05);
        assert!((b - 4.0).abs() < 1e-12 && late);
        let (b, late) = quantize_press(4.10, 0.25, 0.05);
        assert!((b - 4.25).abs() < 1e-12 && !late);
        let (b, late) = quantize_press(4.0, 0.25, 0.05);
        assert!((b - 4.0).abs() < 1e-12 && !late);
    }

    #[test]
    fn buffer_clock_roundtrip() {
        let c = BufferClock { first_frame_us: 1_000_000.0, sample_rate: 48_000.0, frames: 256 };
        assert!((c.frame_at(c.frame_time_us(100)) - 100.0).abs() < 1e-9);
        assert!((c.end_us() - (1_000_000.0 + 256.0 / 48.0 * 1000.0)).abs() < 1e-6);
    }

    #[test]
    fn phase_error_wraps() {
        assert!((phase_error_beats(4.02, 3.98) - 0.04).abs() < 1e-12);
        assert!((phase_error_beats(3.98, 4.02) + 0.04).abs() < 1e-12);
        assert!((phase_error_beats(0.0, 0.5) + 0.5).abs() < 1e-12);
    }

    #[test]
    fn beats_frames() {
        // 1 batida a 120 BPM = 0.5 s = 24000 frames a 48 kHz
        assert_eq!(beats_to_frames(1.0, 120.0, 48_000.0), 24_000.0);
    }
}
