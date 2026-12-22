# whatsapp-rustlevin

Cliente desktop **100% nativo em Rust** para o WhatsApp (sem Electron nem WebView), construído com [`iced 0.14`](https://github.com/iced-rs/iced) e [`whatsapp-rust 0.9`](https://github.com/oxidezap/whatsapp-rust).

## Arquitetura

```
src/
├── main.rs      # Inicialização do tracing e da aplicação iced
├── models.rs    # Modelos de domínio (Chat, ChatMessage, WaEvent, WaCommand) e normalização de JID
├── storage.rs   # Persistência local de conversas e mensagens em SQLite (zap_messages.db)
├── wa.rs        # Worker Tokio em background com o protocolo Multi-Device (whatsapp_session.db)
└── ui.rs        # Interface gráfica nativa escura em iced (pareamento via QR Code e tela de chats)
```

- **Sessão e mensagens ficam separadas:** o protocolo `whatsapp-rust` gerencia chaves/sessão em `whatsapp_session.db`, enquanto o histórico local de UI fica em `zap_messages.db`.
- Ambos os bancos (`*.db`) estão no `.gitignore` para nunca expor sua sessão ou mensagens no Git.

## Pré-requisitos (Windows)

- [Rust](https://rustup.rs/) (`stable-x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools com a carga de trabalho **Desenvolvimento para desktop com C++**

## Como executar

```powershell
# Modo desenvolvimento
cargo run

# Modo otimizado (binário mais leve e rápido)
cargo run --release
```

Para rodar os testes unitários:

```powershell
cargo test
```

## Como conectar sua conta

1. Ao abrir o aplicativo pela primeira vez, um **QR Code** aparecerá na tela.
2. No celular, abra o **WhatsApp** → **Aparelhos conectados** → **Conectar aparelho**.
3. Escaneie o QR Code exibido.
4. Após o pareamento, sua sessão fica salva em `whatsapp_session.db` e não será necessário escanear novamente nas próximas execuções.

## Aviso

Este é um cliente **não oficial**, sem afiliação com o WhatsApp ou a Meta. Ele implementa o protocolo Multi-Device de forma experimental para uso pessoal e pode parar de funcionar se o protocolo mudar.
