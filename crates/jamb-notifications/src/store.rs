//! The notifications of this session, without any widgets or D-Bus.

use std::collections::BTreeSet;

use jamb_control::Unread;
use jiff::civil::DateTime;

/// The highest number of cards on the screen.
const CARDS: usize = 3;

/// The highest number of notifications in the list. The oldest ones leave it first.
const LONGEST_LIST: usize = 100;

/// The highest number of letters in a title or a name, and in a text.
const LONGEST_TITLE: usize = 200;
const LONGEST_BODY: usize = 2000;

/// The highest number of buttons.
const BUTTONS: usize = 3;

/// The key of the action that a click on the notification runs.
const DEFAULT: &str = "default";

/// The values of a call to `Notify`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub app: String,
    /// The name of the desktop file of the app.
    pub app_id: String,
    pub title: String,
    pub body: String,
    /// The keys and the names of the actions.
    pub actions: Vec<(String, String)>,
    /// The card stays until the user closes it.
    pub critical: bool,
    /// The notification does not go to the list.
    pub transient: bool,
    /// The notification stays after an action.
    pub resident: bool,
}

#[expect(clippy::struct_excessive_bools, reason = "The hints of the protocol are independent")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub id: u32,
    pub app: String,
    pub app_id: String,
    pub title: String,
    pub body: String,
    pub time: DateTime,
    /// The keys and the names of the buttons.
    pub buttons: Vec<(String, String)>,
    /// A click on the notification runs an action of the app.
    has_default: bool,
    pub critical: bool,
    transient: bool,
    resident: bool,
}

/// The reason for the end of a notification, with its number in the D-Bus protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Expired = 1,
    Dismissed = 2,
    /// The app closed it.
    Closed = 3,
}

/// A message to the apps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    Closed { id: u32, reason: Reason },
    Action { id: u32, key: String },
}

#[derive(Debug, Default)]
pub struct Store {
    /// All notifications, the newest one first.
    all: Vec<Notification>,
    /// The notifications with a card, the oldest one first.
    cards: Vec<u32>,
    /// The notifications that the user has not seen in the list.
    unread: BTreeSet<u32>,
    list_open: bool,
    /// Each notification goes to the list without a card.
    quiet: bool,
}

impl Store {
    /// The notifications of the list, the newest one first.
    pub fn list(&self) -> impl Iterator<Item = &Notification> {
        self.all.iter().filter(|notification| !notification.transient)
    }

    pub fn cards(&self) -> &[u32] {
        &self.cards
    }

    /// Counts the notifications that the user has not seen, for each app. The app of the newest one comes first.
    pub fn unread(&self) -> Vec<Unread> {
        let mut apps: Vec<Unread> = Vec::new();
        for notification in self.all.iter().filter(|other| self.unread.contains(&other.id)) {
            match apps.iter_mut().find(|other| other.app == notification.app) {
                Some(app) => app.count += 1,
                None => apps.push(Unread { app: notification.app.clone(), count: 1 }),
            }
        }
        apps
    }

    pub fn get(&self, id: u32) -> Option<&Notification> {
        self.all.iter().find(|notification| notification.id == id)
    }

    /// Adds a notification, or replaces the one with the same number.
    pub fn add(&mut self, id: u32, mut request: Request, time: DateTime) -> Vec<Signal> {
        // Without a card and without a row, the user would never see it.
        request.transient &= !self.quiet;
        let transient = request.transient;
        self.all.retain(|other| other.id != id);
        self.all.insert(0, Notification::new(id, request, time));
        self.unread.remove(&id);
        if !transient {
            self.unread.insert(id);
        }
        // The open list has a new row for it. A transient notification is never in the list, so it needs its card.
        let has_card = !self.quiet && (transient || !self.list_open);
        if has_card && !self.cards.contains(&id) {
            self.cards.push(id);
        }
        let mut signals = Vec::new();
        while self.cards.len() > CARDS {
            signals.extend(self.end_card(self.least_important_card()));
        }
        while self.all.len() > LONGEST_LIST {
            let Some(oldest) = self.all.last().map(|notification| notification.id) else {
                break;
            };
            signals.extend(self.remove(oldest, Reason::Expired));
        }
        signals
    }

