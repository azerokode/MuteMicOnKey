//! 알림 영역 아이콘. 창을 닫아도 계속 동작하도록 한다.

use crate::{app::app, icon, overlay};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use windows::{
    Win32::{
        Foundation::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, Result, w},
};

const CLASS: PCWSTR = w!("MuteMicOnKeyTray");
const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOW_MAIN: u32 = WM_APP + 2;
const MENU_OPEN: usize = 1;
const MENU_EXIT: usize = 2;

static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

pub fn set_main_window(hwnd: isize) {
    MAIN_WINDOW.store(hwnd, Ordering::Release);
}

fn main_window() -> Option<HWND> {
    let hwnd = MAIN_WINDOW.load(Ordering::Acquire);
    (hwnd != 0).then_some(HWND(hwnd as *mut _))
}

pub fn hide_main() {
    if let Some(hwnd) = main_window() {
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

pub fn is_minimized() -> bool {
    main_window().is_some_and(|hwnd| unsafe { IsIconic(hwnd) }.as_bool())
}

pub fn show_main() {
    if let Some(hwnd) = main_window() {
        unsafe {
            let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(hwnd);
        }
        if let Some(ctx) = app().ui.get() {
            ctx.request_repaint();
        }
    }
}

/// 이미 실행 중인 인스턴스의 설정 창을 연다.
pub fn activate_existing() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(CLASS, None) {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            let _ = PostMessageW(Some(hwnd), WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
        }
    }
}

fn notify(hwnd: HWND, action: NOTIFY_ICON_MESSAGE) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
        uCallbackMessage: WM_TRAY,
        hIcon: icon::tray().unwrap_or_default(),
        ..Default::default()
    };
    for (dst, src) in data.szTip.iter_mut().zip("MuteMicOnKey".encode_utf16()) {
        *dst = src;
    }
    unsafe {
        let _ = Shell_NotifyIconW(action, &data);
        let _ = DestroyIcon(data.hIcon);
    }
}

fn create() -> Result<()> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        });
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            w!("MuteMicOnKey Tray"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        notify(hwnd, NIM_ADD);
        Ok(())
    }
}

/// 트레이와 오버레이 창을 만들고 메시지 루프를 돌리는 스레드 본문
pub fn run() {
    if let Err(e) = create().and_then(|()| overlay::create()) {
        eprintln!("창 생성 실패: {e}");
    }
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe fn show_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("설정 열기"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("종료"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // 메뉴 바깥을 클릭했을 때 닫히려면 포그라운드여야 한다.
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, pt.x, pt.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        match picked.0 as usize {
            MENU_OPEN => show_main(),
            MENU_EXIT => {
                app().shutdown();
                notify(hwnd, NIM_DELETE);
                std::process::exit(0);
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => match lp.0 as u32 {
            WM_LBUTTONUP => show_main(),
            WM_RBUTTONUP => unsafe { show_menu(hwnd) },
            _ => {}
        },
        WM_SHOW_MAIN => show_main(),
        // 로그오프/시스템 종료: 음소거된 채로 남지 않게 한다.
        WM_ENDSESSION if wp.0 != 0 => app().shutdown(),
        // 탐색기가 재시작되면 아이콘을 다시 등록해야 한다.
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => notify(hwnd, NIM_ADD),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
