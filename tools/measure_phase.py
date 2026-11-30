#!/usr/bin/env python3
"""Mede, numa gravação da SAÍDA do RMX Sync, o atraso entre o click/efeito (agudo)
e o kick da música (grave). Uso:
    python3 measure_phase.py gravacao.wav            (wav mono/estéreo)
    python3 measure_phase.py gravacao.raw 44100      (float32 mono cru)
Saída: mediana/desvio de (efeito − kick) em ms. Positivo = efeito atrasado."""
import sys, numpy as np
from scipy.signal import butter, sosfilt

def load(path, sr=None):
    if path.endswith('.wav'):
        from scipy.io import wavfile
        sr, x = wavfile.read(path)
        x = x.astype(np.float64)
        if x.ndim > 1: x = x.mean(axis=1)
        return x / (np.abs(x).max() or 1), sr
    return np.fromfile(path, dtype=np.float32).astype(np.float64), int(sr)

def onsets(sig, sr, thr_frac=0.25, refr=0.2):
    """Início de cada evento: 1º cruzamento de thr_frac × pico do próprio evento,
    procurando para trás a partir do pico (filtros causais; atraso descontado à parte)."""
    env = np.abs(sig)
    k = max(1, int(0.0005 * sr)); env = np.convolve(env, np.ones(k) / k, mode='full')[:len(env)]
    glob = np.percentile(env, 99.9); i = 0; out = []
    while i < len(env):
        if env[i] > 0.3 * glob:
            j_end = min(len(env), i + int(0.03 * sr))
            p = i + int(np.argmax(env[i:j_end])); thr = env[p] * thr_frac
            j = p
            while j > 0 and env[j] > thr: j -= 1
            out.append(j); i = p + int(refr * sr)
        else:
            i += 1
    return np.array(out)

def measure(x, sr):
    lo_sos = butter(2, 150, 'low', fs=sr, output='sos')
    hi_sos = butter(2, [800, 2500], 'band', fs=sr, output='sos')
    lo, hi = sosfilt(lo_sos, x), sosfilt(hi_sos, x)
    k, b = onsets(lo, sr), onsets(hi, sr)
    d = []
    for bi in b:
        if len(k) == 0: break
        j = np.argmin(np.abs(k - bi)); d.append((bi - k[j]) / sr * 1000)
    d = np.array(d); return d[np.abs(d) < 100], len(k), len(b)

if __name__ == '__main__':
    x, sr = load(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else None)
    d, nk, nb = measure(x, sr)
    # viés do próprio método: mesma medição num sinal sintético com kick e bip simultâneos
    t = np.arange(int(sr * 6)) / sr; syn = np.zeros_like(t)
    for s0 in np.arange(0.5, 5.5, 0.5):
        n0 = int(s0 * sr); tt = t[:int(0.4 * sr)]
        f = 50 + 70 * np.exp(-tt * 30); ph = np.cumsum(2 * np.pi * f / sr)
        syn[n0:n0 + len(tt)] += 0.8 * np.sin(ph) * np.exp(-tt * 12)
        ph2 = 2 * np.pi * 1000 * tt; syn[n0:n0 + len(tt)] += 0.5 * np.sin(ph2) * np.exp(-tt / 0.03)
    bias, _, _ = measure(syn, sr)
    corr = d - np.median(bias)
    print(f'kicks {nk}  efeitos {nb}  pares {len(d)}  viés do método {np.median(bias):+.2f} ms (descontado)')
    print(f'efeito − kick: mediana {np.median(corr):+.2f} ms  desvio {corr.std():.2f}  min {corr.min():+.2f}  max {corr.max():+.2f}')
