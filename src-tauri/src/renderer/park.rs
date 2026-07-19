//! Pure state machine for two-stage suspend: Pause immediately, fully
//! release ("park") the media engines after PARK_AFTER_TICKS seconds.

pub const PARK_AFTER_TICKS: u32 = 15;

#[derive(Debug, PartialEq, Eq)]
pub enum ParkAction {
    None,
    /// Stage 1: IMFMediaEngine::Pause().
    Pause,
    /// Stage 2: save position, shut the engines down.
    Park,
    /// Resume from stage 1: Play().
    Play,
    /// Resume from stage 2: rebuild engines, seek, play.
    Rebuild,
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Active,
    Paused { ticks: u32 },
    Parked,
}

pub struct ParkTimer {
    phase: Phase,
}

impl ParkTimer {
    pub fn new() -> Self {
        ParkTimer { phase: Phase::Active }
    }

    pub fn on_suspend(&mut self) -> ParkAction {
        match self.phase {
            Phase::Active => {
                self.phase = Phase::Paused { ticks: 0 };
                ParkAction::Pause
            }
            _ => ParkAction::None,
        }
    }

    pub fn on_resume(&mut self) -> ParkAction {
        let action = match self.phase {
            Phase::Paused { .. } => ParkAction::Play,
            Phase::Parked => ParkAction::Rebuild,
            Phase::Active => ParkAction::None,
        };
        self.phase = Phase::Active;
        action
    }

    pub fn on_tick(&mut self) -> ParkAction {
        match &mut self.phase {
            Phase::Paused { ticks } => {
                *ticks += 1;
                if *ticks >= PARK_AFTER_TICKS {
                    self.phase = Phase::Parked;
                    ParkAction::Park
                } else {
                    ParkAction::None
                }
            }
            _ => ParkAction::None,
        }
    }

    /// Parked: nothing to render, nothing to time — caller may block on recv.
    pub fn is_idle(&self) -> bool {
        self.phase == Phase::Parked
    }

    pub fn is_suspended(&self) -> bool {
        !matches!(self.phase, Phase::Active)
    }
}

impl Default for ParkTimer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspend_pauses_immediately() {
        let mut t = ParkTimer::new();
        assert_eq!(t.on_suspend(), ParkAction::Pause);
        assert!(t.is_suspended());
        assert!(!t.is_idle());
    }

    #[test]
    fn parks_after_threshold_ticks() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS - 1 {
            assert_eq!(t.on_tick(), ParkAction::None);
        }
        assert_eq!(t.on_tick(), ParkAction::Park);
        assert!(t.is_idle());
    }

    #[test]
    fn resume_before_threshold_just_plays() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        t.on_tick();
        assert_eq!(t.on_resume(), ParkAction::Play);
        assert!(!t.is_suspended());
        // counter restarts on the next suspend
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS - 1 {
            assert_eq!(t.on_tick(), ParkAction::None);
        }
        assert_eq!(t.on_tick(), ParkAction::Park);
    }

    #[test]
    fn resume_after_park_rebuilds() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS {
            t.on_tick();
        }
        assert_eq!(t.on_resume(), ParkAction::Rebuild);
        assert!(!t.is_suspended());
    }

    #[test]
    fn ticks_while_active_do_nothing() {
        let mut t = ParkTimer::new();
        assert_eq!(t.on_tick(), ParkAction::None);
        assert!(!t.is_suspended());
    }

    #[test]
    fn double_suspend_does_not_restart_counter() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS - 1 {
            t.on_tick();
        }
        assert_eq!(t.on_suspend(), ParkAction::None); // idempotent
        assert_eq!(t.on_tick(), ParkAction::Park);
    }

    #[test]
    fn parked_stays_parked_on_further_input() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS {
            t.on_tick();
        }
        assert_eq!(t.on_suspend(), ParkAction::None);
        assert_eq!(t.on_tick(), ParkAction::None);
        assert!(t.is_idle());
    }
}
