use serde::{Deserialize, Serialize};

pub type Point = (i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Button {
    Left,
    Right,
    Middle,
    #[serde(rename = "none")]
    Disabled,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Move,
    Resize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Down(Button),
    Up(Button),
    Move,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Start {
        id: usize,
        kind: Kind,
        origin: Point,
    },
    End(Point),
    /// The pointer stayed in place, so the application should get its click.
    Click(Button),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buttons {
    pub movement: Button,
    pub resize: Button,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Pressed {
        button: Button,
        kind: Kind,
        id: usize,
        origin: Point,
    },
    Dragging(Button),
    /// Canceled while the button is down. The application never saw the press, so it must not see
    /// the release.
    Draining(Button),
}
/// Decides which mouse events belong to a gesture. Every other event passes through.
#[derive(Default)]
pub struct Machine {
    buttons: Option<Buttons>,
    threshold: i32,
    phase: Phase,
}
impl Machine {
    pub fn configure(&mut self, buttons: Option<Buttons>, threshold: i32) {
        if self.buttons != buttons {
            self.cancel()
        }
        self.buttons = buttons;
        self.threshold = threshold
    }
    pub fn cancel(&mut self) {
        if let Phase::Pressed { button, .. } | Phase::Dragging(button) = self.phase {
            self.phase = Phase::Draining(button)
        }
    }
    pub fn idle(&self) -> bool {
        self.phase == Phase::Idle
    }
    pub fn dragging(&self) -> bool {
        matches!(self.phase, Phase::Dragging(_))
    }
    /// Returns whether to withhold the event from applications. `target` finds the managed window
    /// under the pointer while exactly the configured modifiers are held.
    pub fn handle(
        &mut self,
        input: Input,
        at: Point,
        target: impl FnOnce() -> Option<usize>,
    ) -> (bool, Option<Signal>) {
        match (input, self.phase) {
            (
                Input::Move,
                Phase::Pressed {
                    button,
                    kind,
                    id,
                    origin,
                },
            ) if (at.0 - origin.0).abs() > self.threshold
                || (at.1 - origin.1).abs() > self.threshold =>
            {
                self.phase = Phase::Dragging(button);
                (false, Some(Signal::Start { id, kind, origin }))
            }
            (Input::Move, _) => (false, None),
            (Input::Up(b), Phase::Pressed { button, .. }) if b == button => {
                self.phase = Phase::Idle;
                (true, Some(Signal::Click(b)))
            }
            (Input::Up(b), Phase::Dragging(held) | Phase::Draining(held)) if b == held => {
                self.phase = Phase::Idle;
                (true, Some(Signal::End(at)))
            }
            (Input::Up(_), _) => (false, None),
            (Input::Down(b), phase) => {
                let held = match phase {
                    Phase::Idle => None,
                    Phase::Pressed { button, .. }
                    | Phase::Dragging(button)
                    | Phase::Draining(button) => Some(button),
                };
                if held.is_some_and(|h| h != b) {
                    return (false, None);
                }
                // A second press means that the release went to another desktop, such as UAC.
                self.phase = Phase::Idle;
                let lost = held.map(|_| Signal::End(at));
                let kind = match self.buttons {
                    Some(s) if s.movement == b => Kind::Move,
                    Some(s) if s.resize == b => Kind::Resize,
                    _ => return (false, lost),
                };
                let Some(id) = target() else {
                    return (false, lost);
                };
                self.phase = Phase::Pressed {
                    button: b,
                    kind,
                    id,
                    origin: at,
                };
                (true, lost)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Button::*, *};

    fn machine() -> Machine {
        let mut m = Machine::default();
        m.configure(
            Some(Buttons {
                movement: Left,
                resize: Right,
            }),
            4,
        );
        m
    }
    fn hit() -> Option<usize> {
        Some(7)
    }
    fn no_lookup() -> Option<usize> {
        panic!("unrelated events must not look for a window")
    }
    const PASS: (bool, Option<Signal>) = (false, None);

    #[test]
    fn drags_start_after_the_threshold_and_swallow_only_their_button() {
        for (button, kind) in [(Left, Kind::Move), (Right, Kind::Resize)] {
            let mut m = machine();
            assert_eq!(m.handle(Input::Down(button), (10, 10), hit), (true, None));
            assert_eq!(m.handle(Input::Move, (14, 6), no_lookup), PASS);
            let start = Signal::Start {
                id: 7,
                kind,
                origin: (10, 10),
            };
            assert_eq!(
                m.handle(Input::Move, (15, 10), no_lookup),
                (false, Some(start))
            );
            assert!(m.dragging());
            assert_eq!(m.handle(Input::Move, (30, 10), no_lookup), PASS);
            assert_eq!(m.handle(Input::Down(Middle), (30, 10), no_lookup), PASS);
            assert_eq!(m.handle(Input::Up(Middle), (30, 10), no_lookup), PASS);
            assert_eq!(
                m.handle(Input::Up(button), (31, 11), no_lookup),
                (true, Some(Signal::End((31, 11))))
            );
            assert!(m.idle());
        }
    }
    #[test]
    fn unrelated_input_passes() {
        let mut m = machine();
        assert_eq!(m.handle(Input::Move, (0, 0), no_lookup), PASS);
        assert_eq!(m.handle(Input::Down(Middle), (0, 0), no_lookup), PASS);
        assert_eq!(m.handle(Input::Up(Left), (0, 0), no_lookup), PASS);
        // No modifier or no managed window.
        assert_eq!(m.handle(Input::Down(Left), (0, 0), || None), PASS);
        assert_eq!(m.handle(Input::Move, (90, 0), no_lookup), PASS);
        assert_eq!(m.handle(Input::Up(Left), (90, 0), no_lookup), PASS);
        m.configure(None, 4);
        assert_eq!(m.handle(Input::Down(Left), (0, 0), no_lookup), PASS);
        m.configure(
            Some(Buttons {
                movement: Disabled,
                resize: Right,
            }),
            4,
        );
        assert_eq!(m.handle(Input::Down(Left), (0, 0), no_lookup), PASS);
    }
    #[test]
    fn a_click_without_movement_returns_to_the_application() {
        let mut m = machine();
        m.handle(Input::Down(Right), (5, 5), hit);
        m.handle(Input::Move, (6, 6), no_lookup);
        assert_eq!(
            m.handle(Input::Up(Right), (6, 6), no_lookup),
            (true, Some(Signal::Click(Right)))
        );
        assert!(m.idle());
    }
    #[test]
    fn cancellation_withholds_one_release() {
        for moved in [false, true] {
            let mut m = machine();
            m.handle(Input::Down(Right), (0, 0), hit);
            if moved {
                m.handle(Input::Move, (50, 0), no_lookup);
            }
            // Pause and Game Mode remove the configuration.
            m.configure(None, 4);
            assert!(!m.idle() && !m.dragging());
            assert_eq!(m.handle(Input::Move, (60, 0), no_lookup), PASS);
            assert_eq!(m.handle(Input::Down(Left), (60, 0), no_lookup), PASS);
            assert_eq!(m.handle(Input::Up(Left), (60, 0), no_lookup), PASS);
            assert_eq!(
                m.handle(Input::Up(Right), (60, 0), no_lookup),
                (true, Some(Signal::End((60, 0))))
            );
            assert!(m.idle());
            assert_eq!(m.handle(Input::Up(Right), (60, 0), no_lookup), PASS);
        }
        let mut m = machine();
        m.cancel();
        assert!(m.idle());
    }
    #[test]
    fn resuming_with_the_same_settings_keeps_a_drag() {
        let mut m = machine();
        m.handle(Input::Down(Left), (0, 0), hit);
        m.handle(Input::Move, (50, 0), no_lookup);
        let same = m.buttons;
        m.configure(same, 4);
        assert!(m.dragging())
    }
    #[test]
    fn a_lost_release_ends_at_the_next_press() {
        let mut m = machine();
        m.handle(Input::Down(Left), (0, 0), hit);
        m.handle(Input::Move, (50, 0), no_lookup);
        assert_eq!(
            m.handle(Input::Down(Left), (80, 0), || None),
            (false, Some(Signal::End((80, 0))))
        );
        assert!(m.idle());
        m.handle(Input::Down(Left), (0, 0), hit);
        m.cancel();
        assert_eq!(
            m.handle(Input::Down(Left), (9, 0), hit),
            (true, Some(Signal::End((9, 0))))
        );
        assert!(!m.idle() && !m.dragging());
    }
}
