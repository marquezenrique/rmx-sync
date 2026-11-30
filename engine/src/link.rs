//! Wrapper do Ableton Link (rusty_link). Quantum fixo de 4 batidas.
use crate::timing::QUANTUM;
use rusty_link::{AblLink, SessionState};
use serde::Serialize;
use std::sync::Arc;

#[derive(Clone)]
pub struct LinkSync {
    link: Arc<AblLink>,
}

/// Fotografia do estado para a UI (thread de UI, nunca a de áudio).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct LinkSnapshot {
    pub enabled: bool,
    pub peers: u64,
    pub tempo: f64,
    /// Batida contínua da sessão (pode ser negativa logo após entrar).
    pub beat: f64,
    /// Fase dentro do compasso de 4 batidas, 0..4.
    pub phase: f64,
    /// 1..=4
    pub beat_in_bar: u32,
    pub is_playing: bool,
    pub start_stop_sync: bool,
    pub host_time_us: i64,
}

impl LinkSync {
    pub fn new(initial_bpm: f64) -> Self {
        Self { link: Arc::new(AblLink::new(initial_bpm)) }
    }

    pub fn raw(&self) -> &Arc<AblLink> {
        &self.link
    }

    pub fn enable(&self, on: bool) {
        self.link.enable(on);
    }

    pub fn enable_start_stop_sync(&self, on: bool) {
        self.link.enable_start_stop_sync(on);
    }

    pub fn clock_micros(&self) -> i64 {
        self.link.clock_micros()
    }

    /// Estado no tempo "agora" (sem latência de saída). Só para UI/diagnóstico.
    pub fn snapshot(&self) -> LinkSnapshot {
        let mut st = SessionState::new();
        self.link.capture_app_session_state(&mut st);
        let now = self.link.clock_micros();
        let beat = st.beat_at_time(now, QUANTUM);
        let phase = st.phase_at_time(now, QUANTUM);
        LinkSnapshot {
            enabled: self.link.is_enabled(),
            peers: self.link.num_peers(),
            tempo: st.tempo(),
            beat,
            phase,
            beat_in_bar: (phase.floor() as u32).min(3) + 1,
            is_playing: st.is_playing(),
            start_stop_sync: self.link.is_start_stop_sync_enabled(),
            host_time_us: now,
        }
    }

    /// Muda o tempo da sessão (afeta todos os peers, inclusive o Rekordbox com LINK na deck).
    pub fn set_tempo(&self, bpm: f64) {
        let mut st = SessionState::new();
        self.link.capture_app_session_state(&mut st);
        st.set_tempo(bpm.clamp(20.0, 999.0), self.link.clock_micros());
        self.link.commit_app_session_state(&st);
    }
}
