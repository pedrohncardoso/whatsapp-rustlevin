mod audio;
mod avatars;
mod formatting;
mod icons;
mod link_preview;
mod media;
mod models;
mod notify;
mod sticker_tray;
mod storage;
mod ui;
mod video_player;
mod wa;

fn main() -> iced::Result {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();

    tracing::info!("Iniciando WhatsApp Rustlevin");

    iced::application(ui::App::new, ui::App::update, ui::App::view)
        .title(ui::App::title)
        .theme(ui::App::theme)
        .subscription(ui::App::subscription)
        .window_size((1200.0, 760.0))
        .run()
}
