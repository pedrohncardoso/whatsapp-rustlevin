# whatsapp-rustlevin

Cliente desktop **100% nativo em Rust** para o WhatsApp (sem Electron, Chromium ou WebView), construído com [`iced 0.14`](https://github.com/iced-rs/iced) e [`whatsapp-rust 0.9`](https://github.com/oxidezap/whatsapp-rust) (Rust edition 2024).

Para detalhes de arquitetura, fluxo assíncrono, persistência SQLite e decisões de engenharia (ADRs), consulte [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md). Para o histórico de mudanças, consulte [`CHANGELOG.md`](CHANGELOG.md).

## Funcionalidades

### Mensagens & Conversas
- **Formatação rica e links:** negrito, itálico, tachado, código inline/blocos, citações e previews de links Open Graph com cache local.
- **Interações completas:** menções `@` em grupos, respostas citadas, encaminhamento múltiplo, reações rápidas (`👍 ❤️ 😂 😮 😢 🙏`), edição em até 15 minutos, apagar para mim ou para todos, fixar e favoritar mensagens.
- **Recibos detalhados:** status de envio, entregue e lido por participante em grupos (azul apenas quando todos visualizaram) com painel de detalhes.
- **Produtividade:** busca dentro da conversa (`Ctrl+F`), busca rápida global (`Ctrl+K`), rascunhos persistidos automaticamente por conversa (`Rascunho:` na barra lateral), mensagens temporárias (`24h`, `7 dias`, `90 dias` ou desativadas) e sincronização de leitura (`mark_as_read` / `mark_as_played`).
- **Tipos ricos:** enquetes, cartões de contato (vCard), localização, visualização única e painéis completos de contato/grupo (mídias, links, docs, gestão de grupo e ações de bloquear/limpar/apagar conversa).

### Mídias & Players Embutidos
- **Imagens & Lightbox:** renderização inline proporcional, grade visual 3xN no painel de perfil/grupo, zoom/navegação na galeria e salvar como.
- **Figurinhas (stickers):** estáticas e animadas (WebP), sem fundo de bolha, com bandeja de emojis/stickers recentes e pausa automática de ticks quando a janela está fora de foco.
- **Vídeo embutido com áudio:** reprodução **100% dentro da janela do app** via `ffmpeg` + `rodio` (sem abrir player externo do Windows), com Play/Pause, seek, volume/mudo e loop para GIFs.
- **Áudio & Gravação PTT:** player com waveform clicável, velocidade `1x` / `1.5x` / `2x` e gravação de voz pelo microfone via `cpal` codificada em OGG/Opus.
- **Documentos & Anexos:** envio e recebimento de arquivos, menu `+`, colar imagem via `Ctrl+V`, arrastar e soltar (Drag & Drop) com pré-visualização e legenda.
- **Mídias antigas do celular (PDO):** recuperação sob demanda via `send_pdo_placeholder_resend_request`, `fetch_message_history` e `media_reupload` quando o link da CDN expira.

### Abas do Ecossistema WhatsApp
- **Conversas & Arquivadas:** filtros, fixar, silenciar, marcar como não lida e menu de contexto por conversa.
- **Ligações:** histórico de voz/vídeo, chamadas perdidas, criação de link de ligação e discagem rápida.
- **Status:** anel verde nos contatos com atualizações não vistas, autoplay de imagem/vídeo, resposta e reação rápida, e criação de status de texto ou mídia.
- **Canais:** listagem de canais seguidos, mídia em alta definição (HD), reações, encaminhamento e silenciamento.
- **Comunidades:** visualização de comunidades e subgrupos associados.

### Integração Desktop (Windows)
- **Instância única:** abrir o executável novamente foca a janela já existente (mutex Win32).
- **Bandeja do sistema (System Tray):** opção de minimizar para a bandeja ao fechar no `X`, tooltip com contador de não lidas e menu de clique direito (**Abrir**, **Bloquear**, **Sair**).
- **Bloqueio local (Windows DPAPI):** senha protegida via `CryptProtectData` + sal aleatório (`BCryptGenRandom`) + SHA-256 (100k iterações), bloqueio imediato (`Ctrl+L`) e bloqueio automático por inatividade (`Nunca`, `1`, `5`, `15`, `30 min`).
- **Pausa automática de mídia externa (Windows SMTC):** pausa reprodutores como Spotify/YouTube ao ouvir áudio, vídeo (com som) ou gravar microfone, retomando automaticamente ao encerrar.
- **Notificações nativas:** toast do Windows + som suave sintetizado quando fora de foco (configurável).
- **Exportação de conversas:** exporta histórico em `.txt` ou `.zip` (incluindo mídias locais) via diálogo nativo.
- **Aparência:** temas **Escuro** e **Claro**, papel de parede sutil opcional e escala de fonte configurável.

## Armazenamento e Privacidade

Por padrão, todos os dados locais são gravados em `%APPDATA%\whatsapp-rustlevin\`:

```text
%APPDATA%\whatsapp-rustlevin\
├── whatsapp_session.db      # Sessão e chaves do protocolo Multi-Device (whatsapp-rust)
├── zap_messages.db          # Histórico local de chats, mensagens, recibos, rascunhos e metadados
├── avatars_cache/           # Cache local de fotos de perfil
├── media_cache/             # Cache de thumbnails, imagens, stickers, vídeos, áudios e docs
└── security/
    └── app_lock.dpapi       # Hash da senha local protegido via Windows DPAPI (quando ativado)
```

- **Override de diretório:** defina a variável de ambiente `WHATSAPP_RUSTLEVIN_DATA_DIR` para isolar dados (útil para testes ou múltiplas contas).
- **Migração automática:** se existirem bancos/caches legados na pasta do projeto, eles são copiados automaticamente para `%APPDATA%\whatsapp-rustlevin\` na primeira inicialização sem apagar os originais.
- **Segurança no Git:** `*.db`, `*.db-wal`, `*.db-shm`, `avatars_cache/` e `media_cache/` estão no `.gitignore` para nunca expor sessão ou mensagens.

## Pré-requisitos (Windows)

- [Rust](https://rustup.rs/) (`stable-x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools com a carga de trabalho **Desenvolvimento para desktop com C++**
- [`ffmpeg` e `ffprobe`](https://ffmpeg.org/) disponíveis no `PATH` (necessários para player de vídeo/áudio embutido, waveforms, gravação PTT e thumbnails de vídeo)

## Como executar, testar e gerar docs

```powershell
# Modo desenvolvimento (dependências já compiladas com opt-level = 2)
cargo run

# Build otimizado (target\release\whatsapp-rustlevin.exe, símbolos removidos)
cargo build --release

# Executar todos os testes unitários
cargo test

# Gerar e abrir a documentação Rustdoc dos módulos internos
cargo doc --no-deps --open
```

## Como conectar sua conta

Na tela de pareamento você pode escolher entre dois métodos:

### Opção 1 — QR Code
1. Abra o **WhatsApp** no celular → **Aparelhos conectados** → **Conectar aparelho**.
2. Aponte a câmera para o QR Code exibido no app.

### Opção 2 — Código de 8 dígitos
1. Clique na aba **Código de 8 dígitos** na tela de pareamento.
2. Digite seu número com código do país e DDD (ex.: `+55 11 99999-9999`) e clique em **Gerar código**.
3. No celular, toque em **Conectar com número de telefone** e informe o código `XXXX-XXXX` exibido.

## Atalhos de teclado

| Atalho | Ação |
| --- | --- |
| `Ctrl+K` | Focar busca de conversas |
| `Ctrl+F` | Abrir busca dentro da conversa atual |
| `Ctrl+V` | Colar imagem da área de transferência (pré-visualização de envio) |
| `Ctrl+L` | Bloquear o app imediatamente (quando o bloqueio estiver ativo) |
| `↑` | Editar última mensagem enviada (com campo vazio, dentro de 15 min) |
| `Espaço` | Pausar/retomar vídeo ou status aberto |
| `←` / `→` | Navegar entre itens no Lightbox ou Status |
| `Esc` | Fechar menus, modais, overlays ou seleção |

## Estrutura do Projeto

```text
src/
├── main.rs            # Ponto de entrada, migração de dados, instância única e bootstrap do iced
├── models.rs          # Modelos de domínio, WaCommand, WaEvent e helpers de JID
├── paths.rs           # Resolução de caminhos (%APPDATA%) e migração legada segura
├── desktop.rs         # Single Instance Mutex e System Tray Win32
├── security.rs        # Bloqueio local via Windows DPAPI + BCryptGenRandom + SHA-256
├── media_pause.rs     # Pausa/retomada de mídia externa via Windows SMTC
├── export.rs          # Exportação de conversas em .txt e .zip com mídias
├── media.rs           # Cache de mídia, thumbnails, stickers WebP e documentos
├── audio.rs           # Player de áudio (ffmpeg + rodio) e gravador PTT (cpal)
├── video_player.rs    # Player de vídeo embutido com áudio sincronizado (ffmpeg + rodio)
├── avatars.rs         # Processamento circular e cache de avatares
├── formatting.rs      # Parser de formatação rica e extração de URLs
├── link_preview.rs    # Fetch e cache de previews Open Graph
├── notify.rs          # Notificações toast nativas do Windows e som sintetizado
├── sticker_tray.rs    # Categorias e busca de emojis (PT/EN)
├── icons.rs           # Biblioteca de ícones SVG inline
├── storage/           # Persistência SQLite modular (10 arquivos)
├── wa/                # Worker Tokio Multi-Device modular (11 arquivos)
└── ui/                # Interface gráfica iced 0.14 modular (17 arquivos)
```

## Aviso

Este é um cliente **não oficial**, sem afiliação com o WhatsApp ou a Meta. Ele utiliza o protocolo Multi-Device de forma experimental para uso pessoal e pode parar de funcionar caso o protocolo seja alterado.