    /// Returns the oldest card. A critical one makes room only for others of its kind.
    fn least_important_card(&self) -> u32 {
        let critical = |id: &&u32| self.get(**id).is_some_and(|other| other.critical);
        let ordinary = self.cards.iter().find(|id| !critical(id));
        ordinary.or(self.cards.first()).copied().unwrap_or_default()
    }

    /// Ends a card after its time. The notification stays in the list, except a transient one.
    pub fn end_card(&mut self, id: u32) -> Option<Signal> {
        self.cards.retain(|card| *card != id);
        let transient = self.get(id).is_some_and(|notification| notification.transient);
        if transient { self.remove(id, Reason::Expired) } else { None }
    }

    pub fn remove(&mut self, id: u32, reason: Reason) -> Option<Signal> {
        self.cards.retain(|card| *card != id);
        self.unread.remove(&id);
        let index = self.all.iter().position(|notification| notification.id == id)?;
        self.all.remove(index);
        Some(Signal::Closed { id, reason })
    }

    /// Removes all notifications of the list.
    pub fn clear(&mut self) -> Vec<Signal> {
        let ids: Vec<u32> = self.list().map(|notification| notification.id).collect();
        ids.into_iter().filter_map(|id| self.remove(id, Reason::Dismissed)).collect()
    }

    /// Runs an action, or without a key the default one. The notification then ends, except a resident one.
    pub fn activate(&mut self, id: u32, key: Option<&str>) -> Vec<Signal> {
        let Some(notification) = self.get(id) else {
            return Vec::new();
        };
        let resident = notification.resident;
        let key = key.or(notification.has_default.then_some(DEFAULT));
        let action = key.map(|key| Signal::Action { id, key: key.to_owned() });
        let end = if resident { self.end_card(id) } else { self.remove(id, Reason::Dismissed) };
        action.into_iter().chain(end).collect()
    }

    /// Marks a notification as read, because its row is on the screen.
    pub fn see(&mut self, id: u32) {
        self.unread.remove(&id);
    }

    /// Opens or closes the list. An open list replaces the cards.
    pub fn set_list_open(&mut self, open: bool) -> Vec<Signal> {
        self.list_open = open;
        if !open {
            return Vec::new();
        }
        self.unread.clear();
        self.end_cards()
    }

    /// Hides the cards, for example while a program sees the screen. They do not come back afterward.
    pub fn set_quiet(&mut self, quiet: bool) -> Vec<Signal> {
        self.quiet = quiet;
        if quiet { self.end_cards() } else { Vec::new() }
    }

    fn end_cards(&mut self) -> Vec<Signal> {
        self.cards.clone().into_iter().filter_map(|id| self.end_card(id)).collect()
    }
}

impl Notification {
    fn new(id: u32, request: Request, time: DateTime) -> Self {
        let has_default = request.actions.iter().any(|(key, _)| key == DEFAULT);
        let named = request.actions.into_iter().filter(|(key, _)| key != DEFAULT);
        let buttons = named.map(|(key, name)| (key, one_line(&name, LONGEST_TITLE)));
        Self {
            id,
            app: one_line(&request.app, LONGEST_TITLE),
            app_id: request.app_id,
            title: one_line(&request.title, LONGEST_TITLE),
            body: plain(&request.body, LONGEST_BODY),
            time,
            buttons: buttons.filter(|(_, name)| !name.is_empty()).take(BUTTONS).collect(),
            has_default,
            critical: request.critical,
            transient: request.transient,
            resident: request.resident,
        }
    }
}

/// Puts a text on one line and limits its length.
fn one_line(text: &str, longest: usize) -> String {
    shorten(&text.split_whitespace().collect::<Vec<_>>().join(" "), longest)
}

fn shorten(text: &str, longest: usize) -> String {
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", text.get(..end).unwrap_or_default().trim_end()),
        None => text.to_owned(),
    }
}

/// Removes the markup that the protocol permits in a text. Other angle brackets stay.
fn plain(text: &str, longest: usize) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(['<', '&']) {
        let (before, after) = rest.split_at(start);
        result.push_str(before);
        let length = if let Some((replacement, length)) = tag(after) {
            result.push_str(replacement);
            length
        } else if let Some((letter, length)) = entity(after) {
            result.push(letter);
            length
        } else {
            result.push_str(after.get(..1).unwrap_or_default());
            1
        };
        rest = after.get(length..).unwrap_or_default();
    }
    result.push_str(rest);
    let lines = result.lines().map(|line| one_line(line, longest));
    let lines: Vec<String> = lines.filter(|line| !line.is_empty()).collect();
    shorten(&lines.join("\n"), longest)
}

