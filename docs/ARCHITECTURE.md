# Arquitetura — `whatsapp-rustlevin`

Este documento descreve a arquitetura interna, os fluxos de dados, as estratégias de persistência/concorrência e as principais decisões técnicas (**ADRs**) do `whatsapp-rustlevin`.

## 1. Visão Geral e Princípios

- **100% nativo em Rust:** interface construída em `iced 0.14` (Elm Architecture: *state → update → view*) sobre backend `whatsapp-rust 0.9` em runtime `tokio`.
- **Isolamento estrito de I/O:** a thread da UI nunca bloqueia em rede, protocolo ou consultas SQLite pesadas; a comunicação acontece por canais assíncronos `tokio::sync::mpsc::unbounded_channel` (`WaCommand` e `Box<WaEvent>`).
- **Higiene de CPU:** timers de animação e polling (stickers animados, vídeo, áudio, status, digitação e auto-lock) são ativados em `subscription()` **somente** quando há recurso ativo e a janela está elegível.
- **Privacidade de identificadores:** identificadores internos `@lid` nunca são expostos diretamente na UI; nomes exibidos passam por resolução em `ContactDirectory` e sanitização.

## 2. Diagrama de Arquitetura

```mermaid
flowchart LR
    UI["iced UI (src/ui/)"]
    Worker["WA Worker Tokio (src/wa/)"]
    Batcher["WriteBatcher (40ms / 64 ops)"]
    Storage["AppStorage SQLite (src/storage/)"]
    SessionDB["whatsapp_session.db"]
    MsgDB["zap_messages.db"]
    Native["Integrações Windows"]
    Media["Pipeline Mídia (ffmpeg + rodio + cpal)"]

    UI -->|"WaCommand (mpsc)"| Worker
    Worker -->|"Box&lt;WaEvent&gt; (mpsc)"| UI
    Worker -->|"Avatares, mídias, status, canais"| Batcher
    Batcher -->|"Transação única"| Storage
    Worker -->|"Sessão Multi-Device"| SessionDB
    Storage -->|"SAVEPOINT reentrante"| MsgDB
    UI -->|"Leituras rápidas / rascunhos / settings"| Storage
    UI --> Native
    UI --> Media
```

## 3. Mapa de Módulos

