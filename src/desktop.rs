use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    LockApp,
    Quit,
}

#[cfg(windows)]
pub struct SingleInstanceGuard {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for SingleInstanceGuard {}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
pub struct SingleInstanceGuard;

/// Tenta adquirir o mutex de instância única do aplicativo.
/// Se outra instância já estiver aberta, tenta trazê-la para frente e retorna `None`.
#[cfg(windows)]
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;

    unsafe {
        let handle = CreateMutexW(
            None,
            false,
            windows::core::w!("Local\\WhatsAppRustlevin_SingleInstance_v1"),
        )
        .ok()?;

        if GetLastError() == ERROR_ALREADY_EXISTS {
            focus_app_window();
            let _ = CloseHandle(handle);
            return None;
        }
        Some(SingleInstanceGuard { handle })
    }
}

#[cfg(not(windows))]
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    Some(SingleInstanceGuard)
}

/// Restaura e traz para primeiro plano a janela principal "WhatsApp Rustlevin".
#[cfg(windows)]
pub fn focus_app_window() {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };

    unsafe extern "system" fn enum_cb(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        unsafe {
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if title.starts_with("WhatsApp Rustlevin") {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                    return BOOL(0);
                }
            }
            BOOL(1)
        }
    }

    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(0));
    }
}

#[cfg(not(windows))]
pub fn focus_app_window() {}

#[cfg(windows)]
pub struct SystemTrayHandle {
    hwnd: isize,
    thread: Option<std::thread::JoinHandle<()>>,
    tooltip: std::sync::Arc<std::sync::Mutex<String>>,
}

#[cfg(not(windows))]
pub struct SystemTrayHandle;

#[cfg(windows)]
mod win_tray {
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread;

