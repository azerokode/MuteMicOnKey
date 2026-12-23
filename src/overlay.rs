//! 음소거 표시 오버레이: 클릭이 통과하고 포커스를 뺏지 않는 항상 위 창

use crate::{
    app::app,
    config::{Anchor, Overlay, Unit},
};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{BOOL, Result, w},
};

const WM_REFRESH: u32 = WM_APP + 1;
const WM_PREVIEW: u32 = WM_APP + 2;
const PREVIEW_TIMER: usize = 1;
const PREVIEW_MS: u32 = 3000;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static PREVIEWING: AtomicBool = AtomicBool::new(false);

pub struct Monitor {
    pub number: u32,
    pub primary: bool,
    pub width: i32,
    pub height: i32,
    work: RECT,
    dpi: u32,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        unsafe {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool() {
                let name = String::from_utf16_lossy(&info.szDevice);
                let digits: String = name.chars().filter(char::is_ascii_digit).collect();
                let (mut dpi, mut dpi_y) = (96, 96);
                let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
                let r = info.monitorInfo.rcMonitor;
                (*(lp.0 as *mut Vec<Monitor>)).push(Monitor {
                    number: digits.parse().unwrap_or(0),
                    primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                    work: info.monitorInfo.rcWork,
                    dpi,
                });
            }
        }
        true.into()
    }
    let mut list: Vec<Monitor> = Vec::new();
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut list as isize)) };
    list.sort_by_key(|m| m.number);
    list
}

/// 지정한 번호의 모니터. 없으면 주 모니터.
fn pick(list: &[Monitor], number: u32) -> Option<&Monitor> {
    list.iter().find(|m| number != 0 && m.number == number).or_else(|| list.iter().find(|m| m.primary)).or(list.first())
}

/// 기준 위치에서의 오버레이 좌상단 좌표. 가장자리에 붙는 축은 안쪽 방향이 +,
/// 가운데 정렬되는 축은 오른쪽/아래쪽이 +이다. 화면 밖으로는 나가지 않는다.
fn place(work: RECT, (w, h): (i32, i32), cfg: &Overlay) -> (i32, i32) {
    use Anchor::*;
    let axis = |start: i32, end: i32, size: i32, value: f32, side: i32| {
        let offset = match cfg.unit {
            Unit::Pixel => value,
            Unit::Percent => (end - start) as f32 * value / 100.0,
        }
        .round() as i32;
        let pos = match side {
            -1 => start.saturating_add(offset),
            0 => (start + (end - start - size) / 2).saturating_add(offset),
            _ => (end - size).saturating_sub(offset),
        };
        pos.min(end - size).max(start)
    };
    let side_x = match cfg.anchor {
        TopLeft | Left | BottomLeft => -1,
        Top | Bottom => 0,
        TopRight | Right | BottomRight => 1,
    };
    let side_y = match cfg.anchor {
        TopLeft | Top | TopRight => -1,
        Left | Right => 0,
        BottomLeft | Bottom | BottomRight => 1,
    };
    (axis(work.left, work.right, w, cfg.x, side_x), axis(work.top, work.bottom, h, cfg.y, side_y))
}

fn post(msg: u32) {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0)) };
    }
}

/// 음소거 상태나 설정이 바뀌었을 때 표시 여부와 위치를 갱신
pub fn refresh() {
    post(WM_REFRESH);
}

/// 위치 확인용으로 몇 초간 표시
pub fn preview() {
    post(WM_PREVIEW);
}

/// 메시지 루프를 돌리는 스레드에서 호출해야 한다.
pub fn create() -> Result<()> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("MuteMicOnKeyOverlay");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("MuteMicOnKey Overlay"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance),
            None,
        )?;
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 230, LWA_ALPHA)?;
        WINDOW.store(hwnd.0 as isize, Ordering::Release);
        update(hwnd);
        Ok(())
    }
}

fn update(hwnd: HWND) {
    let cfg = app().config.read().unwrap().overlay.clone();
    let visible = PREVIEWING.load(Ordering::Relaxed) || (cfg.enabled && app().status().muted);
    unsafe {
        if !visible {
            let _ = ShowWindow(hwnd, SW_HIDE);
            return;
        }
        let list = monitors();
        let Some(m) = pick(&list, cfg.monitor) else { return };
        let scale = |v: i32| v * m.dpi as i32 / 96;
        let (w, h) = (scale(140), scale(36));
        let (x, y) = place(m.work, (w, h), &cfg);
        // 영역의 소유권은 창으로 넘어간다.
        SetWindowRgn(hwnd, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, h, h)), true);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let h = rc.bottom;

        let background = CreateSolidBrush(COLORREF(0x00_28_24_24));
        FillRect(dc, &rc, background);
        let _ = DeleteObject(background.into());

        let red = CreateSolidBrush(COLORREF(0x00_40_40_F0)); // 0x00BBGGRR
        let old_brush = SelectObject(dc, red.into());
        let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let _ = Ellipse(dc, h * 4 / 10, h * 35 / 100, h * 7 / 10, h * 65 / 100);
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(red.into());

        let font = CreateFontW(
            -h * 42 / 100,
            0,
            0,
            0,
            FW_BOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Malgun Gothic"),
        );
        let old_font = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00_FF_FF_FF));
        let mut text: Vec<u16> = "마이크 꺼짐".encode_utf16().collect();
        let mut area = RECT { left: h * 85 / 100, right: rc.right - h * 3 / 10, ..rc };
        DrawTextW(dc, &mut text, &mut area, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_REFRESH | WM_DISPLAYCHANGE => update(hwnd),
            WM_PREVIEW => {
                PREVIEWING.store(true, Ordering::Relaxed);
                SetTimer(Some(hwnd), PREVIEW_TIMER, PREVIEW_MS, None);
                update(hwnd);
            }
            WM_TIMER => {
                let _ = KillTimer(Some(hwnd), PREVIEW_TIMER);
                PREVIEWING.store(false, Ordering::Relaxed);
                update(hwnd);
            }
            WM_PAINT => paint(hwnd),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: RECT = RECT { left: 1920, top: 0, right: 3920, bottom: 1000 };

    fn at(anchor: Anchor, x: f32, y: f32, unit: Unit) -> (i32, i32) {
        place(WORK, (200, 50), &Overlay { anchor, x, y, unit, ..Default::default() })
    }

    #[test]
    fn placement() {
        use Anchor::*;
        assert_eq!(at(TopRight, 10.0, 10.0, Unit::Pixel), (3710, 10));
        assert_eq!(at(TopLeft, 10.0, 10.0, Unit::Pixel), (1930, 10));
        assert_eq!(at(BottomRight, 10.0, 20.0, Unit::Pixel), (3710, 930));
        assert_eq!(at(Bottom, 0.0, 10.0, Unit::Percent), (2820, 850));
        assert_eq!(at(Left, 1.0, -5.0, Unit::Percent), (1940, 425));
        assert_eq!(at(TopRight, 99999.0, -50.0, Unit::Pixel), (1920, 0)); // 화면 안으로 제한
    }

    #[test]
    fn missing_monitor_falls_back_to_primary() {
        let m = |number, primary| Monitor { number, primary, width: 0, height: 0, work: WORK, dpi: 96 };
        let list = [m(1, false), m(2, true)];
        assert_eq!(pick(&list, 1).unwrap().number, 1);
        assert_eq!(pick(&list, 9).unwrap().number, 2);
        assert_eq!(pick(&list, 0).unwrap().number, 2);
    }
}
