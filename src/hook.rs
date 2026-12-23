//! 전역 저수준 키보드 훅.
//!
//! 어떤 키인지는 이 모듈 밖으로 내보내지도, 저장하지도 않는다.
//! "문자 키가 눌렸다"는 사실과 당시의 포그라운드 창만 전달한다.

use crate::{
    app::{Event, app},
    tray,
};
use std::{cell::RefCell, time::Instant};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const REINSTALL_MS: u32 = 60_000;

thread_local!(static DOWN: RefCell<[bool; 256]> = const { RefCell::new([false; 256]) });

/// 비밀번호나 대화에 쓰이는 문자 입력 키인지 (한글 IME 상태에서도 가상 키는 A-Z로 들어온다)
fn is_text_key(vk: u32) -> bool {
    matches!(vk,
        0x20                  // Space
        | 0x30..=0x39         // 0-9
        | 0x41..=0x5A         // A-Z
        | 0x60..=0x6F         // 숫자 패드 숫자와 연산자
        | 0xBA..=0xC2         // ; = , - . / ` 및 일본어/브라질 자판 추가 키
        | 0xDB..=0xDF         // [ \ ] ' 등
        | 0xE2                // 102키 자판의 추가 키
    )
}

/// Ctrl+C 같은 단축키는 제외한다. AltGr(오른쪽 Alt + Ctrl) 조합은 문자 입력이다.
fn is_shortcut(ctrl: bool, alt: bool, right_alt: bool, win: bool) -> bool {
    win || (ctrl != alt) || (ctrl && alt && !right_alt)
}

fn pressed(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0.into()) < 0 }
}

unsafe extern "system" fn hook_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let vk = unsafe { (*(lp.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        if is_text_key(vk) {
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let was_down = DOWN.with_borrow_mut(|d| std::mem::replace(&mut d[vk as usize], down));
            if down
                && !is_shortcut(
                    pressed(VK_CONTROL),
                    pressed(VK_MENU),
                    pressed(VK_RMENU),
                    pressed(VK_LWIN) || pressed(VK_RWIN),
                )
            {
                let hwnd = unsafe { GetForegroundWindow() }.0 as isize;
                app().send(Event::Key { at: Instant::now(), repeat: was_down, hwnd });
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// 훅 전용 스레드 본문. 콜백이 늦으면 Windows가 훅을 제거하므로 다른 일은 하지 않는다.
pub fn run() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let install = || {
            let module = GetModuleHandleW(None)?;
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(module.into()), 0)
        };
        let mut hook = None;
        let mut reinstall = || match install() {
            Ok(new) => {
                if let Some(old) = hook.replace(new) {
                    let _ = UnhookWindowsHookEx(old);
                }
                app().set_status(|s| s.hook_error = None);
            }
            Err(e) => {
                // 창 없이 시작하므로, 처음 실패했을 때는 창을 열어 알린다.
                if app().status().hook_error.is_none() {
                    tray::show_main();
                }
                app().set_status(|s| s.hook_error = Some(format!("키보드 감지 실패: {}", e.message())));
            }
        };
        reinstall();
        // Windows는 훅을 제거해도 알려주지 않으므로 주기적으로 다시 건다.
        SetTimer(None, 0, REINSTALL_MS, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER {
                reinstall();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_keys() {
        for vk in [b'A', b'Z', b'0', b'9', 0x20, 0x60, 0x6B, 0xBA, 0xC0, 0xDE] {
            assert!(is_text_key(vk.into()), "{vk:#x}");
        }
        // Backspace Tab Enter Shift Ctrl Alt CapsLock 한/영 Esc ←  Del Win F1 F12
        for vk in [0x08, 0x09, 0x0D, 0x10, 0x11, 0x12, 0x14, 0x15, 0x1B, 0x25, 0x2E, 0x5B, 0x70, 0x7B] {
            assert!(!is_text_key(vk), "{vk:#x}");
        }
    }

    #[test]
    fn shortcuts() {
        assert!(!is_shortcut(false, false, false, false));
        assert!(is_shortcut(true, false, false, false));
        assert!(is_shortcut(false, true, false, false));
        assert!(is_shortcut(true, true, false, false));
        assert!(is_shortcut(false, false, false, true));
        assert!(!is_shortcut(true, true, true, false)); // AltGr
    }
}
