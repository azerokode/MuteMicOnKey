//! Core Audio 마이크 음소거.
//!
//! 사용자가 고른 마이크, 또는 지금 어떤 앱이든 녹음에 쓰고 있는 마이크만 음소거한다.
//! 이 프로그램이 음소거한 장치만 다시 켠다(원래 꺼져 있던 장치는 그대로 둔다).

use crate::config::{MicChoice, data_dir, write_atomic};
use std::{collections::BTreeSet, fs, path::PathBuf};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::ERROR_NOT_FOUND,
        Media::Audio::{Endpoints::IAudioEndpointVolume, *},
        System::Com::*,
    },
    core::{HSTRING, Result},
};

/// 여는 데 시간이 걸리므로 한 번 연 장치는 계속 들고 있는다.
struct Device {
    id: String,
    volume: IAudioEndpointVolume,
    sessions: IAudioSessionManager2,
    in_use: bool,
}

pub struct Mic {
    enumerator: IMMDeviceEnumerator,
    /// 우리가 음소거한 장치 ID. 비정상 종료에 대비해 파일에도 기록한다.
    owned: BTreeSet<String>,
    devices: Vec<Device>,
}

fn state_path() -> PathBuf {
    data_dir().join("muted-devices.txt")
}

fn create_enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn device_id(device: &IMMDevice) -> Result<String> {
    unsafe {
        let raw = device.GetId()?;
        let id = String::from_utf16_lossy(raw.as_wide());
        CoTaskMemFree(Some(raw.0 as *const _));
        Ok(id)
    }
}

/// 연결된 마이크 목록. COM이 초기화된 스레드(UI 스레드 등)에서 호출한다.
pub fn list() -> Vec<MicChoice> {
    let enumerate = || -> Result<Vec<MicChoice>> {
        unsafe {
            let devices = create_enumerator()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            let mut list = Vec::new();
            for i in 0..devices.GetCount()? {
                let device = devices.Item(i)?;
                let name = device
                    .OpenPropertyStore(STGM_READ)
                    .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                list.push(MicChoice { id: device_id(&device)?, name });
            }
            Ok(list)
        }
    };
    enumerate().unwrap_or_default()
}

