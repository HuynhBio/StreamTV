//! Enables dragging the custom frameless titlebar on Windows and Linux.
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, Default)]
enum Gesture {
    #[default]
    Idle,
    Pressed {
        origin: Point<Pixels>,
    },
    Moving,
}

pub(super) fn wrap(bar: Stateful<Div>, window: &mut Window, cx: &mut App) -> Div {
    let gesture = window
        .use_state(cx, |_, _| Rc::new(Cell::new(Gesture::Idle)))
        .read(cx)
        .clone();

    let motion = canvas(|_, _, _| (), {
        let gesture = gesture.clone();
        move |_, _, window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.capture() || event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                match gesture.get() {
                    Gesture::Pressed { origin }
                        if (event.position - origin).magnitude() >= 5. =>
                    {
                        gesture.set(Gesture::Moving);
                        gpui_kit::base::TextSelection::end(window, cx);
                        crate::ui::pip::begin_window_move(window);
                        cx.stop_propagation();
                    }
                    Gesture::Moving => cx.stop_propagation(),
                    _ => {}
                }
            });
        }
    });

    let buttons = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let press = gesture.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                if !phase.capture() {
                    return;
                }
                press.set(Gesture::Idle);
                if hitbox.is_hovered(window)
                    && event.button == MouseButton::Left
                    && event.click_count == 1
                    && !event.modifiers.modified()
                {
                    press.set(Gesture::Pressed {
                        origin: event.position,
                    });
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase.capture()
                    && event.button == MouseButton::Left
                    && matches!(gesture.replace(Gesture::Idle), Gesture::Moving)
                {
                    cx.stop_propagation();
                    window.refresh();
                }
            });
        },
    );

    div()
        .relative()
        .flex_none()
        .child(motion.absolute())
        .child(bar)
        .child(buttons.absolute().inset_0())
}

