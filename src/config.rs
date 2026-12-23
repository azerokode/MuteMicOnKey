//! 사용자 설정과 저장/불러오기 (%APPDATA%\MuteMicOnKey\config.toml)

use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub name: String,
    /// 표시와 아이콘용. 비교는 파일명으로만 하며, 위치가 바뀌면 실행될 때 갱신된다.
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MicChoice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    Immediate,
    Burst,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trigger {
    pub mode: TriggerMode,
    /// `burst_ms`밀리초 안에 `burst_count`타 이상이면 음소거
    pub burst_ms: u32,
    pub burst_count: u32,
}

impl Default for Trigger {
    fn default() -> Self {
        Self { mode: TriggerMode::Immediate, burst_ms: 1000, burst_count: 2 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Pixel,
    Percent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overlay {
    pub enabled: bool,
    /// Windows 디스플레이 번호(\\.\DISPLAYn). 0은 주 모니터.
    pub monitor: u32,
    pub anchor: Anchor,
    pub x: f32,
    pub y: f32,
    pub unit: Unit,
}

impl Default for Overlay {
    fn default() -> Self {
        Self { enabled: true, monitor: 0, anchor: Anchor::TopRight, x: 10.0, y: 10.0, unit: Unit::Pixel }
    }
}

/// 다른 PC와의 음소거 동기화
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sync {
    pub enabled: bool,
    /// 두 PC가 공유하는 연결 코드
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 마지막 입력 후 이 시간(밀리초) 동안 입력이 없으면 음소거 해제
    pub release_ms: u32,
    /// 음소거할 마이크. None이면 사용 중인 마이크를 자동으로 찾는다.
    pub mic: Option<MicChoice>,
    /// 이 PC에는 마이크가 없다. 연결된 PC와 음소거 신호만 주고받고 표시한다.
    pub no_mic: bool,
    pub trigger: Trigger,
    pub overlay: Overlay,
    pub sync: Sync,
    pub targets: Vec<Target>,
}

impl Default for Config {
    fn default() -> Self {
        Self { release_ms: 1000, mic: None, no_mic: false, trigger: Trigger::default(), overlay: Overlay::default(), sync: Sync::default(), targets: Vec::new() }
    }
}

impl Config {
    /// 파일을 직접 고쳤을 때도 허용 범위를 벗어나지 않게 한다.
    fn sanitized(mut self) -> Self {
        self.release_ms = self.release_ms.clamp(100, 3_600_000);
        self.trigger.burst_ms = self.trigger.burst_ms.clamp(100, 60_000);
        self.trigger.burst_count = self.trigger.burst_count.clamp(2, 100);
        for v in [&mut self.overlay.x, &mut self.overlay.y] {
            if !v.is_finite() {
                *v = 10.0;
            }
        }
        self
    }

    /// 설정과 함께, 문제가 있었다면 사용자에게 보여줄 메시지를 돌려준다.
    pub fn load() -> (Self, Option<String>) {
        let path = config_path();
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => return (Self::default(), Some(format!("설정을 읽지 못해 기본값을 사용합니다: {e}"))),
        };
        match toml::from_str::<Self>(&text) {
            Ok(c) => (c.sanitized(), None),
            Err(_) => {
                let backup = path.with_extension("toml.bak");
                let _ = fs::copy(&path, &backup);
                let msg = format!("설정 파일이 손상되어 기본값을 사용합니다. 백업: {}", backup.display());
                (Self::default(), Some(msg))
            }
        }
    }

    /// App::save_config를 통해 부른다.
    pub fn save(&self) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        write_atomic(&config_path(), &text)
    }
}

fn app_data() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

pub fn data_dir() -> PathBuf {
    app_data().join("MuteMicOnKey")
}

/// 프로그램 이름이 MuteOnKey였을 때의 설정 폴더를 새 이름으로 옮긴다.
pub fn migrate_old_dir() -> io::Result<()> {
    migrate_dir(&app_data().join("MuteOnKey"), &data_dir())
}

fn migrate_dir(old: &std::path::Path, new: &std::path::Path) -> io::Result<()> {
    if old.is_dir() && !new.exists() { fs::rename(old, new) } else { Ok(()) }
}

/// 저장된 설정이 있는가. 없으면 처음 실행한 것이다.
pub fn exists() -> bool {
    config_path().exists()
}

fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

pub fn write_atomic(path: &std::path::Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let c: Config = toml::from_str("").unwrap();
        assert_eq!(c.trigger.mode, TriggerMode::Immediate);
        assert_eq!((c.trigger.burst_count, c.trigger.burst_ms), (2, 1000));
        assert_eq!(c.release_ms, 1000);
        assert!(c.overlay.enabled);
        assert!(!c.sync.enabled);
        assert_eq!((c.overlay.anchor, c.overlay.unit), (Anchor::TopRight, Unit::Pixel));
        assert_eq!((c.overlay.x, c.overlay.y), (10.0, 10.0));
    }

    #[test]
    fn roundtrip() {
        let mut c = Config::default();
        c.targets.push(Target {
            name: "메신저".into(),
            path: r"C:\Program Files\앱\a.exe".into(),
        });
        c.overlay.unit = Unit::Percent;
        c.mic = Some(MicChoice { id: "{0.0.1}".into(), name: "마이크".into() });
        assert_eq!(toml::from_str::<Config>(&toml::to_string_pretty(&c).unwrap()).unwrap(), c);
    }

    #[test]
    fn old_settings_move_once_and_never_overwrite() {
        let root = std::env::temp_dir().join(format!("mutemiconkey-migrate-{}", std::process::id()));
        let (old, new) = (root.join("old"), root.join("new"));
        migrate_dir(&old, &new).unwrap();
        assert!(!new.exists());
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("config.toml"), "a").unwrap();
        migrate_dir(&old, &new).unwrap();
        assert!(!old.exists());
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("config.toml"), "b").unwrap();
        migrate_dir(&old, &new).unwrap();
        assert_eq!(fs::read_to_string(new.join("config.toml")).unwrap(), "a");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let c: Config =
            toml::from_str("release_ms = 0\n[trigger]\nburst_count = 1\nburst_ms = 0").unwrap();
        let c = c.sanitized();
        assert_eq!((c.release_ms, c.trigger.burst_count, c.trigger.burst_ms), (100, 2, 100));
    }
}
