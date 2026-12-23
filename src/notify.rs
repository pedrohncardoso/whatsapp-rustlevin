#[allow(dead_code)]
pub fn notify_incoming_message(_title: &str, _body: &str) {
    #[cfg(windows)]
    let _ = std::marker::PhantomData::<winrt_notification::Toast>;
}

#[allow(dead_code)]
pub fn play_notification_chime() {}
