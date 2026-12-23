# Changelog

Todas as mudanças relevantes deste projeto são registradas neste arquivo no formato [Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/).

## [Unreleased] — 0.1.0

### Experiência Desktop Windows (Passo 2)
- **Diretório padrão do SO (`src/paths.rs`):** dados, sessão, caches e segurança movidos para `%APPDATA%\whatsapp-rustlevin\` com override `WHATSAPP_RUSTLEVIN_DATA_DIR` e migração automática não-destrutiva de bancos/caches legados.
- **Instância única e System Tray (`src/desktop.rs`):** mutex Win32 que foca a janela existente ao reabrir o app, minimizar para a bandeja ao fechar no `X` (configurável), tooltip com contador de mensagens não lidas e menu de contexto (**Abrir**, **Bloquear**, **Sair**).
- **Bloqueio do app com Windows DPAPI (`src/security.rs`):** proteção por senha vinculada ao usuário Windows (`CryptProtectData`/`CryptUnprotectData` + `BCryptGenRandom` + SHA-256 em 100k iterações), tela de desbloqueio exclusiva, atalho `Ctrl+L` e bloqueio automático por inatividade (`Nunca`, `1`, `5`, `15`, `30 min`).
- **Pausa automática de mídia externa (`src/media_pause.rs`):** integra Windows SMTC para pausar players externos (Spotify/YouTube) ao ouvir áudio, vídeo com som ou gravar voz, retomando ao pausar ou finalizar.
- **Rascunhos persistidos:** salvamento automático do texto por conversa no SQLite (`chat_drafts`), restauração ao reabrir o chat e indicação `Rascunho:` em verde na barra lateral.
- **Mensagens temporárias:** suporte a `24h`, `7 dias`, `90 dias` e desativadas para contatos e grupos, selo de relógio no cabeçalho e envio com `ephemeral_expiration`.
- **Exportação de conversas (`src/export.rs`):** exportação assíncrona em `.txt` ou `.zip` (deflate, com mídias locais deduplicadas) via seletor nativo.
- **Pareamento por código de 8 dígitos:** alternância entre **QR Code** e **Código de 8 dígitos** na tela de conexão, com geração `XXXX-XXXX` e botão de cópia.

### Arquitetura e Performance (Passo 1)
- **Modularização por domínio:** divisão dos monólitos `storage.rs`, `wa.rs` e `ui.rs` nos pacotes `src/storage/` (10 arquivos), `src/wa/` (11 arquivos) e `src/ui/` (17 arquivos).
- **Persistência mais segura e rápida:** transações reentrantes com `SAVEPOINT` + `TxDepthGuard` no `AppStorage`, `WriteBatcher` no worker Tokio (lotes de 40ms ou 64 ops com `flush()` antes de logout) e cache `ContactDirectory`.
- **Otimização de build e CPU:** perfis `Cargo.toml` (`debug = "line-tables-only"`, deps em `opt-level = 2`, `strip = "symbols"` no release), `Message::Wa(Box<WaEvent>)`, timers condicionais em `subscription()`, decodificação RGBA assíncrona em lotes e correção de handle GDI na bandeja.

### Abas e Ecossistema WhatsApp
- **Rail lateral completo:** Conversas, Arquivadas, Ligações, Status, Canais, Comunidades e Configurações.
- **Status:** anel verde nos avatares com status não vistos, autoplay de imagem/vídeo, resposta e reação rápida, criação de status de texto ou mídia.
- **Canais:** sincronização e listagem corrigidas, mídia em alta definição (HD), reações, encaminhamento e silenciamento.
- **Ligações e Comunidades:** histórico com agrupamento, banner de chamada recebida, links de ligação e visualização de comunidades/subgrupos.
- **Menu de contexto de conversas:** arquivar, fixar, silenciar, marcar como não lida, bloquear, limpar e apagar conversa.

### UX Avançada e Produtividade
- **Texto rico e links:** parser de formatação Markdown do WhatsApp, previews Open Graph com cache local e proteção contra URLs privadas.
- **Produtividade:** busca na conversa (`Ctrl+F`), busca rápida (`Ctrl+K`), menções `@` sem vazamento de `@lid`, enquetes, cartões de contato, localização, mensagens fixadas e favoritas.
- **Gestão e aparência:** ações de grupo, temas Claro/Escuro, papel de parede sutil opcional, escala de fonte e bandeja de emojis categorizada com busca PT/EN.

### Áudio, Reações, Documentos e Presença
- **Áudio:** player embutido com waveform clicável, velocidade `1x`/`1.5x`/`2x` e gravação PTT via microfone (`cpal` → OGG/Opus).
- **Interações:** barra rápida de reações e pílulas nas bolhas, edição de mensagens (15 min), documentos (upload/download/abrir/salvar como), colar imagem (`Ctrl+V`) e Drag & Drop com preview.
- **Presença e sistema:** indicadores online/digitando/gravando, notificações toast nativas do Windows + chime sintetizado, sincronização de leitura (`mark_as_read`) e reprodução (`mark_as_played`).

### Mídias e Base
- **Imagens, stickers e vídeo:** imagens inline + Lightbox, stickers estáticos e animados (WebP), player de vídeo embutido com áudio dentro da janela `iced` (`ffmpeg` + `rodio`), e recuperação de mídias antigas do celular via PDO (`send_pdo_placeholder_resend_request`, `fetch_message_history`, `media_reupload`).
- **Base inicial:** protocolo Multi-Device com `whatsapp-rust`, recibos por participante em grupos/DM, painéis de contato e grupo, e biblioteca de ícones SVG inline.
