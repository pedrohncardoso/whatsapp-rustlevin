mod models;
mod storage;
mod ui;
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
        .window_size((1100.0, 720.0))
        .run()
}
