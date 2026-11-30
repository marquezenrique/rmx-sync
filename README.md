# RMX Sync

App com só três efeitos do projeto `RMX ABLETON 5.0.als`: X-Pad, Noise e Revolo Noise.
Os três ficam travados na fase da sessão Ableton Link, com quantum de 4 batidas, igual ao Rekordbox.

> Este README é provisório e cresce a cada etapa. Ao final ele terá setup completo, uso e limitações.

## Estado
| Etapa | O que faz | Estado |
|---|---|---|
| 1 | Link: BPM, peers, contador de batidas, click travado na sessão | **pronta** |
| 2 | Passthrough Rekordbox → app → saída, medição de latência | próxima |
| 3 | X-Pad (prioridade) | — |
| 4 | Noise com tremolo sincronizado | — |
| 5 | Revolo Noise | — |
| 6 | MIDI Learn (LPD8 MK2) | — |

## Estrutura
- `engine/` — Rust: Link (`rusty_link`), áudio (`cpal`), MIDI (`midir`). Tem testes e um CLI de diagnóstico (`rmx-cli`).
- `app/` — Tauri 2 + React/TypeScript (interface).
- `assets/rmx_spec.json` — especificação extraída do `.als` por `tools/extract_spec.py` (samples, fatias do roll, faixas dos knobs, mapa MIDI).

## Como a fase é calculada
Em cada buffer de áudio, o engine calcula o host time em que o primeiro frame vai sair do alto-falante:
relógio do Link filtrado + latência de saída informada pelo driver + ajuste fino manual.
O engine pergunta ao Link qual batida acontece nesse instante, e todo evento (click, disparo do X-Pad, LFO) é posicionado no frame exato.
Não existe timer próprio.

## Testar a etapa 1
1. No Rekordbox, modo Performance: ligue o [LINK] global e o [LINK] da deck que está tocando.
2. Abra o RMX Sync. **Peers** tem que mostrar 1 ou mais, e o BPM tem que ser o da sessão.
3. Escolha a saída, clique **Iniciar** e escute o click (agudo no 1) junto com a música.
4. Se o click estiver adiantado ou atrasado, ajuste o **Ajuste fino** até encaixar e anote o valor em ms. Na etapa 2 isso passa a ser medido automaticamente.

CLI (sem interface): `rmx-cli link 30`, `rmx-cli devices`, `rmx-cli click <id> 30`, `rmx-cli selftest`.

## Build
- CI (`.github/workflows/build.yml`) gera o instalador Windows (`.exe`/`.msi`) e o `.dmg` para Mac Apple Silicon.
- Build local: Rust estável, Node 22, CMake e LLVM/Clang (o `rusty_link` compila o Link em C++ e gera bindings com bindgen). No Windows também é preciso o Visual Studio Build Tools (C++).
  ```
  cd app && npm ci && npx tauri build
  ```

## Licença do Link
O Ableton Link é GPLv2 para uso open source. Para distribuir o app de forma fechada, é preciso a licença comercial da Ableton.
