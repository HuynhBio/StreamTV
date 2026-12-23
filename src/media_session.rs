//! Playback snapshot and commands shared with Linux MPRIS (`src/mpris.rs`).
use crate::player::controller::{Player, PlayerHandle, player};
use gpui_kit::{App, Entity, Subscription};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Play,
    Pause,
    Toggle,
    Stop,
    Raise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub id: String,
    pub title: String,
    pub group: String,
    pub state: State,
}

impl Snapshot {
    pub fn of(p: &Player) -> Option<Snapshot> {
        let cur = p.current.as_ref()?;
        let state = if p.eof {
            State::Stopped
        } else if p.paused || p.error.is_some() {
            State::Paused
        } else {
            State::Playing
        };
        Some(Snapshot {
            id: cur.id.clone(),
            title: cur.title.clone(),
            group: cur.group.clone(),
            state,
        })
    }
}

pub(crate) fn follow(cx: &mut App, on_change: impl FnMut(Option<Snapshot>, &mut App) + 'static) {
    let on_change: OnChange = Rc::new(RefCell::new(on_change));
    let active = player(cx);
    let mut binding = (active.entity_id(), observe(&active, &on_change, cx));
    cx.observe_global::<PlayerHandle>(move |cx| {
        let active = player(cx);
        if binding.0 != active.entity_id() {
            binding = (active.entity_id(), observe(&active, &on_change, cx));
        }
    })
    .detach();
}

type OnChange = Rc<RefCell<dyn FnMut(Option<Snapshot>, &mut App)>>;

fn observe(active: &Entity<Player>, on_change: &OnChange, cx: &mut App) -> Subscription {
    let call = {
        let on_change = on_change.clone();
        move |entity: &Entity<Player>, cx: &mut App| {
            let p = entity.read(cx);
            (on_change.borrow_mut())(Snapshot::of(p), cx);
        }
    };
    call(active, cx);
    cx.observe(active, move |entity, cx| call(&entity, cx))
}

pub(crate) fn apply(command: Command, cx: &mut App) {
    if matches!(command, Command::Raise) {
        if let Some(main) = crate::ui::pip::main_window(cx) {
            let _ = main.update(cx, |_, window, _| {
                crate::ui::app::restore_window(window);
                window.activate_window();
            });
        }
        return;
    }
    if player(cx).read(cx).current.is_none() {
        return;
    }
    player(cx).update(cx, |p, cx| {
        match command {
            Command::Play if p.eof || p.error.is_some() => p.reload(cx),
            Command::Play if p.paused => p.set_paused(false, cx),
            Command::Pause if !p.paused => p.set_paused(true, cx),
            Command::Stop => p.stop(cx),
            Command::Toggle if p.error.is_some() => p.reload(cx),
            Command::Toggle => p.toggle_pause(cx),
            _ => return,
        }
        cx.notify();
    });
}