/// 어떤 앱이든 이 마이크로 녹음 중인지
fn is_capturing(sessions: &IAudioSessionManager2) -> Result<bool> {
    unsafe {
        let list = sessions.GetSessionEnumerator()?;
        for i in 0..list.GetCount()? {
            if list.GetSession(i)?.GetState()? == AudioSessionStateActive {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Mic {
    /// 사용할 스레드에서 호출해야 한다(COM 초기화 포함).
    pub fn new() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let owned = fs::read_to_string(state_path())
            .map(|s| s.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default();
        let mut mic = Self { enumerator: create_enumerator()?, owned, devices: Vec::new() };
        let _ = mic.refresh();
        Ok(mic)
    }

    pub fn has_pending(&self) -> bool {
        !self.owned.is_empty()
    }

    fn save(&self) {
        if self.owned.is_empty() {
            let _ = fs::remove_file(state_path());
        } else {
            let list: Vec<&str> = self.owned.iter().map(String::as_str).collect();
            let _ = write_atomic(&state_path(), &list.join("\n"));
        }
    }

    /// 연결된 마이크와 사용 여부를 다시 읽는다. 일부 장치에 문제가 있으면 마지막 오류를 돌려준다.
    pub fn refresh(&mut self) -> Result<()> {
        let mut failure = Ok(());
        let mut old = std::mem::take(&mut self.devices);
        unsafe {
            let found = self.enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            for i in 0..found.GetCount()? {
                let opened = found.Item(i).and_then(|device| {
                    let id = device_id(&device)?;
                    let mut entry = match old.iter().position(|d| d.id == id) {
                        Some(k) => old.swap_remove(k),
                        None => Device {
                            id,
                            volume: device.Activate(CLSCTX_ALL, None)?,
                            sessions: device.Activate(CLSCTX_ALL, None)?,
                            in_use: false,
                        },
                    };
                    entry.in_use = is_capturing(&entry.sessions)?;
                    Ok(entry)
                });
                match opened {
                    Ok(device) => self.devices.push(device),
                    Err(e) => failure = Err(e),
                }
            }
        }
        failure
    }

    /// 지금까지 파악한 대상 장치를 음소거하고, 대상 장치 수를 돌려준다.
    fn mute_known(&mut self, choice: Option<&MicChoice>) -> Result<usize> {
        // 고른 마이크가 연결돼 있지 않으면 사용 중인 마이크로 대신한다.
        let chosen = choice.map(|c| c.id.as_str()).filter(|id| self.devices.iter().any(|d| d.id == *id));
        let mut failure = None;
        let mut count = 0;
        for d in self.devices.iter().filter(|d| chosen.map_or(d.in_use, |id| d.id == id)) {
            count += 1;
            let result = unsafe {
                d.volume.GetMute().and_then(|muted| {
                    if !muted.as_bool() {
                        d.volume.SetMute(true, std::ptr::null())?;
                        self.owned.insert(d.id.clone());
                    }
                    Ok(())
                })
            };
            failure = result.err().or(failure);
        }
        failure.map_or(Ok(count), Err)
    }

    /// 대상 마이크를 음소거한다. Ok(false)는 음소거할(사용 중인) 마이크가 없다는 뜻이다.
    pub fn mute(&mut self, choice: Option<&MicChoice>) -> Result<bool> {
        let before = self.owned.len();
        // 알고 있는 장치부터 즉시 끄고, 그 사이 바뀐 것이 있는지 다시 확인한다.
        let _ = self.mute_known(choice);
        let refreshed = self.refresh();
        let result = self.mute_known(choice);
        if self.owned.len() != before {
            self.save();
        }
        let count = result?;
        refreshed?;
        Ok(count > 0)
    }

    /// 우리가 음소거한 장치를 다시 켠다. 분리된 장치는 남겨 두고 나중에 다시 시도한다.
    pub fn unmute(&mut self) {
        let before = self.owned.len();
        let enumerator = &self.enumerator;
        self.owned.retain(|id| {
            let result = unsafe {
                enumerator
                    .GetDevice(&HSTRING::from(id.as_str()))
                    .and_then(|d| d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None))
                    .and_then(|v| v.SetMute(false, std::ptr::null()))
            };
            matches!(result, Err(e) if e.code() != ERROR_NOT_FOUND.to_hresult())
        });
        if self.owned.len() != before {
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn muted(m: &Mic) -> Vec<(String, bool)> {
        let state = |d: &Device| (d.id.clone(), unsafe { d.volume.GetMute().unwrap().as_bool() });
        m.devices.iter().map(state).collect()
    }

    /// 실제 마이크를 잠깐 열고(소리는 읽지 않음) 음소거하므로 직접 지정해야 실행된다.
    #[test]
    #[ignore]
    fn mutes_only_the_microphone_in_use() {
        let mut mic = Mic::new().unwrap();
        let before = muted(&mic);
        assert!(mic.devices.iter().all(|d| !d.in_use), "다른 앱이 마이크를 사용 중");
        assert!(!mic.mute(None).unwrap());
        assert_eq!(muted(&mic), before);

        let (id, client) = unsafe {
            let device = mic.enumerator.GetDefaultAudioEndpoint(eCapture, eConsole).unwrap();
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
            let format = client.GetMixFormat().unwrap();
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, format, None).unwrap();
            CoTaskMemFree(Some(format as *const _));
            client.Start().unwrap();
            (device_id(&device).unwrap(), client)
        };
        for _ in 0..5 {
            let t = Instant::now();
            mic.refresh().unwrap();
            let scan = t.elapsed();
            let t = Instant::now();
            assert_eq!(mic.mute_known(None).unwrap(), 1);
            println!("scan={scan:?} mute={:?}", t.elapsed());
            let now = muted(&mic);
            mic.unmute();
            for ((device, was), (_, is)) in before.iter().zip(now) {
                assert_eq!(is, *was || *device == id);
            }
            assert_eq!(muted(&mic), before);
        }
        // 직접 고른 마이크는 사용 중이 아니어도 그것만 끈다.
        unsafe { client.Stop().unwrap() };
        let other = mic.devices.iter().find(|d| d.id != id).map(|d| d.id.clone());
        if let Some(other) = other {
            assert!(mic.mute(Some(&MicChoice { id: other.clone(), name: String::new() })).unwrap());
            let now = muted(&mic);
            mic.unmute();
            for ((device, was), (_, is)) in before.iter().zip(now) {
                assert_eq!(is, *was || *device == other);
            }
        }
        assert_eq!(muted(&mic), before);
        assert!(list().iter().all(|m| !m.name.is_empty()));
    }
}
