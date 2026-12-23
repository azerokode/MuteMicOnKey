//! 스레드 간 공유 상태와, 키 이벤트를 받아 마이크를 제어하는 작업 스레드

use crate::{config::Config, engine::Engine, mic::Mic, overlay, programs, sync};
use std::{
    sync::{
        Mutex, OnceLock, RwLock,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

pub enum Event {
    Key { at: Instant, repeat: bool, hwnd: isize },
    /// 연결된 PC에서 입력 중이므로 이때까지 음소거
    Remote { until: Instant },
    ConfigChanged,
    /// 마이크를 원래대로 돌리고 응답한 뒤 종료
    Shutdown(Sender<()>),
}

#[derive(Clone, Default, PartialEq)]
pub struct Status {
    pub muted: bool,
    /// 입력은 감지했지만 사용 중인 마이크가 없어 음소거하지 않음
    pub mic_idle: bool,
    pub mic_error: Option<String>,
    pub hook_error: Option<String>,
    /// 연결된 PC 이름들
    pub sync_peers: Vec<String>,
    pub sync_error: Option<String>,
}

pub struct App {
    pub config: RwLock<Config>,
    /// 설정 창이 열려 있을 때만 있다.
    ui: Mutex<Option<eframe::egui::Context>>,
    status: Mutex<Status>,
    tx: Sender<Event>,
}

static APP: OnceLock<App> = OnceLock::new();

pub fn app() -> &'static App {
    APP.get().expect("app::init 이전에 호출됨")
}

pub fn init(config: Config) -> Receiver<Event> {
    let (tx, rx) = mpsc::channel();
    let app = App { config: RwLock::new(config), ui: Mutex::default(), status: Mutex::default(), tx };
    assert!(APP.set(app).is_ok());
    rx
}

impl App {
    pub fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn set_status(&self, change: impl FnOnce(&mut Status)) {
        let changed = {
            let mut s = self.status.lock().unwrap();
            let before = s.clone();
            change(&mut s);
            *s != before
        };
        if changed {
            overlay::refresh();
            self.repaint();
        }
    }

    pub fn set_ui(&self, ctx: Option<eframe::egui::Context>) {
        *self.ui.lock().unwrap() = ctx;
    }

    /// 설정 창이 열려 있으면 다시 그린다.
    pub fn repaint(&self) {
        let ctx = self.ui.lock().unwrap().clone();
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    }

    /// 현재 설정을 저장한다. 설정 창과 작업 스레드가 동시에 불러도 최신 내용이 남는다.
    pub fn save_config(&self) -> std::io::Result<()> {
        static SAVING: Mutex<()> = Mutex::new(());
        let _guard = SAVING.lock().unwrap();
        let config = self.config.read().unwrap().clone();
        config.save()
    }

    /// 음소거를 해제하고 작업 스레드를 끝낸다.
    pub fn shutdown(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Event::Shutdown(tx));
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
}

/// 입력이 계속되는 동안 음소거가 유지되는지 다시 확인하는 간격
const REASSERT: Duration = Duration::from_millis(500);
/// 대상 프로그램이 앞에 있을 때 사용 중인 마이크를 미리 파악해 두는 간격
const TICK: Duration = Duration::from_secs(1);

/// 창이 대상 프로그램의 것인지 확인한다. 업데이트로 실행 파일 위치가 바뀌었으면 경로를 갱신한다.
fn is_target(hwnd: isize) -> bool {
    if app().config.read().unwrap().targets.is_empty() {
        return false;
    }
    let Some(exe) = programs::exe_of_window(hwnd) else { return false };
    let known = {
        let cfg = app().config.read().unwrap();
        let Some(t) = cfg.targets.iter().find(|t| programs::matches(t, &exe)) else { return false };
        t.path.clone()
    };
    if !programs::same_path(&known, &exe) && !known.is_file() {
        if let Some(t) = app().config.write().unwrap().targets.iter_mut().find(|t| t.path == known) {
            t.path = exe;
        }
        // 음소거가 늦어지지 않게 따로 저장한다. 실패해도 다음 실행 때 다시 갱신된다.
        std::thread::spawn(|| app().save_config());
        app().repaint();
    }
    true
}

pub fn run_worker(rx: Receiver<Event>) {
    let mut mic = match Mic::new() {
        Ok(m) => m,
        Err(e) => {
            app().set_status(|s| s.mic_error = Some(format!("오디오 초기화 실패: {}", e.message())));
            return;
        }
    };
    // 지난 실행이 음소거한 채 비정상 종료됐다면 복구한다.
    mic.unmute();

    let mut engine = Engine::default();
    let mut confirmed: Option<Instant> = None;

    loop {
        let release_ms = app().config.read().unwrap().release_ms;
        let deadline = engine.deadline(release_ms);
        let wait = deadline.map_or(TICK, |d| d.saturating_duration_since(Instant::now()));
        match rx.recv_timeout(wait) {
            Ok(Event::Key { at, repeat, hwnd }) => {
                if is_target(hwnd) && engine.key(at, repeat, &app().config.read().unwrap().trigger) {
                    // 마이크를 끄는 동안 기다리지 않도록 상대 PC에 먼저 알린다.
                    sync::typing(Duration::from_millis(release_ms.into()));
                    mute(&mut mic, &mut confirmed);
                }
            }
            Ok(Event::Remote { until }) => {
                engine.remote(until);
                mute(&mut mic, &mut confirmed);
            }
            Ok(Event::ConfigChanged) => {}
            Ok(Event::Shutdown(reply)) => {
                mic.unmute();
                app().set_status(|s| s.muted = false);
                let _ = reply.send(());
                return;
            }
            Err(RecvTimeoutError::Timeout) if deadline.is_some() => {
                engine.release();
                confirmed = None;
                mic.unmute();
                app().set_status(|s| {
                    s.muted = false;
                    s.mic_idle = false;
                });
            }
            Err(RecvTimeoutError::Timeout) => {
                if mic.has_pending() {
                    mic.unmute();
                }
                if is_target(programs::foreground()) || sync::connected() {
                    let _ = mic.refresh();
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// 음소거하고 상태를 알린다. 방금 확인했다면 건너뛴다.
fn mute(mic: &mut Mic, confirmed: &mut Option<Instant>) {
    if confirmed.is_some_and(|t| t.elapsed() <= REASSERT) {
        return;
    }
    let (choice, no_mic) = {
        let cfg = app().config.read().unwrap();
        (cfg.mic.clone(), cfg.no_mic)
    };
    // 마이크가 없는 PC는 연결된 PC의 음소거를 대신 표시한다. 연결이 없으면 꺼진 마이크도 없다.
    let result = if no_mic { Ok(sync::connected()) } else { mic.mute(choice.as_ref()) };
    *confirmed = result.is_ok().then(Instant::now);
    app().set_status(|s| {
        s.muted = matches!(result, Ok(true));
        s.mic_idle = matches!(result, Ok(false));
        s.mic_error = result.err().map(|e| format!("마이크 음소거 실패: {}", e.message()));
    });
}