/// Returns the replacement of a tag at the start of a text, with the length of the tag.
fn tag(text: &str) -> Option<(&'static str, usize)> {
    let end = text.find('>')?;
    let inside = text.get(1..end)?.trim_start_matches('/').trim_end_matches('/');
    // A space after the bracket means a comparison.
    let name = inside.split(char::is_whitespace).next()?;
    let replacement = match name.to_ascii_lowercase().as_str() {
        "br" | "p" => "\n",
        "a" | "b" | "i" | "img" | "u" => "",
        _ => return None,
    };
    Some((replacement, end + 1))
}

/// Returns the letter of an entity at the start of a text, with the length of the entity.
fn entity(text: &str) -> Option<(char, usize)> {
    let end = text.find(';').filter(|end| *end <= 10)?;
    let name = text.get(1..end)?;
    let letter = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code).filter(|letter| !letter.is_control())?
        }
    };
    Some((letter, end + 1))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn count(store: &Store) -> u32 {
        store.unread().iter().map(|app| app.count).sum()
    }

    fn time() -> DateTime {
        "2026-12-27T14:32:00".parse().unwrap()
    }

    fn request(title: &str) -> Request {
        Request { app: "Signal".into(), title: title.into(), ..Request::default() }
    }

    fn with(count: u32) -> Store {
        let mut store = Store::default();
        for id in 1..=count {
            store.add(id, request(&id.to_string()), time());
        }
        store
    }

    fn listed(store: &Store) -> Vec<u32> {
        store.list().map(|notification| notification.id).collect()
    }

    #[test]
    fn a_card_ends_and_its_notification_stays_in_the_list() {
        let mut store = with(2);
        assert_eq!((store.cards(), count(&store)), (&[1, 2][..], 2));
        assert_eq!(store.end_card(1), None);
        assert_eq!((store.cards(), listed(&store)), (&[2][..], vec![2, 1]));
    }

    #[test]
    fn a_fourth_card_ends_the_oldest_one() {
        let store = with(4);
        assert_eq!((store.cards(), listed(&store)), (&[2, 3, 4][..], vec![4, 3, 2, 1]));
    }

    #[test]
    fn a_critical_card_stays_before_the_others() {
        let mut store = Store::default();
        store.add(1, Request { critical: true, ..request("Battery") }, time());
        for id in 2..=5 {
            store.add(id, request("News"), time());
        }
        assert_eq!(store.cards(), [1, 4, 5]);
    }

    #[test]
    fn the_oldest_notification_leaves_a_long_list() {
        let mut store = with(100);
        let signals = store.add(101, request("new"), time());
        assert_eq!(signals, [Signal::Closed { id: 1, reason: Reason::Expired }]);
        assert_eq!(listed(&store).len(), 100);
    }

    #[test]
    fn a_replaced_notification_keeps_its_place_on_the_screen() {
        let mut store = with(2);
        store.add(1, request("new"), time());
        assert_eq!((store.cards(), listed(&store)), (&[1, 2][..], vec![1, 2]));
        assert_eq!((store.get(1).unwrap().title.as_str(), count(&store)), ("new", 2));
    }

    #[test]
    fn a_transient_notification_ends_with_its_card() {
        let mut store = Store::default();
        store.add(1, Request { transient: true, ..request("Volume") }, time());
        assert_eq!((listed(&store), count(&store)), (vec![], 0));
        assert_eq!(store.end_card(1), Some(Signal::Closed { id: 1, reason: Reason::Expired }));
        assert_eq!(store.get(1), None);
    }

    #[test]
    fn an_open_list_replaces_the_cards() {
        let mut store = with(2);
        assert_eq!(store.set_list_open(true), []);
        assert_eq!((store.cards(), count(&store)), (&[][..], 0));
        store.add(3, request("new"), time());
        assert_eq!((store.cards(), count(&store), listed(&store)), (&[][..], 1, vec![3, 2, 1]));
        store.see(3);
        assert_eq!(count(&store), 0);
        store.add(4, Request { transient: true, ..request("Volume") }, time());
        assert_eq!(store.cards(), [4]);
        store.set_list_open(false);
        store.add(5, request("later"), time());
        assert_eq!((store.cards(), count(&store)), (&[4, 5][..], 1));
    }

    #[test]
    fn a_quiet_screen_shows_no_card() {
        let mut store = with(1);
        assert_eq!(store.set_quiet(true), []);
        store.add(2, Request { critical: true, ..request("Battery") }, time());
        store.add(3, Request { transient: true, ..request("Copied") }, time());
        assert_eq!((store.cards(), count(&store), listed(&store)), (&[][..], 3, vec![3, 2, 1]));
        store.set_quiet(false);
        assert_eq!(store.cards(), [0; 0]);
        store.add(4, request("After"), time());
        assert_eq!(store.cards(), [4]);
    }

    #[test]
    fn a_click_runs_the_default_action_and_ends_the_notification() {
        let pair = |key: &str, name: &str| (key.to_owned(), name.to_owned());
        let actions = vec![pair("default", "Open"), pair("reply", "Reply"), pair("empty", " ")];
        let mut store = Store::default();
        store.add(1, Request { actions: actions.clone(), ..request("one") }, time());
        store.add(2, Request { actions, resident: true, ..request("two") }, time());
        store.add(3, request("three"), time());
        assert_eq!(store.get(1).unwrap().buttons, [pair("reply", "Reply")]);

        let action = |id, key: &str| Signal::Action { id, key: key.into() };
        let closed = |id| Signal::Closed { id, reason: Reason::Dismissed };
        assert_eq!(store.activate(1, None), [action(1, "default"), closed(1)]);
        assert_eq!(store.activate(2, Some("reply")), [action(2, "reply")]);
        assert_eq!(store.activate(3, None), [closed(3)]);
        assert_eq!(store.activate(9, None), []);
        assert_eq!((store.cards(), listed(&store)), (&[][..], vec![2]));
    }

    #[test]
    fn clear_empties_the_list_and_tells_the_apps() {
        let mut store = with(3);
        assert_eq!(store.clear().len(), 3);
        assert_eq!((listed(&store), store.cards(), count(&store)), (vec![], &[][..], 0));
    }

    #[test]
    fn the_text_loses_its_markup() {
        for (text, expected) in [
            ("<b>New</b> mail from <a href=\"x\">Ada</a>", "New mail from Ada"),
            ("1 &lt; 2 &amp; 3 &#62; 2 &#x27;x&#39;", "1 < 2 & 3 > 2 'x'"),
            ("a < b and c > d, R&D; <tag>", "a < b and c > d, R&D; <tag>"),
            ("one<br/>two\n\n  three  ", "one\ntwo\nthree"),
            ("&#0; &#xffffffff; &unknown; <", "&#0; &#xffffffff; &unknown; <"),
        ] {
            assert_eq!(plain(text, 100), expected, "{text}");
        }
        assert_eq!(plain("äöü", 2), "äö…");
        assert_eq!(one_line(" a\nb\t c ", 10), "a b c");
    }

    proptest! {
        #[test]
        fn no_text_stops_the_program(text in "[<>&;#/a-z0-9ä\n ]{0,40}") {
            prop_assert!(plain(&text, 20).chars().count() <= 21);
        }

        #[test]
        fn the_cards_and_the_list_agree(
            steps in prop::collection::vec((0u8..8, 1u32..9, any::<bool>()), 0..60),
        ) {
            let mut store = Store::default();
            for (step, id, flag) in steps {
                match step {
                    0 | 1 => _ = store.add(id, Request { critical: flag, ..request("a") }, time()),
                    2 => _ = store.add(id, Request { transient: flag, ..request("b") }, time()),
                    3 => _ = store.end_card(id),
                    4 => _ = store.activate(id, None),
                    5 => _ = store.set_list_open(flag),
                    6 => _ = store.set_quiet(flag),
                    _ => _ = store.clear(),
                }
                let most = if store.quiet { 0 } else { CARDS };
                prop_assert!(store.cards().len() <= most);
                prop_assert!(store.cards().iter().all(|card| store.get(*card).is_some()));
                let rows = listed(&store);
                prop_assert!(store.unread.iter().all(|id| rows.contains(id)));
                // A notification without a row lives only as long as its card.
                let mut hidden = store.all.iter().filter(|other| other.transient);
                prop_assert!(hidden.all(|other| store.cards.contains(&other.id)));
            }
        }
    }
}
