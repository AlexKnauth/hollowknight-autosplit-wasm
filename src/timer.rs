#[cfg(feature = "split-index")]
use alloc::format;

use asr::timer::TimerState;

use crate::unstable::maybe_timer_current_split_index;

pub fn is_timer_state_between_runs(s: TimerState) -> bool {
    s == TimerState::NotRunning || s == TimerState::Ended
}

#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum SplitterAction {
    #[default]
    Pass,
    Split,
    Skip,
    #[allow(dead_code)]
    Reset,
    ManualSplit,
}

impl SplitterAction {
    pub fn or_else<F: FnOnce() -> SplitterAction>(self, f: F) -> SplitterAction {
        match self {
            SplitterAction::Pass => f(),
            a => a,
        }
    }
}

pub fn should_split(b: bool) -> SplitterAction {
    if b {
        SplitterAction::Split
    } else {
        SplitterAction::Pass
    }
}

pub fn should_skip(b: bool) -> SplitterAction {
    if b {
        SplitterAction::Skip
    } else {
        SplitterAction::Pass
    }
}

/// Interprets Some(true) as Split, Some(false) as Skip, and None as Pass
pub fn should_split_skip(mb: Option<bool>) -> SplitterAction {
    match mb {
        Some(true) => SplitterAction::Split,
        Some(false) => SplitterAction::Skip,
        None => SplitterAction::Pass,
    }
}

pub trait Resettable {
    fn ended(&mut self);
    fn reset(&mut self);
}

/// Keep track of autosplit index here because asr::timer won't.
pub struct Timer {
    /// The timer state.
    state: TimerState,
    /// The last observed asr::timer::state.
    /// Just in case asr::timer::state is a tad out-of-date.
    last_state: TimerState,
    /// Index into the list of autosplits including start and end.
    /// Not a segment index, since start is not a segment.
    /// 0: either NotRunning, or Ended with auto-reset safe
    /// [1,n): Running
    /// n: Ended without knowing auto-reset safe
    i: usize,
    /// The last observed timer_current_split_index.
    /// Just in case timer_current_split_index is a tad out-of-date.
    /// -2: Unknown
    /// -1: NotRunning
    /// [0,n-1): Running
    /// n-1: Ended
    last_split_index: i32,
    /// Number of autosplits including both start and end.
    /// One more than the number of segments.
    n: usize,
    /// The set of timer states where it is safe to use auto-reset.
    auto_reset: &'static [TimerState],
    /// Whether GameTime has been initialized
    initialized_game_time: bool,
}

impl Resettable for Timer {
    fn ended(&mut self) {}
    fn reset(&mut self) {
        asr::timer::reset();
        self.state = TimerState::NotRunning;
        self.i = 0;
    }
}

impl Timer {
    pub fn new(n: usize, auto_reset: &'static [TimerState]) -> Timer {
        let asr_state = asr::timer::state();
        let asr_index = maybe_timer_current_split_index();
        Timer {
            state: asr_state,
            last_state: asr_state,
            i: 0,
            last_split_index: asr_index.unwrap_or(-2),
            n,
            auto_reset,
            initialized_game_time: false,
        }
    }

    pub fn renew(&mut self, n: usize, auto_reset: &'static [TimerState]) {
        self.n = n;
        self.auto_reset = auto_reset;
    }

    pub fn i(&self) -> usize {
        self.i
    }

    pub fn n(&self) -> usize {
        self.n
    }

    pub fn is_auto_reset_safe(&self) -> bool {
        self.auto_reset.contains(&self.state)
    }

    pub fn is_timer_state_between_runs(&self) -> bool {
        is_timer_state_between_runs(self.state)
    }

    pub fn update<R: Resettable>(&mut self, r: &mut R) {
        self.update_state(r);
        #[cfg(feature = "split-index")]
        self.update_index();
    }

    fn update_state<R: Resettable>(&mut self, r: &mut R) {
        let asr_state = asr::timer::state();
        if asr_state == self.state || asr_state == self.last_state {
            self.last_state = asr_state;
            return;
        }
        match asr_state {
            // detect manual resets
            TimerState::NotRunning => {
                self.i = 0;
                r.reset();
                asr::print_message("Detected a manual reset.");
                self.initialized_game_time = false;
            }
            // detect manual starts
            TimerState::Running => {
                if is_timer_state_between_runs(self.state) {
                    self.i = 1;
                    r.reset();
                    asr::print_message("Detected a manual start.");
                }
                // InitializeGameTime
                if !self.initialized_game_time {
                    asr::timer::pause_game_time();
                    asr::timer::resume_game_time();
                    self.initialized_game_time = true;
                }
            }
            // detect manual end-splits
            TimerState::Ended => {
                if self.is_auto_reset_safe() {
                    // do NOT actually reset
                    // 0: either NotRunning, or Ended with auto-reset safe
                    self.i = 0;
                } else {
                    self.i = self.n;
                }
                asr::print_message("Detected a manual end-split.");
                self.initialized_game_time = false;
            }
            _ => (),
        }
        self.state = asr_state;
        self.last_state = asr_state;
    }

    #[cfg(feature = "split-index")]
    fn update_index(&mut self) -> Option<()> {
        let asr_index = maybe_timer_current_split_index()?;
        if asr_index == self.last_split_index {
            return Some(());
        }
        let delta = asr_index + 1 - self.i as i32;
        if delta == 0 || delta >= self.n as i32 {
            return Some(());
        }
        match delta {
            -1 => asr::print_message("Detected a manual undo."),
            1 => asr::print_message("Detected a manual split or skip."),
            d if d.is_negative() => asr::print_message(&format!("Detected a {} manual undos.", -d)),
            d if d.is_positive() => {
                asr::print_message(&format!("Detected a {} manual splits or skips.", d))
            }
            _ => (),
        }
        let new_i = (self.i as i32 + delta) as usize;
        if new_i >= self.n && self.is_auto_reset_safe() {
            self.i = 0;
        } else {
            self.i = new_i;
        }
        Some(())
    }

    pub fn action<R: Resettable>(&mut self, a: SplitterAction, r: &mut R) {
        match a {
            SplitterAction::Pass => (),
            SplitterAction::Reset => {
                self.reset();
                r.reset();
                self.initialized_game_time = false;
            }
            SplitterAction::Skip => {
                asr::timer::skip_split();
                self.i += 1;
            }
            SplitterAction::Split => {
                if self.i == 0 {
                    if self.state != TimerState::NotRunning {
                        asr::timer::reset();
                        if asr::timer::state() != TimerState::NotRunning {
                            asr::print_message("warning: reset is a little bit more asynchronous, that could delay it to reset right after the start");
                        }
                    }
                    r.reset();
                    asr::timer::start();
                    self.state = TimerState::Running;
                    // InitializeGameTime
                    if asr::timer::state() == TimerState::Running {
                        asr::timer::pause_game_time();
                        asr::timer::resume_game_time();
                        self.initialized_game_time = true;
                    }
                } else {
                    asr::timer::split();
                }
                self.i += 1;
            }
            SplitterAction::ManualSplit => {
                if self.last_split_index == -2 && 0 < self.i && self.i + 1 < self.n {
                    self.i += 1;
                }
            }
        }
        if self.n <= self.i {
            self.state = TimerState::Ended;
            r.ended();
            if self.is_auto_reset_safe() {
                // do NOT actually reset
                // 0: either NotRunning, or Ended with auto-reset safe
                self.i = 0;
            }
            self.initialized_game_time = false;
        }
    }
}
