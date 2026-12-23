//! Cliente desktop nativo em Rust para o WhatsApp (`iced 0.14` + `whatsapp-rust 0.9`).
//!
//! O entrypoint executa a migração não-destrutiva de dados legados para o diretório padrão do
//! sistema operacional, garante instância única no Windows e inicia o loop gráfico da UI.

mod audio;
mod avatars;
mod desktop;
mod export;
mod formatting;
mod icons;
mod link_preview;
mod media;
mod media_pause;
mod models;
mod notify;
mod paths;
mod security;
mod sticker_tray;
mod storage;
mod ui;
mod video_player;
mod wa;

fn main() -> iced::Result {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();

    paths::migrate_legacy_data_if_needed();

    let _single_instance = match desktop::acquire_single_instance() {
        Some(guard) => guard,
        None => {
            tracing::info!("Outra instância já está em execução; trazendo janela para frente.");
            return Ok(());
        }
    };

    tracing::info!(
        "Iniciando WhatsApp Rustlevin (dados em {})",
        paths::data_dir().display()
    );

    iced::application(ui::App::new, ui::App::update, ui::App::view)
        .title(ui::App::title)
        .theme(ui::App::theme)
        .subscription(ui::App::subscription)
        .exit_on_close_request(false)
        .window_size((1200.0, 760.0))
        .run()
}
