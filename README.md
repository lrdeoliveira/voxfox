# VoxFox

Ditado por voz gratuito: segure um atalho, fale, e o texto aparece onde o cursor está.
A transcrição roda no próprio computador com um modelo de voz de código aberto — nada é enviado para a internet.

Funciona em **macOS**, **Windows** e **Linux**. Escrito em Rust.

## O que faz

- Ditado ao segurar o atalho (solte para terminar) ou com as mãos livres.
- Cola o texto sozinho no app em uso; guarda o histórico localmente.
- Dicionário de palavras, atalhos de texto, estilos por tipo de app, notas.
- Três tamanhos de modelo de voz (Rápido, Equilibrado, Preciso), baixados pelo próprio app.
- Barra de status pequena, embaixo ou na lateral da tela: arraste com o mouse ou escolha o lado no app.
- Modo claro, escuro ou automático (acompanha o computador), em Ajustes → Aparência.

## Atalhos de fábrica

| | macOS | Windows | Linux |
|---|---|---|---|
| Ditar (segurando) | fn | Ctrl + Win | Ctrl + Alt |
| Mãos livres | fn + Espaço | Ctrl + Win + Espaço | Ctrl + Alt + Espaço |
| Colar o último ditado | ⌃ + ⌘ + V | Ctrl + Alt + V | Ctrl + Alt + V |
| Cancelar | Esc | Esc | Esc |

Todos podem ser trocados em Ajustes.

## Instalar

Os pacotes prontos de Windows e Linux ficam na página de *Releases* deste repositório.

- **macOS** — `cargo build --release && ./target/release/voxfox --install` coloca o app em Aplicativos.
  Na primeira abertura, permita Microfone e Acessibilidade.
- **Windows** — abra `VoxFox.exe` (não precisa instalar).
- **Linux** — `sh instalar.sh` dentro da pasta do pacote.

## Compilar

- macOS: `cargo build --release` (precisa do Xcode Command Line Tools e do CMake).
- Para ver o que o atalho global recebe em um computador, abra o app com a variável `VOXFOX_KEY_LOG=/caminho/arquivo.txt`.
- Windows e Linux: `packaging/build-linux-windows.sh` compila as duas versões dentro de um contêiner (Docker) e deixa os pacotes em `dist/`.

## Limites conhecidos

- **Linux**: o atalho global e a colagem automática usam o X11. Em sessão Wayland use o botão "Ditar agora" ou entre pela sessão Xorg.
- **Windows e Linux**: precisam de um processador com AVX2 (comum desde 2013).
- **Windows**: usa a placa de vídeo (Vulkan 1.2) quando há uma compatível; sem ela, a transcrição roda no processador e os modelos menores são os mais indicados. Na primeira abertura, a preparação da placa pode levar alguns segundos.
- **Linux**: o atalho e a colagem ainda não foram testados em um computador real — relatos são bem-vindos.
- **Linux**: precisa de uma distribuição recente (Ubuntu 24.04+, Debian 12+, Fedora 38+).
- **Windows**: o programa não tem assinatura de editor, então o SmartScreen pede confirmação na primeira abertura.
- Fora do macOS o app não lê o texto ao redor do cursor (maiúsculas e espaços são decididos só pelo ditado).

## Pastas

- `src/` — o app (`macos.rs`, `windows.rs` e `linux.rs` guardam o que é próprio de cada sistema).
- `packaging/` — scripts de compilação e arquivos que acompanham os pacotes.

Os dados do usuário ficam em `~/Library/Application Support/VoxFox` (macOS), `%APPDATA%\VoxFox` (Windows) ou `~/.local/share/VoxFox` (Linux).

## Licença

MIT — veja o arquivo `LICENSE`. O ícone da raposa é arte própria do projeto.

Projeto independente, sem vínculo com outros produtos de ditado por voz.
