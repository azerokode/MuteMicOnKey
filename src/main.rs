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
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
    },
    core::w,
};

fn main() -> eframe::Result {
    // 핸들은 프로세스가 끝날 때까지 열어 둔다.
    let _instance = unsafe { CreateMutexW(None, false, w!("Local\\MuteMicOnKey.SingleInstance")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        tray::activate_existing();
        return Ok(());
    }
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let migrated = config::migrate_old_dir();
    let (config, mut warning) = config::Config::load();
    if let Err(e) = migrated {
        warning = Some(format!("이전 설정을 옮기지 못했습니다: {e}"));
    }
    let rx = app::init(config);
    thread::spawn(move || app::run_worker(rx));
    thread::spawn(tray::run);
    thread::spawn(hook::run);
    thread::spawn(sync::run);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([600.0, 800.0])
            .with_min_inner_size([480.0, 400.0])
            .with_icon(icon::window()),
        ..Default::default()
    };
    let result = eframe::run_native("MuteMicOnKey", options, Box::new(|cc| Ok(Box::new(ui::Ui::new(cc, warning)))));
    app::app().shutdown();
    result
}
