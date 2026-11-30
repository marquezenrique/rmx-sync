use rmx_engine::audio::{self, AudioEngine, AudioStatus, DeviceInfo};
use rmx_engine::link::{LinkSnapshot, LinkSync};
use std::sync::atomic::Ordering;
use tauri::State;

struct AppState {
    link: LinkSync,
    audio: AudioEngine,
}

#[tauri::command]
fn link_snapshot(s: State<AppState>) -> LinkSnapshot {
    s.link.snapshot()
}

#[tauri::command]
fn link_enable(s: State<AppState>, on: bool) {
    s.link.enable(on);
}

#[tauri::command]
fn link_set_tempo(s: State<AppState>, bpm: f64) {
    s.link.set_tempo(bpm);
}

#[tauri::command]
fn audio_devices() -> Vec<DeviceInfo> {
    audio::list_output_devices()
}

#[tauri::command]
fn audio_inputs() -> Vec<DeviceInfo> {
    audio::list_input_devices()
}

#[tauri::command]
fn audio_start(s: State<AppState>, device: Option<String>, input: Option<String>, buffer: Option<u32>) -> Result<String, String> {
    s.audio.start(device, input, buffer)
}

#[tauri::command]
fn calibrate(s: State<AppState>) -> Option<f64> {
    s.audio.calibrate()
}

#[tauri::command]
fn reset_kicks(s: State<AppState>) {
    s.audio.reset_kicks();
}

#[tauri::command]
fn set_music_offset_ms(s: State<AppState>, ms: f64) {
    s.audio.params.music_offset_us.store((ms * 1000.0) as i64, Ordering::Relaxed);
}

#[tauri::command]
fn set_music_gain(s: State<AppState>, gain: f32) {
    s.audio.params.music_gain.store(gain.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
}

#[tauri::command]
fn set_margin_ms(s: State<AppState>, ms: f64) {
    s.audio.params.margin_us.store((ms.clamp(0.0, 100.0) * 1000.0) as i64, Ordering::Relaxed);
}

#[tauri::command]
fn audio_stop(s: State<AppState>) {
    s.audio.stop();
}

#[tauri::command]
fn audio_status(s: State<AppState>) -> AudioStatus {
    s.audio.status()
}

#[tauri::command]
fn set_click(s: State<AppState>, on: bool, gain: f32) {
    s.audio.params.click_on.store(on, Ordering::Relaxed);
    s.audio.params.click_gain.store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

#[tauri::command]
fn set_offset_ms(s: State<AppState>, ms: f64) {
    s.audio.params.offset_us.store((ms * 1000.0) as i64, Ordering::Relaxed);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let link = LinkSync::new(120.0);
    link.enable(true);
    let audio = AudioEngine::new(&link);
    tauri::Builder::default()
        .manage(AppState { link, audio })
        .invoke_handler(tauri::generate_handler![
            link_snapshot, link_enable, link_set_tempo, audio_devices, audio_inputs, audio_start, audio_stop, audio_status,
            set_click, set_offset_ms, calibrate, reset_kicks, set_music_offset_ms, set_music_gain, set_margin_ms
        ])
        .run(tauri::generate_context!())
        .expect("erro ao iniciar o app");
}