### Módulos raiz (`src/`)
| Arquivo | Responsabilidade |
| --- | --- |
| `main.rs` | Inicializa `tracing`, migra dados legados (`paths`), garante instância única (`desktop`) e inicia o loop `iced`. |
| `models.rs` | Contratos compartilhados (`Chat`, `ChatMessage`, `MessageMediaInfo`, `AppSettings`, `WaCommand`, `WaEvent`) e normalização de JIDs/telefones. |
| `paths.rs` | Resolve `%APPDATA%\whatsapp-rustlevin\` (ou `WHATSAPP_RUSTLEVIN_DATA_DIR`) e migra bancos/caches legados sem apagar originais. |
| `desktop.rs` | Mutex Win32 de instância única e System Tray nativa (`Shell_NotifyIconW`) com tooltip dinâmico e `Drop` limpo. |
| `security.rs` | Bloqueio local com Windows DPAPI (`CryptProtectData`/`CryptUnprotectData`), sal via `BCryptGenRandom` e SHA-256 (100k iterações). |
| `media_pause.rs` | Integração WinRT SMTC (`GlobalSystemMediaTransportControlsSessionManager`) para pausar/retomar mídia externa. |
| `export.rs` | Exportação assíncrona de conversas em texto (`.txt`) e arquivo compactado (`.zip` deflate) com mídias locais deduplicadas. |
| `media.rs` | Gerencia `media_cache/{thumbs,images,stickers,videos,audio,docs}`, preparo de upload, stickers WebP 512x512 e waveforms via `ffmpeg`. |
| `audio.rs` | `AudioPlayer` (`ffmpeg` → `rodio::Sink`, seek, velocidade `1x/1.5x/2x`) e `VoiceRecorder` (`cpal` → OGG/Opus + waveform). |
| `video_player.rs` | Player de vídeo embutido na janela `iced` com frames RGBA em buffer curto + áudio `rodio::Sink` sincronizado. |
| `avatars.rs` | Cache e recorte circular de fotos de perfil em disco. |
| `formatting.rs` | Parser de formatação WhatsApp (negrito, itálico, tachado, código, citações, menções e URLs). |
| `link_preview.rs` | Fetch seguro (bloqueio de IPs privados) e parser de tags Open Graph + cálculo/limpeza de cache. |
| `notify.rs` | Toasts nativos do Windows (`winrt-notification`) e chime sintetizado via `rodio`. |
| `sticker_tray.rs` | Catálogo de emojis categorizado e busca PT/EN insensível a acentos. |
| `icons.rs` | Vetores SVG inline renderizados via `iced::widget::svg`. |

### Pacote `src/storage/` (10 arquivos)
- `mod.rs` — struct `AppStorage`, conexão SQLite, migrações idempotentes (`ensure_column`), `run_in_transaction` reentrante (`SAVEPOINT`), limpeza (`clear_all`) e migração de caminhos relativos.
- `contacts.rs` — cache em memória `ContactDirectory` (aliases LID ↔ PN, push names, nomes salvos) com invalidação em mutações.
- `chats.rs` — CRUD de conversas, fixar/arquivar/silenciar/bloquear, rascunhos (`chat_drafts`) e `ephemeral_expiration`.
- `messages.rs` — inserção/hidratação de mensagens, edição, revogação, favoritos, fixação e busca.
- `receipts.rs` — recibos por participante em grupos e DM, e backfill de status.
- `media.rs` — tabela `message_media`, metadados criptográficos, estados de download e itens compartilhados (Mídias/Links/Docs).
- `polls_extras.rs` — enquetes, votos, reações (`message_reactions`), stickers recentes e `AppSettings`.
- `status_channels.rs` — grupos de status (24h), canais (`newsletters`) e posts HD.
- `calls_communities.rs` — histórico de ligações e comunidades/subgrupos.
- `tests.rs` — suíte de testes unitários de persistência.

### Pacote `src/wa/` (11 arquivos)
- `mod.rs` — constantes de concorrência/TTL e reexportação de `spawn_worker`.
- `worker.rs` — loop principal Tokio, conexão `whatsapp-rust`, despacho de `WaCommand` e eventos do protocolo (incluindo pareamento QR e código de 8 dígitos).
- `write_batching.rs` — `WriteBatcher` que coalesce escritas de avatares, mídias, status e canais (40ms ou 64 ops) em transação única; garante `flush()` antes de `clear_all()` no logout.
- `proto.rs` — extração de protobufs (`image`, `sticker`, `video`, `ptv`, `audio`, `document`, `reaction`, `MESSAGE_EDIT`, `EPHEMERAL_SETTING`, enquetes, vCard, localização).
- `media.rs` — download criptografado com semáforos dedicados e deduplicação, reupload (`404`/`410`), PDO (`send_pdo_placeholder_resend_request`, `fetch_message_history`) e upload.
- `actions.rs` — envio de texto/mídia (com `ephemeral_expiration`), reações, edição, revogação, encaminhamento, `mark_as_read`/`mark_as_played`, presença, `chatstate`, ações de chat e `set_disappearing_timer`.
- `sync.rs` — `HistorySync`, sincronização de contatos, avatares e grupos.
- `status.rs` — ingestão, envio, visualização, resposta, reação e mídia de `status@broadcast`.
- `channels.rs` — sincronização de canais, download de mídia HD, reações e encaminhamento.
- `calls_communities.rs` — chamadas, links de ligação e comunidades/subgrupos.
- `tests.rs` — testes unitários do backend.

### Pacote `src/ui/` (17 arquivos)
- `mod.rs` — struct `App`, streams de eventos (`wa_event_stream`, `tray_event_stream`), `subscription()`, `view()`, tela de bloqueio e tela de pareamento (QR / 8 dígitos).
- `state.rs` — enum `Message` (com `Message::Wa(Box<WaEvent>)`), enums de navegação/filtros e structs de estado de modais/painéis.
- `update.rs` — máquina de estados central (`App::update`), controle de `last_activity_at`, rascunhos, exportação, bloqueio, bandeja e SMTC.
- `wa_events.rs` — processamento de `WaEvent` vindos do worker Tokio.
- `rail_sidebar.rs` — rail lateral de seções e lista de conversas (com preview de `Rascunho:`, anel verde de status, badges de mídia e status de digitação).
- `chat.rs` — cabeçalho (presença + selo de mensagens temporárias), timeline, bolhas, composer e menu `⋮`.
- `media_views.rs` — renderização inline de imagens, stickers animados, cards de vídeo/áudio/documento e grade de mídias.
- `media_cache.rs` — cache limitado de handles RGBA decodificados em background (`MAX_MEDIA_HANDLES`).
- `panels.rs` — painéis laterais (Info da Mensagem, Perfil do Contato, Dados do Grupo com temporárias/exportação, Favoritas, Meu Perfil).
- `modals.rs` — modais (encaminhar, apagar, criar enquete, preview de envio, lightbox de foto/mídia, player de vídeo embutido, confirmação de ações).
- `calls.rs` — seção de ligações e banner de chamada recebida.
- `status.rs` — lista, composer e viewer de status com autoplay.
- `channels_communities.rs` — seções de canais e comunidades.
- `settings.rs` — tema Claro/Escuro, escala de fonte, papel de parede, notificações, Desktop/Bandeja, Segurança/DPAPI e cache.
- `theme.rs` — paletas (`UiPalette` escura/clara) e estilos `iced`.
- `helpers.rs` — utilitários puros de formatação, classificação de arquivos, busca e layout.
- `tests.rs` — testes unitários da camada de UI.

## 4. Persistência SQLite e Concorrência

1. **Separação de bancos:** `whatsapp_session.db` pertence ao `whatsapp-rust` (chaves criptográficas/sessão Signal/Multi-Device); `zap_messages.db` pertence à aplicação (`AppStorage`).
2. **Migrações idempotentes:** novas colunas são adicionadas na abertura via `ensure_column`, preservando bases existentes sem passos manuais.
3. **Transações reentrantes (`SAVEPOINT`):** `AppStorage::run_in_transaction` usa `AtomicUsize` + `TxDepthGuard` para abrir `BEGIN` na camada externa e `SAVEPOINT` em chamadas aninhadas, garantindo rollback seguro em erros ou panics.
4. **Write Batching (`WriteBatcher`):** eventos de alta frequência durante sync inicial (avatares, estados de mídia, status e canais) são agrupados em memória (coalescendo `AvatarFound`/`AvatarNotFound` com `AvatarTouchChecked`) e gravados em lote a cada **40ms** ou **64 operações**. Antes de `clear_all()` no logout, o worker executa `write_batcher.flush().await`.
5. **Cache `ContactDirectory`:** evita reconsultas repetidas em SQLite para resolver nomes de remetentes e aliases `@lid` em grupos e listas, sendo invalidado apenas em mutações.

## 5. Pipeline de Mídia e Otimizações

- **Semáforos separados e download atômico:** downloads concorrentes são limitados e arquivos maiores (vídeos/documentos) gravam em `.part` antes de rename atômico.
- **Recuperação de mídias antigas (PDO):** mensagens antigas sem metadados ficam marcadas como `NeedsPhoneSync` e podem ser buscadas do celular; em erros `404`/`410` da CDN, `media_reupload` é acionado automaticamente.
- **Decodificação RGBA assíncrona:** imagens e thumbnails são decodificados fora da thread de renderização com redimensionamento *Triangle* e enviados em lotes pequenos (`MEDIA_DECODE_CHUNK_SIZE`) para evitar travar a interface.
- **Perfis de compilação (`Cargo.toml`):**
  - `dev`: `debug = "line-tables-only"`, `[profile.dev.package."*"] opt-level = 2`, `image` em `opt-level = 3` (iterações rápidas sem UI/decodificação lentas).
  - `release`: `opt-level = 3`, `lto = "thin"`, `codegen-units = 4`, `strip = "symbols"`.

## 6. Registros de Decisão Arquitetural (ADRs)

### ADR-001 — Modularização por domínio e `WriteBatcher` SQLite
- **Contexto:** os arquivos monolíticos `storage.rs`, `wa.rs` e `ui.rs` passaram de milhares de linhas, dificultando manutenção e revisão; escritas unitárias no SQLite durante sync competiam por lock.
- **Decisão:** dividir cada camada em submódulos de domínio (`src/storage/`, `src/wa/`, `src/ui/`), introduzir transações reentrantes com `SAVEPOINT` e adicionar `WriteBatcher` no worker.
- **Consequência:** fronteiras claras de responsabilidade, menos conflitos de edição e menos contenção de escrita em disco.

### ADR-002 — Bloqueio local com Windows DPAPI em vez de SQLCipher/OpenSSL
- **Contexto:** queria-se proteger o acesso local ao aplicativo. Compilar `rusqlite/bundled-sqlcipher-vendored-openssl` no ambiente Windows atual exigiria `perl` e `nasm` no `PATH`.
- **Decisão:** implementar bloqueio de tela/app usando **Windows DPAPI** (`CryptProtectData`/`CryptUnprotectData`), sal aleatório de 16 bytes via `BCryptGenRandom` e derivação SHA-256 em 100.000 iterações com comparação em tempo constante.
- **Consequência:** zero dependências externas de build (usa `windows 0.58`, já no `Cargo.lock`) e segredo vinculado ao usuário Windows. *Escopo:* protege a abertura e o uso da UI do app (e o segredo armazenado em `app_lock.dpapi`), **não** cifra os arquivos `.db` em repouso como o SQLCipher faria.

### ADR-003 — Players de vídeo e áudio embutidos (`ffmpeg` + `rodio` + `cpal`)
- **Contexto:** abrir vídeos no player externo do Windows quebrava a experiência do app; `rodio` sozinho não cobre todos os codecs de vídeo/Opus do WhatsApp.
- **Decisão:** usar `ffmpeg.exe`/`ffprobe.exe` (com `CREATE_NO_WINDOW`) para decodificação de frames RGBA e áudio PCM alimentando `rodio::Sink` sincronizado, e `cpal` + `ffmpeg` (`libopus`) para gravação PTT.
- **Consequência:** experiência integrada dentro da janela `iced` com seek, velocidade, loop de GIF e encerramento limpo do processo `ffmpeg` no `Drop`/stop; requer `ffmpeg`/`ffprobe` no `PATH`.

### ADR-004 — Dados em `%APPDATA%\whatsapp-rustlevin` com migração não-destrutiva
- **Contexto:** armazenar bancos e caches na raiz do repositório misturava dados do usuário com código-fonte.
- **Decisão:** centralizar todos os caminhos em `src/paths.rs` apontando para `%APPDATA%\whatsapp-rustlevin\` (com override via `WHATSAPP_RUSTLEVIN_DATA_DIR`) e copiar automaticamente dados legados na inicialização sem deletar a origem.
- **Consequência:** instalação mais limpa, backups previsíveis e zero perda de histórico na migração.

### ADR-005 — Win32/WinRT direto via crate `windows` para desktop
- **Contexto:** instância única, System Tray e pausa de mídia externa (SMTC) são recursos nativos do Windows.
- **Decisão:** usar APIs Win32/WinRT diretamente através da crate oficial `windows 0.58` (já presente no grafo de dependências).
- **Consequência:** menor superfície de crates de terceiros, integração confiável com o shell do Windows e encerramento determinístico de recursos (`Drop` em `SingleInstanceGuard` e `SystemTrayHandle`).
