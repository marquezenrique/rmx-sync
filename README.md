# RMX Sync

App com só três efeitos do projeto `RMX ABLETON 5.0.als`: X-Pad, Noise e Revolo Noise.
Os três ficam travados na fase da sessão Ableton Link, com quantum de 4 batidas, igual ao Rekordbox.

> Este README é provisório e cresce a cada etapa. Ao final ele terá setup completo, uso e limitações.

## Estado
| Etapa | O que faz | Estado |
|---|---|---|
| 1 | Link: BPM, peers, contador de batidas, click travado na sessão | **pronta** |
| 2 | Passthrough Rekordbox → app → saída, medição de fase pelos kicks, calibração | **pronta** |
| 3 | X-Pad (prioridade) | próxima |
| 4 | Noise com tremolo sincronizado | — |
| 5 | Revolo Noise | — |
| 6 | MIDI Learn (LPD8 MK2) | — |

## Estrutura
- `engine/` — Rust: Link (`rusty_link`), áudio (`cpal`), MIDI (`midir`). Tem testes e um CLI de diagnóstico (`rmx-cli`).
- `app/` — Tauri 2 + React/TypeScript (interface).
- `assets/rmx_spec.json` — especificação extraída do `.als` por `tools/extract_spec.py` (samples, fatias do roll, faixas dos knobs, mapa MIDI).

## Setup da etapa 2 (roteamento)
```
Rekordbox ──(PC MASTER OUT)──▶ cabo virtual ──▶ RMX Sync ──▶ Scarlett ou notebook ──▶ caixas
   └── fone de cue continua no DDJ (sem os efeitos)
```
1. Instale o cabo virtual: **VB-Cable** no Windows (vb-audio.com/Cable) ou **BlackHole 2ch** no Mac. Reinicie.
2. No Rekordbox: Preferências → Áudio → marque "Output audio from the computer's built-in speakers and your DJ equipment (PC MASTER OUT)" e escolha o cabo como saída do computador ("CABLE Input" no Windows, "BlackHole 2ch" no Mac).
3. A saída master do DDJ **não** vai para as caixas. Só a saída do RMX Sync vai.
4. No RMX Sync: Entrada = cabo ("CABLE Output" / "BlackHole 2ch"), Saída = Scarlett ou alto-falante, Iniciar.
5. Toque uma faixa com kick marcado, com o [LINK] da deck ligado. Depois de ~10 s, **Kicks medidos** passa de 8 e aparece o **Erro previsto na saída**.
6. Clique **Calibrar**. O valor fica salvo. O erro previsto tem que ficar perto de 0 (verde = menos de 5 ms).

### O que cada número significa
- **Atraso da música**: quanto o kick chega depois (+) ou antes (−) da grade do Link na entrada do app. É uma propriedade do Rekordbox + cabo + grid da faixa.
- **Passthrough**: atraso entrada → saída dentro do app, medido a cada buffer pelos timestamps. Os efeitos acompanham sozinhos.
- **Total aplicado** = atraso da música calibrado + passthrough + ajuste fino. É quanto os efeitos são atrasados em relação à grade do Link para coincidir com a música que sai.
- **Erro previsto na saída** = calibrado + ajuste fino − atraso da música medido agora. Se a faixa trocar e o grid for diferente, esse número mostra.
- **Drift**: diferença de velocidade entre o relógio do cabo e o da saída. O app compensa com um resampler.

## Como a fase é calculada
Em cada buffer de áudio, o engine calcula o host time em que o primeiro frame vai sair do alto-falante:
relógio do Link filtrado + latência de saída informada pelo driver + ajuste fino manual.
O engine pergunta ao Link qual batida acontece nesse instante, e todo evento (click, disparo do X-Pad, LFO) é posicionado no frame exato.
Não existe timer próprio.

## Testar a etapa 1
1. No Rekordbox, modo Performance: ligue o [LINK] global e o [LINK] da deck que está tocando.
2. Abra o RMX Sync. **Peers** tem que mostrar 1 ou mais, e o BPM tem que ser o da sessão.
3. Escolha a saída, clique **Iniciar** e escute o click (agudo no 1) junto com a música.
4. Se o click estiver adiantado ou atrasado, use o **Ajuste fino** (+ = mais tarde). Na etapa 2 isso passa a ser medido automaticamente.

CLI (sem interface): `rmx-cli link 30`, `rmx-cli devices`, `rmx-cli inputs`, `rmx-cli click <id> 30`, `rmx-cli pass <entrada> <saída> 60`, `rmx-cli selftest`.

## Validação (medida aqui, em Linux com PulseAudio)
Teste ponta a ponta com áudio real. Um processo toca kicks no cabo virtual, 17 ms depois da grade do Link (simula o Rekordbox). O RMX Sync faz o passthrough para a saída com o click ligado e calibra. A saída final é gravada e medida por `tools/measure_phase.py`, que desconta o viés do próprio método:

| Medida | Resultado |
|---|---|
| Atraso da música medido pelo app (real: 17 ms) | +15,7 ms ± 0,1 |
| Efeito − kick na saída, depois de calibrar (40 s, 80 kicks) | **mediana −0,76 ms**, desvio 1,6 ms |
| Dois peers Link em processos separados tocando juntos | mediana +0,02 ms |

Os números das placas de verdade (Windows/Mac) vêm da gravação que você fizer no seu setup.

## Build
- CI (`.github/workflows/build.yml`) gera o instalador Windows (`.exe`/`.msi`) e o `.dmg` para Mac Apple Silicon.
- Build local: Rust estável, Node 22, CMake e LLVM/Clang (o `rusty_link` compila o Link em C++ e gera bindings com bindgen). No Windows também é preciso o Visual Studio Build Tools (C++).
  ```
  cd app && npm ci && npx tauri build
  ```

## Licença do Link
O Ableton Link é GPLv2 para uso open source. Para distribuir o app de forma fechada, é preciso a licença comercial da Ableton.
