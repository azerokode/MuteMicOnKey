//! 앱 아이콘. 원본은 assets/icon.svg이고, build.rs가 icon.ico를 exe에 넣는다.

use eframe::egui::IconData;
use windows::{
    Win32::{System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*},
    core::{PCWSTR, Result},
};

const RESOURCE_ID: usize = 1;

/// 설정 창 아이콘
pub fn window() -> IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("assets/icon.png 손상")
}

/// 트레이 크기에 맞는 아이콘. 다 쓰면 DestroyIcon으로 해제해야 한다.
pub fn tray() -> Result<HICON> {
    unsafe {
        let handle = LoadImageW(
            Some(GetModuleHandleW(None)?.into()),
            PCWSTR(RESOURCE_ID as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        )?;
        Ok(HICON(handle.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_load() {
        let icon = window();
        assert_eq!((icon.width, icon.height), (256, 256));
        let tray = tray().unwrap();
        unsafe { DestroyIcon(tray).unwrap() };
    }
}
