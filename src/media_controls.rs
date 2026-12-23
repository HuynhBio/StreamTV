//! Windows System Media Transport Controls (SMTC) integration for StreamTV.
use crate::player::controller::{Player, PlayerHandle, player};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::{App, Entity, Subscription, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Foundation::TypedEventHandler;
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton as Button,
    SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::core::{HSTRING, factory};

#[derive(Default)]
struct Published {
    stream: Option<(String, String)>,
    playback: Option<MediaPlaybackStatus>,
}

impl Published {
    fn update(
        &mut self,
        transport: &SystemMediaTransportControls,
        player: &Player,
    ) -> windows::core::Result<()> {
        let stream = player
            .current
            .as_ref()
            .map(|c| (c.title.as_str(), c.group.as_str()));
        let previous = self
            .stream
            .as_ref()
            .map(|(title, group)| (title.as_str(), group.as_str()));
        if stream != previous {
            let display = transport.DisplayUpdater()?;
            if let Some((title, group)) = stream {
                display.SetType(MediaPlaybackType::Video)?;
                let properties = display.VideoProperties()?;
                properties.SetTitle(&HSTRING::from(title))?;
                properties.SetSubtitle(&HSTRING::from(group))?;
                display.Update()?;
            } else {
                display.ClearAll()?;
                display.Update()?;
            }
            self.stream = stream.map(|(t, g)| (t.to_owned(), g.to_owned()));
        }
        let status = if stream.is_none() || player.error.is_some() {
            MediaPlaybackStatus::Closed
        } else if player.eof {
            MediaPlaybackStatus::Stopped
        } else if player.paused {
            MediaPlaybackStatus::Paused
        } else {
            MediaPlaybackStatus::Playing
        };
        if self.playback != Some(status) {
            let enabled = status != MediaPlaybackStatus::Closed;
            transport.SetIsEnabled(enabled)?;
            transport.SetIsPlayEnabled(enabled)?;
            transport.SetIsPauseEnabled(enabled)?;
            transport.SetIsNextEnabled(false)?;
            transport.SetIsPreviousEnabled(false)?;
            transport.SetPlaybackStatus(status)?;
            self.playback = Some(status);
        }
        Ok(())
    }
}

fn observe_player(
    active: &Entity<Player>,
    transport: &SystemMediaTransportControls,
    cx: &mut App,
) -> Subscription {
    let mut published = Published::default();
    let _ = published.update(transport, active.read(cx));
    let transport = transport.clone();
    cx.observe(active, move |entity, cx| {
        let _ = published.update(&transport, entity.read(cx));
    })
}

pub(crate) fn init(window: &Window, cx: &mut App) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let Ok(interop) = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()
    else {
        return;
    };
    // SAFETY: The HWND belongs to the live main window on this thread.
    let Ok(transport) = (unsafe {
        interop.GetForWindow::<SystemMediaTransportControls>(HWND(handle.hwnd.get() as _))
    }) else {
        return;
    };
    let (send, mut buttons) = mpsc::unbounded();
    let handler = TypedEventHandler::<
        SystemMediaTransportControls,
        SystemMediaTransportControlsButtonPressedEventArgs,
    >::new(move |_, event| {
        if let Some(event) = event.as_ref()
            && let Ok(button) = event.Button()
        {
            let _ = send.unbounded_send(button);
        }
        Ok(())
    });
    let Ok(token) = transport.ButtonPressed(&handler) else {
        return;
    };
    let active = player(cx);
    let mut binding = (active.entity_id(), observe_player(&active, &transport, cx));
    let observed = transport.clone();
    cx.observe_global::<PlayerHandle>(move |cx| {
        let active = player(cx);
        if binding.0 != active.entity_id() {
            binding = (active.entity_id(), observe_player(&active, &observed, cx));
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Some(button) = buttons.next().await {
            cx.update(|cx| {
                player(cx).update(cx, |p, cx| {
                    if p.current.is_none() {
                        return;
                    }
                    match button {
                        Button::Play if p.eof => p.reload(cx),
                        Button::Play => p.set_paused(false, cx),
                        Button::Pause => p.set_paused(true, cx),
                        _ => return,
                    }
                    cx.notify();
                });
            });
        }
    })
    .detach();
    cx.on_app_quit(move |_| {
        let _ = transport.RemoveButtonPressed(token);
        let _ = transport.SetIsEnabled(false);
        std::future::ready(())
    })
    .detach();
}

