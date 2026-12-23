//! Linux MPRIS integration (GNOME/KDE media widgets, lock screen, `playerctl`, and media keys).
use crate::media_session::{self, Command, Snapshot, State};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::App;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use zbus::object_server::InterfaceRef;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, connection, fdo, interface};

const PATH: &str = "/org/mpris/MediaPlayer2";
const NAME: &str = "org.mpris.MediaPlayer2.streamtv";

#[derive(Default)]
struct Shared {
    snapshot: Option<Snapshot>,
}

type SharedRef = Arc<Mutex<Shared>>;

fn track_id(channel_id: &str) -> OwnedObjectPath {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(channel_id.as_bytes());
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    OwnedObjectPath::try_from(format!("/org/streamtv/channel/c{hex}"))
        .expect("hex is a valid object path element")
}

fn owned<'a>(v: impl Into<Value<'a>>) -> Option<OwnedValue> {
    v.into().try_into_owned().ok()
}

struct Root {
    send: mpsc::UnboundedSender<Command>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {
        let _ = self.send.unbounded_send(Command::Raise);
    }

    fn quit(&self) {}

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn identity(&self) -> &str {
        "StreamTV"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn desktop_entry(&self) -> &str {
        "streamtv"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct MprisPlayer {
    shared: SharedRef,
    send: mpsc::UnboundedSender<Command>,
}

impl MprisPlayer {
    fn with<T>(&self, f: impl FnOnce(Option<&Snapshot>) -> T) -> T {
        f(self.shared.lock().snapshot.as_ref())
    }

    fn command(&self, command: Command) {
        let _ = self.send.unbounded_send(command);
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl MprisPlayer {
    fn next(&self) {}
    fn previous(&self) {}

    fn pause(&self) {
        self.command(Command::Pause);
    }

    fn play_pause(&self) {
        self.command(Command::Toggle);
    }

    fn stop(&self) {
        self.command(Command::Stop);
    }

    fn play(&self) {
        self.command(Command::Play);
    }

    fn open_uri(&self, _uri: &str) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported(
            "StreamTV doesn't open URIs over MPRIS".into(),
        ))
    }

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        match self.with(|s| s.map(|s| s.state)) {
            Some(State::Playing) => "Playing",
            Some(State::Paused) => "Paused",
            Some(State::Stopped) | None => "Stopped",
        }
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let shared = self.shared.lock();
        let Some(s) = &shared.snapshot else {
            return HashMap::new();
        };
        let mut m = HashMap::new();
        let mut put = |k: &str, v: Option<OwnedValue>| {
            if let Some(v) = v {
                m.insert(k.to_string(), v);
            }
        };
        put("mpris:trackid", owned(track_id(&s.id)));
        put("xesam:title", owned(s.title.as_str()));
        put("xesam:artist", owned(vec![s.group.as_str()]));
        m
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn volume(&self) -> f64 {
        1.0
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.with(|s| s.is_some())
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.with(|s| s.is_some())
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }
}

async fn serve(
    shared: SharedRef,
    send: mpsc::UnboundedSender<Command>,
    name: &str,
) -> zbus::Result<(Connection, InterfaceRef<MprisPlayer>)> {
    let build = |name: String| {
        let (shared, send) = (shared.clone(), send.clone());
        async move {
            connection::Builder::session()?
                .name(name)?
                .serve_at(PATH, Root { send: send.clone() })?
                .serve_at(PATH, MprisPlayer { shared, send })?
                .build()
                .await
        }
    };
    let conn = match build(name.to_string()).await {
        Ok(c) => c,
        Err(_) => build(format!("{name}.instance{}", std::process::id())).await?,
    };
    let player = conn.object_server().interface::<_, MprisPlayer>(PATH).await?;
    Ok((conn, player))
}

async fn emit_changed(player: &InterfaceRef<MprisPlayer>) -> zbus::Result<()> {
    let to = player.signal_emitter();
    let p = player.get().await;
    p.playback_status_changed(to).await?;
    p.metadata_changed(to).await?;
    p.can_play_changed(to).await?;
    p.can_pause_changed(to).await
}

pub(crate) fn init(cx: &mut App) {
    let shared = SharedRef::default();
    let (send, mut received) = mpsc::unbounded();
    let (emit_send, mut to_emit) = mpsc::unbounded::<()>();

    let bus_shared = shared.clone();
    let bus = move || {
        futures::executor::block_on(async move {
            let (_conn, player) = match serve(bus_shared, send, NAME).await {
                Ok(res) => res,
                Err(e) => {
                    eprintln!("[mpris] not on the session bus: {e}");
                    return;
                }
            };
            while to_emit.next().await.is_some() {
                if let Err(e) = emit_changed(&player).await {
                    eprintln!("[mpris] {e}");
                }
            }
        });
    };
    if let Err(e) = std::thread::Builder::new().name("mpris".into()).spawn(bus) {
        eprintln!("[mpris] {e}");
    }

    media_session::follow(cx, move |snap, _| {
        let mut state = shared.lock();
        if snap == state.snapshot {
            return;
        }
        state.snapshot = snap;
        drop(state);
        let _ = emit_send.unbounded_send(());
    });

    cx.spawn(async move |cx| {
        while let Some(command) = received.next().await {
            let _ = cx.update(|cx| media_session::apply(command, cx));
        }
    })
    .detach();
}

