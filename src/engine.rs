//! 음소거/해제 시점을 판정하는 순수 로직

use crate::config::{Trigger, TriggerMode};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Engine {
    taps: VecDeque<Instant>,
    last_key: Option<Instant>,
    /// 연결된 PC의 입력 때문에 음소거를 유지할 시각
    remote_until: Option<Instant>,
    muted: bool,
}

impl Engine {
    /// 대상 프로그램에 문자 키가 입력됐을 때 호출. 음소거 상태여야 하면 true.
    /// `repeat`(누르고 있을 때의 자동 반복)은 타수로 세지 않는다.
    pub fn key(&mut self, at: Instant, repeat: bool, trigger: &Trigger) -> bool {
        self.last_key = Some(at);
        if self.muted {
            return true;
        }
        self.muted = match trigger.mode {
            TriggerMode::Immediate => true,
            TriggerMode::Burst => {
                if !repeat {
                    self.taps.push_back(at);
                }
                let window = Duration::from_millis(trigger.burst_ms.into());
                while self.taps.front().is_some_and(|t| at.saturating_duration_since(*t) > window) {
                    self.taps.pop_front();
                }
                self.taps.len() >= trigger.burst_count as usize
            }
        };
        self.muted
    }

    /// 음소거 중일 때, 추가 입력이 없으면 해제할 시각
    pub fn deadline(&self, release_ms: u32) -> Option<Instant> {
        let local = self.last_key.filter(|_| self.muted).map(|t| t + Duration::from_millis(release_ms.into()));
        local.max(self.remote_until)
    }

    /// 연결된 PC의 입력으로 음소거를 유지할 시각을 늘린다. 줄어들지는 않는다.
    pub fn remote(&mut self, until: Instant) {
        self.remote_until = self.remote_until.max(Some(until));
    }

    pub fn release(&mut self) {
        self.muted = false;
        self.remote_until = None;
        self.taps.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn burst(count: u32, ms: u32) -> Trigger {
        Trigger { mode: TriggerMode::Burst, burst_ms: ms, burst_count: count }
    }
    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn immediate_mutes_on_first_key_and_deadline_extends() {
        let (mut e, t) = (Engine::default(), Instant::now());
        assert_eq!(e.deadline(3000), None);
        assert!(e.key(t, false, &Trigger::default()));
        assert_eq!(e.deadline(3000), Some(t + ms(3000)));
        assert!(e.key(t + ms(2000), true, &Trigger::default()));
        assert_eq!(e.deadline(3000), Some(t + ms(5000)));
        e.release();
        assert_eq!(e.deadline(3000), None);
    }

    #[test]
    fn burst_needs_enough_taps_inside_window() {
        let (mut e, t, b) = (Engine::default(), Instant::now(), burst(3, 1000));
        assert!(!e.key(t, false, &b));
        assert!(!e.key(t + ms(600), false, &b));
        assert!(!e.key(t + ms(1100), false, &b)); // 첫 타는 창 밖
        assert!(e.key(t + ms(1500), false, &b));
    }

    #[test]
    fn burst_ignores_auto_repeat_and_restarts_after_release() {
        let (mut e, t, b) = (Engine::default(), Instant::now(), burst(2, 1000));
        assert!(!e.key(t, false, &b));
        assert!(!e.key(t + ms(500), true, &b));
        assert!(e.key(t + ms(900), false, &b));
        e.release();
        assert!(!e.key(t + ms(950), false, &b));
    }

    #[test]
    fn remote_typing_extends_but_never_shortens() {
        let (mut e, t) = (Engine::default(), Instant::now());
        e.remote(t + ms(500));
        assert_eq!(e.deadline(1000), Some(t + ms(500)));
        e.key(t, false, &Trigger::default());
        assert_eq!(e.deadline(1000), Some(t + ms(1000)));
        e.remote(t + ms(1500));
        e.remote(t + ms(1200));
        assert_eq!(e.deadline(1000), Some(t + ms(1500)));
        e.release();
        assert_eq!(e.deadline(1000), None);
    }
}
