//! The music players, which have the interface `org.mpris.MediaPlayer2.Player`.

use std::collections::HashMap;
use std::thread;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::{StreamExt, stream};
use zbus::connection::Builder;

use zbus::{Connection, MatchRule, MessageStream, OwnedVariant, message};

use crate::{PROPERTIES, changes, connect};

const PREFIX: &str = "org.mpris.MediaPlayer2";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const BUS: &str = "org.freedesktop.DBus";

/// The highest number of letters in a title.
const LONGEST_TITLE: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Music {
    /// The name of the player on the bus.
    player: String,
    pub title: String,
    pub playing: bool,
    pub can_go_next: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    PlayPause,
    Next,
}

/// Returns a stream with the playing piece, or with the paused one that played last.
pub fn watch() -> UnboundedReceiver<Option<Music>> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        // Without a session bus there is no player.
        let _ = zbus::block_on(follow(&sender));
    });
    receiver
}

/// Controls the player of a piece.
pub async fn control(music: Music, control: Control) -> zbus::Result<()> {
    let connection = connect(Builder::session()).await?;
    let method = match control {
        Control::PlayPause => "PlayPause",
        Control::Next => "Next",
    };
    connection.call_method(Some(music.player), PATH, Some(PLAYER), method, &()).await?;
    Ok(())
}

async fn follow(sender: &UnboundedSender<Option<Music>>) -> zbus::Result<()> {
    let connection = connect(Builder::session()).await?;
    let owners = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .sender(BUS)
        .interface(BUS)
        .member("NameOwnerChanged")
        .arg0ns(PREFIX)
        .build()?;
    let mut events = stream::select(
        MessageStream::for_match_rule(changes(PATH)?, &connection, None).await?,
        MessageStream::for_match_rule(owners, &connection, None).await?,
    );
    let mut last: Option<Option<Music>> = None;
    loop {
        let players = players(&connection).await?;
        let before = last.as_ref().and_then(Option::as_ref);
        let present = select(players, before.map(|music| music.player.as_str()));
        if last.as_ref() != Some(&present) && sender.unbounded_send(present.clone()).is_err() {
            return Ok(());
        }
        last = Some(present);
        if events.next().await.is_none() {
            return Ok(());
        }
    }
}

async fn players(connection: &Connection) -> zbus::Result<Vec<Music>> {
    let reply =
        connection.call_method(Some(BUS), "/org/freedesktop/DBus", Some(BUS), "ListNames", &());
    let names: Vec<String> = reply.await?.body().deserialize()?;
    let mut players = Vec::new();
    for name in names.into_iter().filter(|name| name.starts_with(PREFIX)) {
        let reply = connection
            .call_method(Some(name.as_str()), PATH, Some(PROPERTIES), "GetAll", &(PLAYER,))
            .await;
        // A player can end at any time.
        let Ok(reply) = reply else {
            continue;
        };
        if let Ok(properties) = reply.body().deserialize() {
            players.extend(piece(name, properties));
        }
    }
    Ok(players)
}

/// Reads the piece from the properties of a player. A stopped player has none.
fn piece(player: String, mut properties: HashMap<String, OwnedVariant>) -> Option<Music> {
    let status = String::try_from(properties.remove("PlaybackStatus")?).ok()?;
    if !matches!(status.as_str(), "Playing" | "Paused") {
        return None;
    }
    let mut metadata: HashMap<String, OwnedVariant> =
        properties.remove("Metadata")?.try_into().ok()?;
    let title = String::try_from(metadata.remove("xesam:title")?).ok()?;
    let words: Vec<&str> = title.split_whitespace().collect();
    let title: String = words.join(" ").chars().take(LONGEST_TITLE).collect();
    let can_go_next = properties.remove("CanGoNext").and_then(|value| value.try_into().ok());
    (!title.is_empty()).then(|| Music {
        player,
        title,
        playing: status == "Playing",
        can_go_next: can_go_next.unwrap_or(false),
    })
}

/// Selects the player that plays. Without one, the last player stays, so that the user can continue it.
fn select(players: Vec<Music>, last: Option<&str>) -> Option<Music> {
    let rank = |music: &Music| (music.playing, Some(music.player.as_str()) == last);
    players.into_iter().max_by_key(rank)
}

#[cfg(test)]
mod tests {
    use zbus::Variant;

    use super::*;

    fn music(player: &str, playing: bool) -> Music {
        Music { player: player.into(), title: "Song".into(), playing, can_go_next: true }
    }

    #[test]
    fn the_playing_player_comes_first() {
        let players = || vec![music("a", false), music("b", true), music("c", false)];
        assert_eq!(select(players(), Some("a")), Some(music("b", true)));
        let paused = || vec![music("a", false), music("b", false), music("c", false)];
        assert_eq!(select(paused(), Some("b")), Some(music("b", false)));
        assert_eq!(select(Vec::new(), Some("b")), None);
    }

    fn properties(status: &str, title: &str) -> HashMap<String, OwnedVariant> {
        let owned = |value: Variant<'_>| OwnedVariant::try_from(value).unwrap();
        let metadata = HashMap::from([("xesam:title".to_owned(), Variant::from(title.to_owned()))]);
        HashMap::from([
            ("PlaybackStatus".to_owned(), owned(Variant::from(status))),
            ("Metadata".to_owned(), owned(Variant::from(metadata))),
            ("CanGoNext".to_owned(), owned(Variant::from(true))),
        ])
    }

    #[test]
    fn a_piece_has_a_title_on_one_line() {
        let read = |status, title| piece("a".into(), properties(status, title));
        assert_eq!(read("Playing", "  So\n ng ").unwrap().title, "So ng");
        assert!(!read("Paused", "Song").unwrap().playing);
        assert_eq!(read("Stopped", "Song"), None);
        assert_eq!(read("Playing", " \n"), None);
        assert_eq!(read("Playing", &"x".repeat(500)).unwrap().title.len(), LONGEST_TITLE);
        assert_eq!(piece("a".into(), HashMap::new()), None);
    }
}