    use tokio::sync::mpsc;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, HBITMAP, ReleaseDC,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        HICON, HWND_MESSAGE, ICONINFO, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
        TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
        WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
    };

    use super::{SystemTrayHandle, TrayCommand};

    pub(super) const WM_TRAY_ICON: u32 = WM_APP + 10;
    pub(super) const WM_TRAY_QUIT: u32 = WM_APP + 11;
    pub(super) const WM_TRAY_TOOLTIP: u32 = WM_APP + 12;

    const CMD_SHOW: usize = 1001;
    const CMD_LOCK: usize = 1002;
    const CMD_QUIT: usize = 1003;

    struct TrayState {
        cmd_tx: mpsc::UnboundedSender<TrayCommand>,
        tooltip: Arc<Mutex<String>>,
        icon: isize,
    }

    static TRAY_STATE: OnceLock<Mutex<Option<TrayState>>> = OnceLock::new();

    fn with_state<R>(f: impl FnOnce(&TrayState) -> R) -> Option<R> {
        let lock = TRAY_STATE.get()?;
        let guard = lock.lock().ok()?;
        guard.as_ref().map(f)
    }

    fn create_green_circle_icon() -> Option<HICON> {
        const SIZE: i32 = 16;
        let mut bgra = vec![0u8; (SIZE * SIZE * 4) as usize];
        let center = (SIZE as f32 - 1.0) / 2.0;
        let outer_r = center;
        let inner_r = center * 0.48;

        for y in 0..SIZE {
            for x in 0..SIZE {
                let dx = x as f32 - center;
                let dy = y as f32 - center;
                let dist = (dx * dx + dy * dy).sqrt();
                let idx = ((y * SIZE + x) * 4) as usize;
                if dist <= outer_r + 0.3 {
                    let alpha = if dist > outer_r - 0.6 {
                        ((outer_r + 0.3 - dist).clamp(0.0, 1.0) * 255.0) as u8
                    } else {
                        255
                    };
                    // Círculo verde WhatsApp (#25D366) com pequeno ponto/anel branco central
                    let is_ring = dist >= inner_r - 0.8 && dist <= inner_r + 0.7;
                    if is_ring {
                        bgra[idx] = 255;
                        bgra[idx + 1] = 255;
                        bgra[idx + 2] = 255;
                        bgra[idx + 3] = alpha;
                    } else {
                        bgra[idx] = 0x66; // B
                        bgra[idx + 1] = 0xD3; // G
                        bgra[idx + 2] = 0x25; // R
                        bgra[idx + 3] = alpha;
                    }
                }
            }
        }

        unsafe {
            let color_bmp: HBITMAP =
                CreateBitmap(SIZE, SIZE, 1, 32, Some(bgra.as_ptr().cast()));
            if color_bmp.is_invalid() {
                return None;
            }
            let mask_bytes = vec![0u8; (SIZE * 4) as usize];
            let mask_bmp: HBITMAP =
                CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bytes.as_ptr().cast()));
            let _ = GetDC(HWND::default());
            let dc = CreateCompatibleDC(None);
            let info = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask_bmp,
                hbmColor: color_bmp,
            };
            let icon = CreateIconIndirect(&info).ok();
            if !dc.is_invalid() {
                let _ = DeleteDC(dc);
            }
            let _ = ReleaseDC(HWND::default(), GetDC(HWND::default()));
            let _ = DeleteObject(color_bmp);
            if !mask_bmp.is_invalid() {
                let _ = DeleteObject(mask_bmp);
            }
            icon
        }
    }

    fn write_tip(dest: &mut [u16; 128], text: &str) {
        dest.fill(0);
        for (i, ch) in text.encode_utf16().take(127).enumerate() {
            dest[i] = ch;
        }
    }

    fn make_nid(hwnd: HWND, icon: HICON, tooltip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: icon,
            ..Default::default()
        };
        write_tip(&mut nid.szTip, tooltip);
        nid
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_TRAY_ICON => {
                    let event = (lparam.0 & 0xFFFF) as u32;
                    if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                        with_state(|s| {
                            let _ = s.cmd_tx.send(TrayCommand::ShowWindow);
                        });
                    } else if event == WM_RBUTTONUP {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        if let Ok(menu) = CreatePopupMenu() {
                            let _ = AppendMenuW(
                                menu,
                                MF_STRING,
                                CMD_SHOW,
                                windows::core::w!("Abrir WhatsApp Rustlevin"),
                            );
                            let _ = AppendMenuW(
                                menu,
                                MF_STRING,
                                CMD_LOCK,
                                windows::core::w!("Bloquear aplicativo"),
                            );
                            let _ = AppendMenuW(
                                menu,
                                MF_SEPARATOR,
                                0,
                                windows::core::PCWSTR::null(),
                            );
                            let _ = AppendMenuW(
                                menu,
                                MF_STRING,
                                CMD_QUIT,
                                windows::core::w!("Sair"),
                            );
                            let _ = SetForegroundWindow(hwnd);
                            let selected = TrackPopupMenu(
                                menu,
                                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                                pt.x,
                                pt.y,
                                0,
                                hwnd,
                                None,
                            );
                            let _ = DestroyMenu(menu);
                            match selected.0 as usize {
                                CMD_SHOW => {
                                    with_state(|s| {
                                        let _ = s.cmd_tx.send(TrayCommand::ShowWindow);
                                    });
                                }
                                CMD_LOCK => {
                                    with_state(|s| {
                                        let _ = s.cmd_tx.send(TrayCommand::LockApp);
                                    });
                                }
                                CMD_QUIT => {
                                    with_state(|s| {
                                        let _ = s.cmd_tx.send(TrayCommand::Quit);
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                    LRESULT(0)
                }
                WM_TRAY_TOOLTIP => {
                    with_state(|s| {
                        let tip = s
                            .tooltip
                            .lock()
                            .ok()
                            .map(|g| g.clone())
                            .unwrap_or_else(|| "WhatsApp Rustlevin".to_string());
                        let mut nid = make_nid(hwnd, HICON(s.icon as *mut _), &tip);
                        nid.uFlags = NIF_TIP;
                        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                    });
                    LRESULT(0)
                }
                WM_TRAY_QUIT => {
                    let mut nid = NOTIFYICONDATAW {
                        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                        hWnd: hwnd,
                        uID: 1,
                        ..Default::default()
                    };
                    let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
                    let _ = DestroyWindow(hwnd);
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    pub(super) fn spawn() -> (SystemTrayHandle, mpsc::UnboundedReceiver<TrayCommand>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<isize>(1);
        let tooltip = Arc::new(Mutex::new("WhatsApp Rustlevin".to_string()));
        let tooltip_thread = tooltip.clone();

        let thread = thread::spawn(move || unsafe {
            let class_name = windows::core::w!("WhatsAppRustlevinTrayClass");
            let hinstance = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class_name,
                windows::core::w!("WhatsAppRustlevinTray"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                hinstance,
                None,
            ) {
                Ok(h) => h,
                Err(_) => {
                    let _ = ready_tx.send(0);
                    return;
                }
            };

            let icon = create_green_circle_icon().unwrap_or_default();
            let slot = TRAY_STATE.get_or_init(|| Mutex::new(None));
            if let Ok(mut g) = slot.lock() {
                *g = Some(TrayState {
                    cmd_tx,
                    tooltip: tooltip_thread,
                    icon: icon.0 as isize,
                });
            }

            let nid = make_nid(hwnd, icon, "WhatsApp Rustlevin");
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            let _ = ready_tx.send(hwnd.0 as isize);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if let Ok(mut g) = slot.lock() {
                *g = None;
            }
            if !icon.is_invalid() {
                let _ = DestroyIcon(icon);
            }
        });

        let hwnd = ready_rx.recv().unwrap_or(0);
        (
            SystemTrayHandle {
                hwnd,
                thread: Some(thread),
                tooltip,
            },
            cmd_rx,
        )
    }

    pub(super) fn update_tooltip(handle: &SystemTrayHandle, unread_total: u32) {
        if handle.hwnd == 0 {
            return;
        }
        let tip = if unread_total == 0 {
            "WhatsApp Rustlevin".to_string()
        } else if unread_total == 1 {
            "WhatsApp Rustlevin — 1 não lida".to_string()
        } else {
            format!("WhatsApp Rustlevin — {unread_total} não lidas")
        };
        if let Ok(mut g) = handle.tooltip.lock() {
            if *g == tip {
                return;
            }
            *g = tip;
        }
        unsafe {
            let _ = PostMessageW(
                HWND(handle.hwnd as *mut _),
                WM_TRAY_TOOLTIP,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    pub(super) fn shutdown(handle: &mut SystemTrayHandle) {
        if handle.hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    HWND(handle.hwnd as *mut _),
                    WM_TRAY_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            handle.hwnd = 0;
        }
        if let Some(t) = handle.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(windows)]
impl Drop for SystemTrayHandle {
    fn drop(&mut self) {
        win_tray::shutdown(self);
    }
}

#[cfg(windows)]
pub fn spawn_system_tray() -> (SystemTrayHandle, mpsc::UnboundedReceiver<TrayCommand>) {
    win_tray::spawn()
}

#[cfg(not(windows))]
pub fn spawn_system_tray() -> (SystemTrayHandle, mpsc::UnboundedReceiver<TrayCommand>) {
    let (_tx, rx) = mpsc::unbounded_channel();
    (SystemTrayHandle, rx)
}

#[cfg(windows)]
pub fn set_tray_tooltip(handle: &SystemTrayHandle, unread_total: u32) {
    win_tray::update_tooltip(handle, unread_total);
}

#[cfg(not(windows))]
pub fn set_tray_tooltip(_handle: &SystemTrayHandle, _unread_total: u32) {}
