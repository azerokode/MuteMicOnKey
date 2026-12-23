#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("MuteMicOnKey는 Windows 전용입니다.");

mod app;
mod config;
mod engine;
mod hook;
mod icon;
mod mic;
mod overlay;
mod programs;
mod sync;
mod tray;
mod ui;

use eframe::egui;
use std::thread;
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
        },
    },
    core::{HSTRING, w},
};

fn main() {
    // 핸들은 프로세스가 끝날 때까지 열어 둔다.
    let _instance = unsafe { CreateMutexW(None, false, w!("Local\\MuteMicOnKey.SingleInstance")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        tray::activate_existing();
        return;
    }
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let migrated = config::migrate_old_dir();
    let (config, mut warning) = config::Config::load();
    if let Err(e) = migrated {
        warning = Some(format!("이전 설정을 옮기지 못했습니다: {e}"));
    }
    let rx = app::init(config);
    tray::init_ui_thread();
    // 평소에는 트레이로만 시작하고, 사용자가 볼 것이 있을 때만 설정 창을 연다.
    if warning.is_some() || !config::exists() {
        tray::show_main();
    }
    thread::spawn(move || app::run_worker(rx));
    thread::spawn(tray::run);
    thread::spawn(hook::run);
    thread::spawn(sync::run);

    loop {
        tray::wait_open_request();
        let result = open_settings(warning.take());
        tray::main_closed();
        if let Err(e) = result {
            let text = HSTRING::from(format!("설정 창을 열지 못했습니다: {e}"));
            unsafe { MessageBoxW(None, &text, w!("MuteMicOnKey"), MB_ICONERROR) };
        }
    }
}

/// 설정 창을 열고 닫힐 때까지 기다린다. 닫으면 창과 그래픽 자원이 해제된다.
fn open_settings(warning: Option<String>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([600.0, 800.0])
            .with_min_inner_size([480.0, 400.0])
            .with_icon(icon::window()),
        ..Default::default()
    };
    eframe::run_native("MuteMicOnKey", options, Box::new(|cc| Ok(Box::new(ui::Ui::new(cc, warning)))))
}
