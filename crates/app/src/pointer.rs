//! Where a click was, a finger's tap included.

use egui::{Pos2, Response};

/// Where `response` was clicked this frame, None if it was not.
///
/// A mouse is still there, but a finger is gone in the very frame it lifts
/// in, which is the one the click counts in: `Response::hover_pos` is None
/// by then, and a click that asks it is lost on touch screens.
///
/// A pinch is no click, though egui has one for it where it is quick and the
/// finger that came first stays in place. To tell, this is to be asked in
/// every frame `response` is drawn in.
pub fn clicked_at(response: &Response) -> Option<Pos2> {
    let pinched = Fingers::watch(response).several;
    response
        .interact_pointer_pos()
        .filter(|_| response.clicked() && !pinched)
}

/// The fingers on the screen, as a widget last saw them.
#[derive(Debug, Clone, Copy, Default)]
struct Fingers {
    /// Whether any is down.
    down: bool,
    /// Whether two or more were at once, since none last was: still so in
    /// the frame the last of them lifts in.
    several: bool,
}

impl Fingers {
    /// Take in this frame's, for the widget of `response`.
    fn watch(response: &Response) -> Fingers {
        let ctx = &response.ctx;
        let (down, several) = ctx.input(|i| (i.any_touches(), i.multi_touch().is_some()));
        ctx.data_mut(|data| {
            let fingers = data.get_temp_mut_or_default::<Fingers>(response.id);
            fingers.several = several || (fingers.several && fingers.down);
            fingers.down = down;
            *fingers
        })
    }
}

/// A finger on a test's screen. Its events come as the browser and the
/// desktop's touch screens send them, those of a moment in one frame, where
/// `Harness::event` gives each a frame of its own.
#[cfg(test)]
pub(crate) mod finger {
    use egui::{Event, Modifiers, PointerButton, Pos2, TouchDeviceId, TouchId, TouchPhase, Vec2};
    use egui_kittest::Harness;

    fn touch(phase: TouchPhase, pos: Pos2) -> Event {
        touch_by(0, phase, pos)
    }

    fn touch_by(finger: u64, phase: TouchPhase, pos: Pos2) -> Event {
        Event::Touch {
            device_id: TouchDeviceId(0),
            id: TouchId(finger),
            phase,
            pos,
            force: None,
        }
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn one_frame<S>(harness: &mut Harness<'_, S>, events: impl IntoIterator<Item = Event>) {
        harness.input_mut().events.extend(events);
        harness.step();
    }

    /// Put the finger down at `at`.
    pub(crate) fn down<S>(harness: &mut Harness<'_, S>, at: Pos2) {
        one_frame(harness, [button(at, true), touch(TouchPhase::Start, at)]);
    }

    /// Lift it from `at`.
    pub(crate) fn up<S>(harness: &mut Harness<'_, S>, at: Pos2) {
        let lifted = [
            button(at, false),
            Event::PointerGone,
            touch(TouchPhase::End, at),
        ];
        one_frame(harness, lifted);
    }

    pub(crate) fn tap<S>(harness: &mut Harness<'_, S>, at: Pos2) {
        down(harness, at);
        harness.step();
        up(harness, at);
        harness.step();
    }

    /// Down at `from`, over to `to` in ten frames, and up there.
    pub(crate) fn swipe<S>(harness: &mut Harness<'_, S>, from: Pos2, to: Pos2) {
        down(harness, from);
        for step in 1..=10u8 {
            let at = from.lerp(to, f32::from(step) / 10.0);
            one_frame(
                harness,
                [Event::PointerMoved(at), touch(TouchPhase::Move, at)],
            );
        }
        up(harness, to);
        harness.step();
    }

    /// Which finger of a pinch lifts first.
    #[derive(Debug, Clone, Copy)]
    pub(crate) enum Lift {
        First,
        Second,
        /// The second, on the desktop, where only the first is the pointer.
        SecondOnDesktop,
        Together,
    }

    impl Lift {
        pub(crate) const ALL: [Lift; 4] = [
            Lift::First,
            Lift::Second,
            Lift::SecondOnDesktop,
            Lift::Together,
        ];
    }

    /// Pinch with one finger resting at `at`, and another that goes `apart`
    /// from beside it. In the browser the events of either carry the place
    /// of the first as the pointer's.
    pub(crate) fn pinch<S>(harness: &mut Harness<'_, S>, at: Pos2, apart: Vec2, lift: Lift) {
        let beside = at + Vec2::splat(40.0);
        let to = beside + apart;
        down(harness, at);
        let mut second = vec![touch_by(1, TouchPhase::Start, beside)];
        if !matches!(lift, Lift::SecondOnDesktop) {
            second.push(button(at, true));
        }
        one_frame(harness, second);
        for step in 1..=5u8 {
            let there = beside.lerp(to, f32::from(step) / 5.0);
            one_frame(harness, [touch_by(1, TouchPhase::Move, there)]);
        }
        let first_up = touch(TouchPhase::End, at);
        let second_up = touch_by(1, TouchPhase::End, to);
        let gone = |pos| [button(pos, false), Event::PointerGone];
        match lift {
            Lift::First => {
                one_frame(harness, gone(at).into_iter().chain([first_up]));
                one_frame(harness, gone(to).into_iter().chain([second_up]));
            }
            Lift::Second => {
                one_frame(harness, gone(at).into_iter().chain([second_up]));
                one_frame(harness, gone(at).into_iter().chain([first_up]));
            }
            Lift::SecondOnDesktop => {
                one_frame(harness, [second_up]);
                one_frame(harness, gone(at).into_iter().chain([first_up]));
            }
            Lift::Together => {
                one_frame(harness, gone(at).into_iter().chain([first_up, second_up]));
            }
        }
        harness.step();
    }
}
