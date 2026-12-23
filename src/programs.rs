//! 실행 파일 정보: 창의 소유 프로그램, 표시 이름, 아이콘, 실행 중인 프로그램 목록

use crate::config::{Target, data_dir};
use std::{
    ffi::c_void,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Storage::FileSystem::*,
        System::Threading::*,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{BOOL, HSTRING, PWSTR, w},
};

pub const ICON_SIZE: usize = 32;

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn exe_of_pid(pid: u32) -> Option<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        ok.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

pub fn same_name(a: &Path, b: &Path) -> bool {
    match (a.file_name(), b.file_name()) {
        (Some(a), Some(b)) => a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase(),
        _ => false,
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// 업데이트마다 설치 폴더가 바뀌는 앱(Discord 등)이 있어 파일명만 비교한다.
pub fn matches(target: &Target, exe: &Path) -> bool {
    same_name(&target.path, exe)
}

pub fn exe_of_window(hwnd: isize) -> Option<PathBuf> {
    let hwnd = HWND(hwnd as *mut c_void);
    let host = pid_of(hwnd);
    let exe = exe_of_pid(host)?;
    if !same_name(&exe, Path::new("ApplicationFrameHost.exe")) {
        return Some(exe);
    }
    // 스토어 앱은 공용 호스트 창 안에 있으므로 실제 앱의 자식 창을 찾는다.
    unsafe extern "system" fn find(child: HWND, lp: LPARAM) -> BOOL {
        let pids = unsafe { &mut *(lp.0 as *mut (u32, u32)) };
        let pid = pid_of(child);
        if pid != pids.0 {
            pids.1 = pid;
        }
        (pids.1 == 0).into()
    }
    let mut pids = (host, 0u32);
    let _ = unsafe { EnumChildWindows(Some(hwnd), Some(find), LPARAM(&raw mut pids as isize)) };
    if pids.1 != 0 { exe_of_pid(pids.1) } else { Some(exe) }
}

pub fn foreground() -> isize {
    unsafe { GetForegroundWindow() }.0 as isize
}

/// 사용자가 앞으로 가져온 다른 프로그램. 이 프로그램이나 바탕 화면·작업 표시줄·시작 메뉴면 None.
/// 창 정보만 읽으므로 관리자 권한으로 실행된 프로그램도 일반 권한으로 알아낼 수 있다.
pub fn picked_by_user() -> Option<PathBuf> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() || pid_of(hwnd) == std::process::id() {
        return None;
    }
    let exe = exe_of_window(hwnd.0 as isize)?;
    let name = exe.file_name()?.to_string_lossy().to_lowercase();
    let shell = match name.as_str() {
        "explorer.exe" => {
            let mut class = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
            String::from_utf16_lossy(&class[..len]) != "CabinetWClass" // 파일 탐색기 창
        }
        "startmenuexperiencehost.exe" | "searchhost.exe" | "searchapp.exe" | "shellexperiencehost.exe"
        | "shellhost.exe" => true,
        _ => false,
    };
    (!shell).then_some(exe)
}

fn icon_cache(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    Some(data_dir().join("icons").join(format!("{name}.rgba")))
}

/// 아이콘을 읽고 보관한다. 업데이트로 파일 위치가 바뀌었으면 보관해 둔 것을 쓴다.
pub fn load_icon(path: &Path) -> Option<Vec<u8>> {
    let cache = icon_cache(path)?;
    if let Some(px) = path.is_file().then(|| icon_rgba(path)).flatten() {
        let _ = std::fs::create_dir_all(cache.parent()?);
        let _ = std::fs::write(&cache, &px);
        return Some(px);
    }
    std::fs::read(&cache).ok().filter(|px| px.len() == ICON_SIZE * ICON_SIZE * 4)
}

pub fn forget_icon(path: &Path) {
    if let Some(cache) = icon_cache(path) {
        let _ = std::fs::remove_file(cache);
    }
}

pub fn target_from(path: PathBuf) -> Target {
    let name = description(&path)
        .or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default();
    Target { name, path }
}

/// 버전 리소스의 파일 설명 (작업 관리자에 표시되는 이름)
fn description(path: &Path) -> Option<String> {
    unsafe {
        let file = HSTRING::from(path.as_os_str());
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()).ok()?;

        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let block = data.as_ptr().cast();
        if !VerQueryValueW(block, w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() || len < 4 {
            return None;
        }
        let [lang, codepage] = ptr.cast::<[u16; 2]>().read_unaligned();
        let key = HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{codepage:04x}\\FileDescription"));
        if !VerQueryValueW(block, &key, &mut ptr, &mut len).as_bool() || len == 0 {
            return None;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize));
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// 실행 파일 아이콘을 ICON_SIZE x ICON_SIZE RGBA로 추출
fn icon_rgba(path: &Path) -> Option<Vec<u8>> {
    unsafe {
        let mut info = SHFILEINFOW::default();
        let found = SHGetFileInfoW(
            &HSTRING::from(path.as_os_str()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if found == 0 || info.hIcon.is_invalid() {
            return None;
        }
        let render = |flags| render_icon(info.hIcon, flags);
        let result = render(DI_NORMAL).and_then(|mut px| {
            // 알파 채널이 없는 옛 아이콘은 마스크로 투명도를 만든다.
            if px.chunks_exact(4).all(|p| p[3] == 0) {
                let mask = render(DI_MASK)?;
                for (p, m) in px.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                    p[3] = if m[0] == 0 { 255 } else { 0 };
                }
            }
            Some(px)
        });
        let _ = DestroyIcon(info.hIcon);
        result
    }
}

unsafe fn render_icon(icon: HICON, flags: DI_FLAGS) -> Option<Vec<u8>> {
    unsafe {
        let size = ICON_SIZE as i32;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size, // 위에서 아래로
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bitmap.into());
        let drawn = DrawIconEx(dc, 0, 0, icon, size, size, 0, None, flags);
        let _ = GdiFlush();
        let mut px = std::slice::from_raw_parts(bits.cast::<u8>(), ICON_SIZE * ICON_SIZE * 4).to_vec();
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap.into());
        drawn.ok()?;
        px.chunks_exact_mut(4).for_each(|p| p.swap(0, 2)); // BGRA -> RGBA
        Some(px)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching() {
        let t = Target { name: String::new(), path: r"C:\Apps\app-1.0.1\Chat.exe".into() };
        assert!(matches(&t, Path::new(r"C:\Apps\app-1.0.2\chat.EXE")));
        assert!(!matches(&t, Path::new(r"C:\Apps\app-1.0.1\Other.exe")));
    }

    #[test]
    fn reads_name_and_icon() {
        let exe = PathBuf::from(r"C:\Windows\explorer.exe");
        let px = icon_rgba(&exe).unwrap();
        assert!(px.chunks_exact(4).any(|p| p[3] == 255));
        assert!(!target_from(exe).name.is_empty());
        assert!(description(Path::new(r"C:\no\such.exe")).is_none());
    }
}
